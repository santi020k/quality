//! Content-addressed cache of successful task results.
//!
//! A task is cacheable only when it declares `inputs`. Its key binds the
//! contents of those inputs, the command, the keys of its dependencies, the
//! repository's dependency and runtime pins, the platform, and the Quality
//! version. Git lists and hashes the inputs, so ignored build output never
//! destabilizes a key and no hashing dependency is needed. Only clean
//! successes are stored; a hit replays nothing but the pass.

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::config::CacheConfig;
use crate::tools::Invocation;

/// Overrides the configured cache directory, for example to share one CI path.
pub const DIRECTORY_VARIABLE: &str = "QUALITY_CACHE_DIR";
/// Extra key material for inputs Quality cannot see, such as a runtime version.
pub const SALT_VARIABLE: &str = "QUALITY_CACHE_SALT";
pub const DEFAULT_DIRECTORY: &str = ".quality/cache";

const ENTRY_SCHEMA_VERSION: u8 = 1;
/// Files that pin dependency resolution or the toolchain. Each one that
/// exists at the repository root or in the task's directory joins the key.
const PINNED_FILES: &[&str] = &[
    "package.json",
    "pnpm-lock.yaml",
    "pnpm-workspace.yaml",
    "package-lock.json",
    "npm-shrinkwrap.json",
    "yarn.lock",
    "bun.lock",
    "bun.lockb",
    "Cargo.lock",
    "rust-toolchain",
    "rust-toolchain.toml",
    ".node-version",
    ".nvmrc",
    ".tool-versions",
    "turbo.json",
];

/// What makes one invocation cacheable.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CacheSpec {
    /// Git pathspecs relative to the project root.
    pub inputs: Vec<String>,
    /// Exact files, relative to the project root or the working directory.
    pub config_files: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CacheEntry {
    pub schema_version: u8,
    pub tool: String,
    pub command: String,
    /// Runtime of the execution that produced this result.
    pub duration_ms: u128,
    pub quality_version: String,
}

#[derive(Clone, Debug)]
pub struct TaskCache {
    root: PathBuf,
    directory: PathBuf,
}

/// Resolves the cache directory: environment, then configuration, then default.
pub fn resolve_directory(root: &Path, config: &CacheConfig) -> PathBuf {
    let configured = std::env::var_os(DIRECTORY_VARIABLE)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| config.directory.clone())
        .unwrap_or_else(|| PathBuf::from(DEFAULT_DIRECTORY));
    if configured.is_absolute() {
        configured
    } else {
        root.join(configured)
    }
}

/// Creates the directory with a `.gitignore` that keeps its contents untracked.
pub fn prepare_directory(directory: &Path) -> Result<()> {
    fs::create_dir_all(directory)
        .with_context(|| format!("could not create {}", directory.display()))?;
    let ignore = directory.join(".gitignore");
    if !ignore.exists() {
        crate::atomic::write(&ignore, b"*\n")?;
    }
    Ok(())
}

impl TaskCache {
    pub fn new(root: &Path, directory: PathBuf) -> Self {
        Self {
            root: root.to_path_buf(),
            directory,
        }
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// Computes the invocation's key, or explains why it cannot be cached.
    pub fn key(&self, invocation: &Invocation, dependency_keys: &[String]) -> Result<String> {
        let spec = invocation
            .cache
            .as_ref()
            .context("the invocation declares no inputs")?;
        let workspace = invocation
            .working_directory
            .strip_prefix(&self.root)
            .unwrap_or(Path::new(""));
        let mut files = self.listed_inputs(&spec.inputs)?;
        for directory in [Path::new(""), workspace] {
            for name in PINNED_FILES
                .iter()
                .copied()
                .chain(spec.config_files.iter().map(String::as_str))
            {
                let candidate = directory.join(name);
                if candidate
                    .components()
                    .all(|component| matches!(component, std::path::Component::Normal(_)))
                    && self.root.join(&candidate).is_file()
                {
                    files.insert(portable(&candidate)?);
                }
            }
        }

        let mut manifest = String::new();
        let mut field = |name: &str, value: &str| {
            manifest.push_str(name);
            manifest.push('\0');
            manifest.push_str(value);
            manifest.push('\n');
        };
        field("schema", &ENTRY_SCHEMA_VERSION.to_string());
        field("quality", env!("CARGO_PKG_VERSION"));
        field("platform", std::env::consts::OS);
        field("architecture", std::env::consts::ARCH);
        field(
            "salt",
            &std::env::var(SALT_VARIABLE)
                .unwrap_or_default()
                .replace('\n', " "),
        );
        field("tool", &invocation.id);
        field("command", &serde_json::to_string(&invocation.command)?);
        field("args", &serde_json::to_string(&invocation.args)?);
        field("env", &serde_json::to_string(&invocation.env)?);
        field("directory", &portable(workspace)?);
        field("parser", &serde_json::to_string(&invocation.parser)?);
        field("inputs", &serde_json::to_string(&spec.inputs)?);
        field("dependencies", &serde_json::to_string(dependency_keys)?);

        let mut regular = Vec::new();
        for path in &files {
            let absolute = self.root.join(path);
            match fs::symlink_metadata(&absolute) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    field("deleted", path);
                }
                Err(error) => {
                    return Err(error).with_context(|| format!("could not inspect input {path}"));
                }
                Ok(metadata) if metadata.file_type().is_symlink() => {
                    let target = fs::read_link(&absolute)
                        .with_context(|| format!("could not read link {path}"))?;
                    field("link", &format!("{path}\0{}", target.display()));
                }
                Ok(metadata) if metadata.is_file() => regular.push(path.as_str()),
                Ok(_) => bail!("input {path} is not a regular file (for example, a submodule)"),
            }
        }
        let digests = self.hash_files(&regular)?;
        for (path, digest) in regular.iter().zip(&digests) {
            field("file", &format!("{path}\0{digest}"));
        }
        self.hash_bytes(manifest.as_bytes())
    }

    pub fn lookup(&self, key: &str, tool: &str) -> Option<CacheEntry> {
        let bytes = fs::read(self.entry_path(key)).ok()?;
        let entry: CacheEntry = serde_json::from_slice(&bytes).ok()?;
        (entry.schema_version == ENTRY_SCHEMA_VERSION && entry.tool == tool).then_some(entry)
    }

    pub fn store(&self, key: &str, tool: &str, command: &str, duration_ms: u128) -> Result<()> {
        prepare_directory(&self.directory)?;
        let entry = CacheEntry {
            schema_version: ENTRY_SCHEMA_VERSION,
            tool: tool.to_owned(),
            command: command.to_owned(),
            duration_ms,
            quality_version: env!("CARGO_PKG_VERSION").to_owned(),
        };
        crate::atomic::write(&self.entry_path(key), &serde_json::to_vec_pretty(&entry)?)
    }

    fn entry_path(&self, key: &str) -> PathBuf {
        self.directory.join("tasks").join(format!("{key}.json"))
    }

    /// Tracked and untracked-but-not-ignored files selected by the pathspecs.
    fn listed_inputs(&self, inputs: &[String]) -> Result<BTreeSet<String>> {
        let mut command = crate::impact::git_command(&self.root);
        command.args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
            "--",
        ]);
        for input in inputs {
            crate::config::validate_input("cache", input)?;
            command.arg(format!(":(glob){}", input.trim_end_matches('/')));
        }
        let output = command.output().context("could not run Git")?;
        ensure!(
            output.status.success(),
            "Git could not list the declared inputs (is this a Git work tree?)"
        );
        output
            .stdout
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .map(|path| {
                let path = std::str::from_utf8(path).context("input paths must be UTF-8")?;
                ensure!(
                    !path.contains(['\n', '\r']) && !path.starts_with('"'),
                    "input path {path:?} cannot be hashed safely"
                );
                Ok(path.to_owned())
            })
            .collect()
    }

    fn hash_files(&self, paths: &[&str]) -> Result<Vec<String>> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        let mut list = paths.join("\n").into_bytes();
        list.push(b'\n');
        let output =
            self.git_with_input(&["hash-object", "--no-filters", "--stdin-paths"], list)?;
        let digests: Vec<String> = output.lines().map(str::to_owned).collect();
        ensure!(
            digests.len() == paths.len() && digests.iter().all(|digest| valid_digest(digest)),
            "Git returned unexpected input digests"
        );
        Ok(digests)
    }

    fn hash_bytes(&self, bytes: &[u8]) -> Result<String> {
        let digest = self
            .git_with_input(&["hash-object", "--stdin"], bytes.to_vec())?
            .trim()
            .to_owned();
        ensure!(valid_digest(&digest), "Git returned an invalid cache key");
        Ok(digest)
    }

    fn git_with_input(&self, args: &[&str], input: Vec<u8>) -> Result<String> {
        let mut child = crate::impact::git_command(&self.root)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("Git is required to compute cache keys")?;
        let mut stdin = child
            .stdin
            .take()
            .context("could not open Git hash input")?;
        // Git answers while it reads, so writing on this thread could block on
        // a full pipe in both directions.
        let writer = std::thread::spawn(move || stdin.write_all(&input));
        let output = child.wait_with_output()?;
        let written = writer.join();
        ensure!(
            output.status.success() && matches!(written, Ok(Ok(()))),
            "Git could not hash the declared inputs"
        );
        String::from_utf8(output.stdout).context("Git returned non-UTF-8 digests")
    }
}

fn valid_digest(digest: &str) -> bool {
    (digest.len() == 40 || digest.len() == 64)
        && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn portable(path: &Path) -> Result<String> {
    Ok(path
        .to_str()
        .context("cache paths must be UTF-8")?
        .replace(std::path::MAIN_SEPARATOR, "/"))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::process::Command;

    use super::*;
    use crate::config::DiagnosticParser;

    fn repository() -> tempfile::TempDir {
        let directory = tempfile::tempdir().unwrap();
        let status = Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(directory.path())
            .status()
            .unwrap();
        assert!(status.success());
        directory
    }

    fn write(root: &Path, path: &str, contents: &str) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn invocation(root: &Path, inputs: &[&str]) -> Invocation {
        Invocation {
            id: "lint".to_owned(),
            name: "Lint".to_owned(),
            command: PathBuf::from("pnpm"),
            working_directory: root.to_path_buf(),
            args: vec!["run".to_owned(), "lint".to_owned()],
            env: BTreeMap::new(),
            parser: DiagnosticParser::Generic,
            required: true,
            install_hint: String::new(),
            timeout_seconds: None,
            depends_on: Vec::new(),
            cache: Some(CacheSpec {
                inputs: inputs.iter().map(|input| (*input).to_owned()).collect(),
                config_files: Vec::new(),
            }),
        }
    }

    fn cache(root: &Path) -> TaskCache {
        TaskCache::new(root, root.join(DEFAULT_DIRECTORY))
    }

    #[test]
    fn keys_follow_input_contents_commands_and_dependencies() {
        let directory = repository();
        let root = directory.path();
        write(root, "src/a.ts", "one");
        write(root, "docs/readme.md", "docs");
        let cache = cache(root);
        let base = cache.key(&invocation(root, &["src/"]), &[]).unwrap();
        assert_eq!(base, cache.key(&invocation(root, &["src/"]), &[]).unwrap());

        write(root, "docs/readme.md", "unrelated edit");
        assert_eq!(base, cache.key(&invocation(root, &["src/"]), &[]).unwrap());

        let mut other_args = invocation(root, &["src/"]);
        other_args.args.push("--fix".to_owned());
        assert_ne!(base, cache.key(&other_args, &[]).unwrap());
        assert_ne!(
            base,
            cache
                .key(&invocation(root, &["src/"]), &["dependency".to_owned()])
                .unwrap()
        );

        write(root, "src/a.ts", "two");
        let edited = cache.key(&invocation(root, &["src/"]), &[]).unwrap();
        assert_ne!(base, edited);
        write(root, "src/b.ts", "new file");
        let added = cache.key(&invocation(root, &["src/"]), &[]).unwrap();
        assert_ne!(edited, added);
        write(root, "src/a.ts", "one");
        fs::remove_file(root.join("src/b.ts")).unwrap();
        assert_eq!(base, cache.key(&invocation(root, &["src/"]), &[]).unwrap());
    }

    #[test]
    fn keys_ignore_untracked_build_output_and_include_pins_and_globs() {
        let directory = repository();
        let root = directory.path();
        write(root, ".gitignore", "dist/\n");
        write(root, "src/a.ts", "one");
        write(root, "src/a.css", "style");
        let cache = cache(root);
        let whole = cache.key(&invocation(root, &["."]), &[]).unwrap();
        let typescript = cache.key(&invocation(root, &["src/**/*.ts"]), &[]).unwrap();

        write(root, "dist/out.js", "generated");
        cache
            .store("0".repeat(40).as_str(), "lint", "pnpm run lint", 1)
            .unwrap();
        assert_eq!(whole, cache.key(&invocation(root, &["."]), &[]).unwrap());

        write(root, "src/a.css", "changed style");
        assert_eq!(
            typescript,
            cache.key(&invocation(root, &["src/**/*.ts"]), &[]).unwrap()
        );
        assert_ne!(whole, cache.key(&invocation(root, &["."]), &[]).unwrap());

        write(root, "pnpm-lock.yaml", "lockfileVersion: 9");
        assert_ne!(
            typescript,
            cache.key(&invocation(root, &["src/**/*.ts"]), &[]).unwrap()
        );
    }

    #[test]
    fn deleted_tracked_inputs_change_the_key() {
        let directory = repository();
        let root = directory.path();
        write(root, "src/a.ts", "one");
        write(root, "src/b.ts", "two");
        let status = Command::new("git")
            .args(["add", "."])
            .current_dir(root)
            .status()
            .unwrap();
        assert!(status.success());
        let cache = cache(root);
        let before = cache.key(&invocation(root, &["src"]), &[]).unwrap();
        fs::remove_file(root.join("src/b.ts")).unwrap();
        assert_ne!(before, cache.key(&invocation(root, &["src"]), &[]).unwrap());
    }

    #[test]
    fn invocations_without_inputs_or_outside_git_have_no_key() {
        let repository = repository();
        let mut without_inputs = invocation(repository.path(), &["src"]);
        without_inputs.cache = None;
        assert!(cache(repository.path()).key(&without_inputs, &[]).is_err());

        let plain = tempfile::tempdir().unwrap();
        write(plain.path(), "src/a.ts", "one");
        let key = Command::new("git")
            .args(["rev-parse", "--is-inside-work-tree"])
            .current_dir(plain.path())
            .output()
            .unwrap();
        if !key.status.success() {
            assert!(
                cache(plain.path())
                    .key(&invocation(plain.path(), &["src"]), &[])
                    .is_err()
            );
        }
    }

    #[test]
    fn entries_round_trip_and_reject_other_tools_or_damage() {
        let directory = repository();
        let root = directory.path();
        let cache = cache(root);
        let key = "a".repeat(40);
        assert!(cache.lookup(&key, "lint").is_none());
        cache.store(&key, "lint", "pnpm run lint", 1234).unwrap();
        assert_eq!(cache.lookup(&key, "lint").unwrap().duration_ms, 1234);
        assert!(cache.lookup(&key, "test").is_none());
        assert_eq!(
            fs::read_to_string(root.join(".quality/cache/.gitignore")).unwrap(),
            "*\n"
        );
        fs::write(cache.entry_path(&key), "{").unwrap();
        assert!(cache.lookup(&key, "lint").is_none());
    }

    #[test]
    fn directory_resolution_prefers_configuration_over_the_default() {
        let root = Path::new("/repository");
        let configured = CacheConfig {
            enabled: true,
            directory: Some(PathBuf::from(".cache/quality")),
        };
        if std::env::var_os(DIRECTORY_VARIABLE).is_none() {
            assert_eq!(
                resolve_directory(root, &CacheConfig::default()),
                root.join(".quality/cache")
            );
            assert_eq!(
                resolve_directory(root, &configured),
                root.join(".cache/quality")
            );
        }
    }
}
