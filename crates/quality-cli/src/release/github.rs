//! Publishing: the release pull request, npm packages, tags, and GitHub Releases.
//!
//! Every remote state is read before the first write, and only an explicit 404
//! means that something does not exist. Rerunning a finished release changes nothing.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsStr;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::Value;

use super::files::Files;
use super::semver::Version;
use super::{Package, REPORT_SCHEMA_VERSION, ReleaseConfig, VERSION_PLACEHOLDER};
use crate::cli::CiOutputFormat;

const RELEASE_PAGE: usize = 100;
/// How long npm may take to serve a version that it has accepted.
const NPM_WAIT: Duration = Duration::from_secs(300);
const NPM_WAIT_VARIABLE: &str = "QUALITY_NPM_WAIT_SECONDS";

pub struct PublishOptions {
    pub only: Vec<String>,
    pub assets: Vec<PathBuf>,
    pub promote: bool,
    pub dry_run: bool,
    pub format: CiOutputFormat,
}

fn command(name: &str, root: &Path) -> Result<Command> {
    let program = which::which(name).with_context(|| format!("`{name}` is required to publish"))?;
    let mut command = Command::new(program);
    command.current_dir(root);
    Ok(command)
}

fn failure(name: &str, output: &Output) -> anyhow::Error {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let reason = if stderr.trim().is_empty() {
        String::from_utf8_lossy(&output.stdout)
    } else {
        stderr
    };
    anyhow::anyhow!("{name} failed: {}", reason.trim())
}

/// Runs Git and returns its trimmed output.
fn git(root: &Path, args: &[&str]) -> Result<String> {
    let output = crate::changes::git(root, args)?;
    if !output.status.success() {
        return Err(failure(
            &format!("git {}", args.first().unwrap_or(&"")),
            &output,
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

struct GitHub<'a> {
    root: &'a Path,
    repository: String,
}

impl<'a> GitHub<'a> {
    fn new(root: &'a Path, config: &ReleaseConfig) -> Result<Self> {
        let repository = std::env::var("GITHUB_REPOSITORY")
            .ok()
            .filter(|repository| !repository.is_empty())
            .or_else(|| config.repository.clone())
            .or_else(|| origin_repository(root))
            .context("set release.repository in quality.yml to the GitHub `owner/name`")?;
        super::validate_repository(&repository)?;
        Ok(Self { root, repository })
    }

    fn endpoint(&self, path: &str) -> String {
        format!("repos/{}/{path}", self.repository)
    }

    fn gh<S: AsRef<OsStr>>(&self, args: &[S]) -> Result<String> {
        let output = command("gh", self.root)?
            .args(args)
            .output()
            .context("could not start `gh`")?;
        if !output.status.success() {
            return Err(failure("gh", &output));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }

    /// The response body, or `None` for an explicit 404. Any other failure is an error,
    /// because it says nothing about whether the resource exists.
    fn get_text(&self, path: &str, accept: &str) -> Result<Option<String>> {
        let endpoint = self.endpoint(path);
        let output = command("gh", self.root)?
            .args(["api", "--include", "-H", &format!("Accept: {accept}")])
            .arg(&endpoint)
            .output()
            .context("could not start `gh`")?;
        let text = String::from_utf8(output.stdout.clone())
            .with_context(|| format!("GitHub returned invalid text for {endpoint}"))?;
        let status = text
            .lines()
            .next()
            .filter(|line| line.starts_with("HTTP/"))
            .and_then(|line| line.split_whitespace().nth(1));
        if status == Some("404") {
            return Ok(None);
        }
        if !output.status.success() {
            return Err(failure("gh", &output))
                .with_context(|| format!("could not read {endpoint}"));
        }
        let body = ["\r\n\r\n", "\n\n"]
            .iter()
            .filter_map(|separator| {
                text.find(separator)
                    .map(|index| (index, index + separator.len()))
            })
            .min()
            .map(|(_, body)| text[body..].to_owned())
            .with_context(|| format!("GitHub returned no headers for {endpoint}"))?;
        Ok(Some(body))
    }

    fn get(&self, path: &str) -> Result<Option<Value>> {
        self.get_text(path, "application/vnd.github+json")?
            .map(|body| {
                serde_json::from_str(&body)
                    .with_context(|| format!("GitHub returned invalid JSON for {path}"))
            })
            .transpose()
    }

    fn send(&self, method: &str, path: &str, body: &Value) -> Result<Value> {
        let endpoint = self.endpoint(path);
        let mut child = command("gh", self.root)?
            .args(["api", "--method", method, "--input", "-"])
            .arg(&endpoint)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("could not start `gh`")?;
        child
            .stdin
            .take()
            .context("could not write to `gh`")?
            .write_all(body.to_string().as_bytes())?;
        let output = child.wait_with_output()?;
        if !output.status.success() {
            return Err(failure("gh", &output))
                .with_context(|| format!("could not write {endpoint}"));
        }
        serde_json::from_slice(&output.stdout)
            .with_context(|| format!("GitHub returned invalid JSON for {endpoint}"))
    }

    /// The commit behind a tag, through annotated tag objects.
    fn tag_commit(&self, tag: &str) -> Result<Option<String>> {
        let Some(reference) = self.get(&format!("git/ref/tags/{}", encode(tag)))? else {
            return Ok(None);
        };
        let mut object = reference;
        loop {
            let sha = text_at(&object, "/object/sha")?;
            match text_at(&object, "/object/type")?.as_str() {
                "commit" => return Ok(Some(sha)),
                "tag" => {
                    object = self
                        .get(&format!("git/tags/{sha}"))?
                        .with_context(|| format!("tag `{tag}` points to a missing object"))?;
                }
                other => anyhow::bail!("tag `{tag}` points to a {other}, not a commit"),
            }
        }
    }

    /// The version that a package declared at another commit.
    /// The versions that a commit declares for the packages sharing a tag. One of them
    /// can be newer than the commit.
    fn versions_at(&self, config: &ReleaseConfig, name: &str, commit: &str) -> Result<Vec<String>> {
        let mut versions = Vec::new();
        for (_, package) in config.sharing_tag(name) {
            let path = package.version.file.to_string_lossy().replace('\\', "/");
            let path = path.trim_start_matches("./");
            let text = self.get_text(
                &format!(
                    "contents/{}?ref={commit}",
                    path.split('/').map(encode).collect::<Vec<_>>().join("/")
                ),
                "application/vnd.github.raw+json",
            )?;
            if let Some(text) = text {
                versions.push(package.version.read(&text)?);
            }
        }
        if versions.is_empty() {
            anyhow::bail!("the version file of `{name}` does not exist at {commit}");
        }
        Ok(versions)
    }

    /// A release by tag. GitHub hides drafts from the tag endpoint.
    fn release(&self, tag: &str) -> Result<Option<Value>> {
        if let Some(release) = self.get(&format!("releases/tags/{}", encode(tag)))? {
            return Ok(Some(release));
        }
        for page in 1.. {
            let releases = self
                .get(&format!("releases?per_page={RELEASE_PAGE}&page={page}"))?
                .context("could not list releases")?;
            let releases = releases.as_array().context("could not list releases")?;
            if let Some(release) = releases
                .iter()
                .find(|release| release.get("tag_name").and_then(Value::as_str) == Some(tag))
            {
                return Ok(Some(release.clone()));
            }
            if releases.len() < RELEASE_PAGE {
                break;
            }
        }
        Ok(None)
    }
}

pub fn origin_repository(root: &Path) -> Option<String> {
    repository_from_remote(&git(root, &["remote", "get-url", "origin"]).ok()?)
}

/// `owner/name` from an HTTPS or SSH GitHub remote.
fn repository_from_remote(remote: &str) -> Option<String> {
    // An SSH host alias such as `github.com-work` has more text before the path.
    let (_, rest) = remote.split_once("github.com")?;
    if !rest.starts_with([':', '/', '-']) {
        return None;
    }
    let (_, path) = rest.split_once([':', '/'])?;
    let path = path.trim_start_matches('/');
    let path = path.strip_suffix('/').unwrap_or(path);
    let path = path.strip_suffix(".git").unwrap_or(path);
    super::validate_repository(path).ok()?;
    Some(path.to_owned())
}

/// Percent-encodes one URL path segment.
fn encode(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                char::from(byte).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

fn text_at(value: &Value, pointer: &str) -> Result<String> {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .with_context(|| format!("GitHub's response has no `{pointer}`"))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum State {
    /// Nothing exists yet.
    Absent,
    /// The tag exists on this commit without a release.
    Tagged,
    /// A release exists but was never published.
    Draft,
    /// The release is public on this commit.
    Released,
    /// An earlier commit already released this version.
    Earlier,
}

#[derive(Serialize)]
struct PublishReport {
    schema_version: u8,
    repository: String,
    commit: String,
    dry_run: bool,
    /// Whether this run published, or would publish, anything.
    published: bool,
    packages: Vec<PackageReport>,
}

#[derive(Serialize)]
struct PackageReport {
    name: String,
    version: String,
    prerelease: bool,
    tag: Option<String>,
    /// State before this run.
    state: Option<State>,
    npm: Vec<NpmReport>,
    publish: bool,
}

#[derive(Clone, Serialize)]
struct NpmReport {
    name: String,
    directory: PathBuf,
    published: bool,
    /// The npm tag to publish under, or `None` for `latest`.
    tag: Option<String>,
    /// Whether npm has no version of this package yet.
    new: bool,
    /// Every package its users install with it, and the accepted versions.
    #[serde(skip)]
    dependencies: BTreeMap<String, String>,
    /// The registry it chooses for itself.
    #[serde(skip)]
    registry: Option<String>,
}

/// Reads what already exists for one tagged version, and refuses anything unexpected.
fn inspect(
    github: &GitHub,
    config: &ReleaseConfig,
    name: &str,
    version: &str,
    tag: &str,
    commit: &str,
) -> Result<(State, Option<Value>)> {
    let tagged = github.tag_commit(tag)?;
    let release = github.release(tag)?;
    let Some(tagged) = tagged else {
        if release.is_some() {
            anyhow::bail!(
                "release `{tag}` exists without its tag, so its commit cannot be checked"
            );
        }
        return Ok((State::Absent, None));
    };
    if tagged != commit {
        // Later commits carry the same version until the next one is prepared.
        let released = github.versions_at(config, name, &tagged)?;
        if !released.iter().any(|released| released == version) {
            anyhow::bail!(
                "tag `{tag}` is on {tagged}, which declares version {}",
                released.join(" and ")
            );
        }
        return Ok((State::Earlier, release));
    }
    let state = match &release {
        None if !config.package(name)?.github_release => State::Released,
        None => State::Tagged,
        Some(release) if release.get("draft") == Some(&Value::Bool(true)) => State::Draft,
        Some(_) => State::Released,
    };
    Ok((state, release))
}

/// Files to attach, by name. A directory contributes its direct files.
fn collect_assets(root: &Path, paths: &[PathBuf]) -> Result<BTreeMap<String, PathBuf>> {
    let mut files = Vec::new();
    for path in paths {
        let absolute = root.join(path);
        if absolute.is_dir() {
            let before = files.len();
            for entry in std::fs::read_dir(&absolute)
                .with_context(|| format!("could not read {}", path.display()))?
            {
                let entry = entry?.path();
                if entry.is_file() {
                    files.push(entry);
                }
            }
            if files.len() == before {
                anyhow::bail!("{} has no files to attach", path.display());
            }
        } else if absolute.is_file() {
            files.push(absolute);
        } else {
            anyhow::bail!("asset {} does not exist", path.display());
        }
    }
    let mut assets = BTreeMap::new();
    for file in files {
        let name = file
            .file_name()
            .and_then(OsStr::to_str)
            .with_context(|| format!("asset {} needs a readable name", file.display()))?
            .to_owned();
        if let Some(other) = assets.insert(name.clone(), file) {
            anyhow::bail!("two assets are named {name}, including {}", other.display());
        }
    }
    Ok(assets)
}

/// One registry field, or `None` when npm itself says that it does not exist.
fn npm_view(
    root: &Path,
    registry: Option<&str>,
    package: &str,
    field: &str,
) -> Result<Option<Value>> {
    let mut view = command("npm", root)?;
    view.args(["view", package, field, "--json"]);
    if let Some(registry) = registry {
        view.args(["--registry", registry]);
    }
    let output = view.output().context("could not start `npm`")?;
    let text = String::from_utf8_lossy(&output.stdout);
    if output.status.success() {
        // An existing package without this version or field prints nothing.
        let text = text.trim();
        return if text.is_empty() {
            Ok(None)
        } else {
            serde_json::from_str(text)
                .map(Some)
                .with_context(|| format!("npm returned an unexpected {field} for {package}"))
        };
    }
    if text.contains("E404") || String::from_utf8_lossy(&output.stderr).contains("E404") {
        return Ok(None);
    }
    Err(failure("npm view", &output))
        .with_context(|| format!("could not check whether {package} is published"))
}

/// Where `npm publish` sends a package that chooses its own registry.
fn publish_registry(manifest: &Value, name: &str) -> Option<String> {
    let config = manifest.get("publishConfig")?;
    name.split_once('/')
        .and_then(|(scope, _)| config.get(format!("{scope}:registry")))
        .or_else(|| config.get("registry"))?
        .as_str()
        .map(str::to_owned)
}

/// The npm tag for a version that must not become `latest`.
fn npm_tag(name: &str, version: &Version, latest: Option<&str>) -> Result<Option<String>> {
    if let Some(channel) = version.pre.as_deref().and_then(|pre| pre.split('.').next()) {
        // npm tags cannot look like versions.
        let numeric = channel.chars().all(|character| character.is_ascii_digit());
        return Ok(Some(if numeric { "next" } else { channel }.to_owned()));
    }
    let Some(latest) = latest else {
        return Ok(None);
    };
    let latest = Version::parse(latest)
        .with_context(|| format!("could not read the latest version of {name}"))?;
    Ok((latest > *version).then(|| format!("release-{}.{}", version.major, version.minor)))
}

/// Only pnpm replaces `workspace:` ranges with the versions being published.
fn uses_pnpm(root: &Path) -> bool {
    root.join("pnpm-lock.yaml").is_file()
}

/// Consumers cannot install a package whose manifest still has `workspace:` ranges.
fn refuse_workspace_ranges(manifest: &Value, directory: &Path) -> Result<()> {
    for field in ["dependencies", "optionalDependencies", "peerDependencies"] {
        let local = manifest
            .get(field)
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .find(|(_, range)| {
                range
                    .as_str()
                    .is_some_and(|range| range.starts_with("workspace:"))
            });
        if let Some((name, range)) = local {
            anyhow::bail!(
                "{}/package.json needs `{name}` as {range}, which only pnpm replaces when publishing; write a version range instead",
                directory.display()
            );
        }
    }
    Ok(())
}

fn npm_packages(root: &Path, package: &Package, version: &str) -> Result<Vec<NpmReport>> {
    package
        .npm
        .iter()
        .map(|directory| {
            let manifest = npm_manifest(root, directory)?;
            let name = text_field(&manifest, "name", directory)?;
            let declared = text_field(&manifest, "version", directory)?;
            if declared != version {
                anyhow::bail!(
                    "{} declares version {declared}, expected {version}",
                    directory.display()
                );
            }
            if manifest.get("private") == Some(&Value::Bool(true)) {
                anyhow::bail!("{} is private and cannot be published", directory.display());
            }
            let registry = publish_registry(&manifest, &name);
            let view = |package: &str, field| npm_view(root, registry.as_deref(), package, field);
            let published = view(&format!("{name}@{version}"), "version")?.is_some();
            let mut tag = None;
            let mut new = false;
            if !published {
                if !uses_pnpm(root) {
                    refuse_workspace_ranges(&manifest, directory)?;
                }
                let latest = view(&name, "dist-tags.latest")?;
                let latest = latest.as_ref().and_then(Value::as_str);
                tag = npm_tag(&name, &Version::parse(version)?, latest)?;
                new = latest.is_none();
            }
            let dependencies = ["dependencies", "optionalDependencies", "peerDependencies"]
                .iter()
                .filter_map(|field| manifest.get(field)?.as_object())
                .flatten()
                .filter_map(|(name, range)| Some((name.clone(), range.as_str()?.to_owned())))
                .collect();
            Ok(NpmReport {
                published,
                tag,
                new,
                name,
                directory: directory.clone(),
                dependencies,
                registry,
            })
        })
        .collect()
}

/// Dependencies first, so nobody can install a package before what it needs.
/// Packages that depend on each other keep their order.
fn publish_order<'a>(
    packages: &[(&'a NpmReport, &'a Version)],
) -> Vec<(&'a NpmReport, &'a Version)> {
    fn visit<'a>(
        index: usize,
        packages: &[(&'a NpmReport, &'a Version)],
        visited: &mut BTreeSet<usize>,
        order: &mut Vec<(&'a NpmReport, &'a Version)>,
    ) {
        if !visited.insert(index) {
            return;
        }
        for (other, (package, _)) in packages.iter().enumerate() {
            if packages[index].0.dependencies.contains_key(&package.name) {
                visit(other, packages, visited, order);
            }
        }
        order.push(packages[index]);
    }
    let mut visited = BTreeSet::new();
    let mut order = Vec::new();
    for index in 0..packages.len() {
        visit(index, packages, &mut visited, &mut order);
    }
    order
}

/// Trusted publishing cannot create a package, and npm says so only after the
/// other packages are out.
fn refuse_new_packages(root: &Path, packages: &[(&NpmReport, &Version)]) -> Result<()> {
    if std::env::var_os("ACTIONS_ID_TOKEN_REQUEST_URL").is_none() {
        return Ok(());
    }
    let user = std::env::var_os("NPM_CONFIG_USERCONFIG")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".npmrc")));
    let stored = user
        .into_iter()
        .chain([root.join(".npmrc")])
        .any(|path| std::fs::read_to_string(path).is_ok_and(|text| has_npm_token(&text)));
    let new: Vec<&str> = packages
        .iter()
        .filter(|(package, _)| package.new)
        .map(|(package, _)| package.name.as_str())
        .collect();
    if !stored && !new.is_empty() {
        anyhow::bail!(
            "npm has no package named {} yet, and trusted publishing cannot create one; publish a first version by hand, add this workflow as its trusted publisher, then run this again",
            new.join(", ")
        );
    }
    Ok(())
}

/// Whether an `.npmrc` holds a token that can be used. `actions/setup-node` writes a
/// reference to a variable that can be missing, or hold a placeholder.
fn has_npm_token(npmrc: &str) -> bool {
    npmrc
        .lines()
        .filter_map(|line| line.trim().split_once("_authToken"))
        .filter_map(|(_, value)| value.trim_start().strip_prefix('='))
        .map(|value| value.trim().trim_matches('"'))
        .any(|value| {
            let variable = value
                .strip_prefix("${")
                .and_then(|value| value.strip_suffix('}'));
            let value = match variable {
                Some(name) => std::env::var(name.trim_end_matches('?')).unwrap_or_default(),
                None => value.to_owned(),
            };
            !value.is_empty() && !value.starts_with("XXXXX-")
        })
}

/// Refuses a package whose users could not install it, because it needs another
/// package of this repository that this run leaves out and npm does not have.
fn refuse_missing_dependencies(
    root: &Path,
    config: &ReleaseConfig,
    files: &mut Files,
    publishing: &[&str],
    pending: &[(&NpmReport, &Version)],
) -> Result<()> {
    for (name, package) in &config.packages {
        if publishing.contains(&name.as_str()) {
            continue;
        }
        for directory in &package.npm {
            let manifest = npm_manifest(root, directory)?;
            let npm_name = text_field(&manifest, "name", directory)?;
            let registry = publish_registry(&manifest, &npm_name);
            for (dependent, _) in pending {
                let Some(range) = dependent.dependencies.get(&npm_name) else {
                    continue;
                };
                // pnpm replaces these while publishing.
                let range = match range.strip_prefix("workspace:") {
                    Some("*") => package.version(files)?,
                    Some(sign @ ("^" | "~")) => format!("{sign}{}", package.version(files)?),
                    Some(range) => range.to_owned(),
                    None => range.clone(),
                };
                let wanted = format!("{npm_name}@{range}");
                if npm_view(root, registry.as_deref(), &wanted, "version")?.is_none() {
                    anyhow::bail!(
                        "{} needs {wanted}, which npm does not have; release `{name}` first",
                        dependent.name
                    );
                }
            }
        }
    }
    Ok(())
}

/// Waits until npm serves what it accepted, so a tag never announces a missing version.
fn confirm_published(root: &Path, packages: &[(&NpmReport, &Version)]) -> Result<()> {
    let limit = match std::env::var(NPM_WAIT_VARIABLE) {
        Ok(seconds) => Duration::from_secs(
            seconds
                .parse()
                .with_context(|| format!("{NPM_WAIT_VARIABLE} must be a number of seconds"))?,
        ),
        Err(_) => NPM_WAIT,
    };
    let started = Instant::now();
    for (package, version) in packages {
        let mut pause = Duration::from_secs(1);
        let name = format!("{}@{version}", package.name);
        while npm_view(root, package.registry.as_deref(), &name, "version")?.is_none() {
            let left = limit.saturating_sub(started.elapsed());
            if left.is_zero() {
                anyhow::bail!(
                    "npm accepted {}@{version} but does not serve it yet, so no tag was created; run this again in a few minutes",
                    package.name
                );
            }
            std::thread::sleep(pause.min(left));
            pause = (pause * 2).min(Duration::from_secs(15));
        }
        eprintln!("npm serves {}@{version}", package.name);
    }
    Ok(())
}

fn npm_manifest(root: &Path, directory: &Path) -> Result<Value> {
    let path = root.join(directory).join("package.json");
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("could not read {}/package.json", directory.display()))?;
    serde_json::from_str(&text)
        .with_context(|| format!("could not parse {}/package.json", directory.display()))
}

fn text_field(manifest: &Value, field: &str, directory: &Path) -> Result<String> {
    manifest
        .get(field)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .with_context(|| format!("{}/package.json has no `{field}`", directory.display()))
}

fn npm_publish(root: &Path, package: &NpmReport, version: &Version) -> Result<()> {
    let pnpm = uses_pnpm(root);
    let mut publish = command(
        if pnpm { "pnpm" } else { "npm" },
        &root.join(&package.directory),
    )?;
    publish.arg("publish");
    if pnpm {
        publish.arg("--no-git-checks");
    }
    let manifest = npm_manifest(root, &package.directory)?;
    if manifest.pointer("/publishConfig/access").is_none() {
        publish.args(["--access", "public"]);
    }
    if let Some(tag) = &package.tag {
        publish.args(["--tag", tag]);
    }
    let status = publish
        .stdout(std::io::stderr())
        .status()
        .context("could not start the package manager")?;
    if !status.success() {
        anyhow::bail!("publishing {}@{version} failed with {status}", package.name);
    }
    Ok(())
}

struct Target<'a> {
    name: &'a str,
    package: &'a Package,
    version: Version,
    tag: Option<String>,
    state: Option<State>,
    npm: Vec<NpmReport>,
    release: Option<Value>,
}

impl Target<'_> {
    fn needs_publishing(&self) -> bool {
        matches!(
            self.state,
            Some(State::Absent | State::Tagged | State::Draft)
        ) || self.npm.iter().any(|package| !package.published)
    }
}

/// Why a package is not ready for its first release with Quality. It waits for the
/// next release pull request, which prepares it.
fn waiting(
    config: &ReleaseConfig,
    files: &mut Files,
    upcoming: &BTreeSet<String>,
    name: &str,
) -> Result<Option<String>> {
    if let Some((other, found)) = config.unaligned(files, name)? {
        return Ok(Some(format!(
            "it shares a tag with `{other}`, which is at {found}"
        )));
    }
    let mut members = config.sharing_tag(name);
    if members.is_empty() {
        members.push((name, config.package(name)?));
    }
    for (member, package) in members {
        let version = package.version(files)?;
        if version == "0.0.0" {
            return Ok(Some(format!("`{member}` is still at 0.0.0")));
        }
        // Preparing a version writes its notes, so a package with changes and without
        // notes was never prepared.
        if let (Some(changelog), true) = (&package.changelog, upcoming.contains(member)) {
            let text = files.read_optional(changelog)?.unwrap_or("");
            if super::changelog::sections_for(text, &version).is_empty() {
                return Ok(Some(format!(
                    "`{member}` {version} has pending changes and no notes"
                )));
            }
        }
    }
    Ok(None)
}

pub fn publish(root: &Path, config: &ReleaseConfig, options: &PublishOptions) -> Result<()> {
    let mut files = Files::new(root);
    for name in &options.only {
        config.package(name)?;
    }
    // One tag announces every package that shares it, so they publish together.
    let selected: Vec<(&str, &Package)> = config
        .packages
        .iter()
        .filter(|(name, _)| {
            options.only.is_empty()
                || options.only.contains(name)
                || config
                    .sharing_tag(name)
                    .iter()
                    .any(|(other, _)| options.only.iter().any(|only| only == other))
        })
        .map(|(name, package)| (name.as_str(), package))
        .filter(|(_, package)| package.tag.is_some() || !package.npm.is_empty())
        .collect();
    let assets = collect_assets(root, &options.assets)?;
    let tagged = selected
        .iter()
        .filter(|(name, package)| package.has_release() && config.leads_tag(name))
        .count();
    if !assets.is_empty() && tagged != 1 {
        anyhow::bail!("choose the package that receives the assets with --package");
    }

    let github = GitHub::new(root, config)?;
    let commit = git(root, &["rev-parse", "HEAD"])?;
    // A broken change file belongs to the next release, so it does not stop this one.
    let upcoming: BTreeSet<String> = super::pending(root, config, &mut files, None)
        .map(|(_, _, releases)| releases.into_iter().map(|release| release.name).collect())
        .unwrap_or_default();
    let mut targets = Vec::new();
    let mut inspected: HashMap<String, (State, Option<Value>)> = HashMap::new();
    for (name, package) in selected {
        let version = package.version(&mut files)?;
        let parsed =
            Version::parse(&version).with_context(|| format!("release package `{name}`"))?;
        let tag = package.tag_for(&version);
        let (state, release) = match &tag {
            Some(tag) => {
                if !inspected.contains_key(tag) {
                    let found = inspect(&github, config, name, &version, tag, &commit)?;
                    inspected.insert(tag.clone(), found);
                }
                let (state, release) = inspected[tag].clone();
                (Some(state), release)
            }
            None => (None, None),
        };
        let npm = npm_packages(root, package, &version)?;
        // npm is published before the tag, so this commit is not the one to repair it.
        let target = Target {
            name,
            package,
            version: parsed,
            tag,
            state,
            npm,
            release,
        };
        let reason = if target.needs_publishing() {
            waiting(config, &mut files, &upcoming, name)?
        } else {
            None
        };
        if let Some(reason) = reason {
            let message = format!("`{name}` waits for the next release: {reason}");
            if !options.only.is_empty() {
                anyhow::bail!(message);
            }
            eprintln!("{message}");
            continue;
        }
        let earlier = target.state == Some(State::Earlier);
        if earlier && target.npm.iter().any(|package| package.new) {
            anyhow::bail!(
                "`{name}` is new, but the tag for {version} already exists; describe it with `quality release add` so the next version includes it"
            );
        }
        if earlier && target.npm.iter().any(|package| !package.published) {
            anyhow::bail!(
                "`{name}` {version} is tagged on an earlier commit but missing from npm; rerun the release from its tag"
            );
        }
        targets.push(target);
    }

    let unpublished: Vec<String> = targets
        .iter()
        .filter(|target| target.needs_publishing())
        .map(|target| target.name.to_owned())
        .collect();
    if !unpublished.is_empty() {
        let report = super::check(root, config, None, &unpublished)?;
        // A change that landed after this version was prepared belongs to the next one.
        let findings: Vec<_> = report
            .findings
            .iter()
            .filter(|finding| finding.rule != super::Rule::PendingChange)
            .collect();
        if !findings.is_empty() {
            let findings: Vec<String> = findings
                .iter()
                .map(|finding| format!("  {}: {}", finding.file.display(), finding.message))
                .collect();
            anyhow::bail!(
                "the checkout is not ready to release:\n{}",
                findings.join("\n")
            );
        }
        // Inspection is useful before everything is committed; publishing is not.
        if !options.dry_run
            && !git(root, &["status", "--porcelain", "--untracked-files=no"])?.is_empty()
        {
            anyhow::bail!("commit or discard local changes before publishing");
        }
        // npm comes first, so find out now whether the commit can be tagged.
        if !options.dry_run && github.get(&format!("git/commits/{commit}"))?.is_none() {
            anyhow::bail!("commit {commit} is not on GitHub; push it before publishing");
        }
    }
    let pending: Vec<(&NpmReport, &Version)> = targets
        .iter()
        .flat_map(|target| target.npm.iter().map(|package| (package, &target.version)))
        .filter(|(package, _)| !package.published)
        .collect();
    let pending = publish_order(&pending);
    refuse_new_packages(root, &pending)?;
    let publishing: Vec<&str> = targets.iter().map(|target| target.name).collect();
    refuse_missing_dependencies(root, config, &mut files, &publishing, &pending)?;
    for target in &targets {
        check_released_assets(target, &assets)?;
    }

    let report = PublishReport {
        schema_version: REPORT_SCHEMA_VERSION,
        repository: github.repository.clone(),
        commit: commit.clone(),
        dry_run: options.dry_run,
        published: !unpublished.is_empty(),
        packages: targets
            .iter()
            .map(|target| PackageReport {
                name: target.name.to_owned(),
                version: target.version.to_string(),
                prerelease: target.version.is_prerelease(),
                tag: target.tag.clone(),
                state: target.state,
                npm: target.npm.clone(),
                publish: target.needs_publishing(),
            })
            .collect(),
    };
    if !options.dry_run {
        if !unpublished.is_empty() {
            for step in &config.before_publish {
                step.run(root)?;
            }
        }
        // npm cannot be undone or replaced, so a tag never announces a package it lacks.
        for (package, version) in &pending {
            eprintln!("Publishing {}@{version} to npm", package.name);
            npm_publish(root, package, version)?;
        }
        confirm_published(root, &pending)?;
        let leaders = || {
            targets
                .iter()
                .filter(|target| config.leads_tag(target.name))
        };
        for target in leaders() {
            publish_release(&github, config, target, &commit, &assets, &mut files)?;
        }
        if options.promote {
            for target in leaders() {
                if target.state != Some(State::Earlier) {
                    promote_target(&github, config, target, &commit)?;
                }
            }
        }
    }
    print_report(&report, &pending, options.format)
}

/// A published release is immutable: it already has these files, or the run fails.
fn check_released_assets(target: &Target, assets: &BTreeMap<String, PathBuf>) -> Result<()> {
    let (Some(State::Released), Some(release)) = (target.state, &target.release) else {
        return Ok(());
    };
    let attached: Vec<&str> = release
        .get("assets")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|asset| asset.get("name").and_then(Value::as_str))
        .collect();
    let missing: Vec<&str> = assets
        .keys()
        .map(String::as_str)
        .filter(|name| !attached.contains(name))
        .collect();
    if !missing.is_empty() {
        anyhow::bail!(
            "release `{}` is already published without {}",
            target.tag.as_deref().unwrap_or_default(),
            missing.join(", ")
        );
    }
    Ok(())
}

fn publish_release(
    github: &GitHub,
    config: &ReleaseConfig,
    target: &Target,
    commit: &str,
    assets: &BTreeMap<String, PathBuf>,
    files: &mut Files,
) -> Result<()> {
    let (Some(tag), Some(state)) = (&target.tag, target.state) else {
        return Ok(());
    };
    if matches!(state, State::Released | State::Earlier) {
        return Ok(());
    }
    let version = target.version.to_string();
    let title = target.package.title.as_ref().map_or_else(
        || tag.clone(),
        |title| title.replace(VERSION_PLACEHOLDER, &version),
    );
    if state == State::Absent {
        eprintln!("Creating tag {tag}");
        let object = github.send(
            "POST",
            "git/tags",
            &serde_json::json!({
                "tag": tag, "message": title, "object": commit, "type": "commit",
            }),
        )?;
        github.send(
            "POST",
            "git/refs",
            &serde_json::json!({
                "ref": format!("refs/tags/{tag}"), "sha": text_at(&object, "/sha")?,
            }),
        )?;
    }
    if !target.package.github_release {
        eprintln!("Published {tag}");
        return Ok(());
    }
    if state != State::Draft {
        // A draft keeps an interrupted upload from being public.
        let mut notes = tempfile::NamedTempFile::new()?;
        notes.write_all(
            config
                .release_notes(files, target.name, &version)?
                .as_bytes(),
        )?;
        notes.flush()?;
        eprintln!("Creating release {tag}");
        github.gh(&[
            OsStr::new("release"),
            OsStr::new("create"),
            OsStr::new(tag),
            OsStr::new("--repo"),
            OsStr::new(&github.repository),
            OsStr::new("--verify-tag"),
            OsStr::new("--draft"),
            OsStr::new("--title"),
            OsStr::new(&title),
            OsStr::new(if target.version.is_prerelease() {
                "--prerelease"
            } else {
                "--prerelease=false"
            }),
            OsStr::new("--notes-file"),
            notes.path().as_os_str(),
        ])?;
    }
    if !assets.is_empty() {
        eprintln!("Uploading {} assets to {tag}", assets.len());
        let mut args: Vec<&OsStr> = [
            "release",
            "upload",
            tag,
            "--repo",
            &github.repository,
            "--clobber",
        ]
        .map(OsStr::new)
        .to_vec();
        args.extend(assets.values().map(|path| path.as_os_str()));
        github.gh(&args)?;
    }
    github.gh(&[
        "release",
        "edit",
        tag,
        "--repo",
        &github.repository,
        "--draft=false",
        "--latest=false",
    ])?;
    eprintln!("Published {tag}");
    Ok(())
}

pub fn promote(root: &Path, config: &ReleaseConfig, only: &[String]) -> Result<()> {
    let mut files = Files::new(root);
    for name in only {
        config.package(name)?;
    }
    let github = GitHub::new(root, config)?;
    let commit = git(root, &["rev-parse", "HEAD"])?;
    for (name, package) in &config.packages {
        let chosen = only.is_empty()
            || config
                .sharing_tag(name)
                .iter()
                .any(|(member, _)| only.iter().any(|name| name == member));
        if !chosen || !config.leads_tag(name) {
            continue;
        }
        if let Some((other, found)) = config.unaligned(&mut files, name)? {
            anyhow::bail!(
                "`{name}` shares a tag with `{other}`, which is at {found}; prepare a release that aligns them first"
            );
        }
        let version = package.version(&mut files)?;
        let target = Target {
            name,
            package,
            tag: package.tag_for(&version),
            version: Version::parse(&version)?,
            state: None,
            npm: Vec::new(),
            release: None,
        };
        promote_target(&github, config, &target, &commit)?;
    }
    Ok(())
}

/// Moves the major tag and GitHub's latest release forward, never back. Both are
/// read before either changes.
fn promote_target(
    github: &GitHub,
    config: &ReleaseConfig,
    target: &Target,
    commit: &str,
) -> Result<()> {
    let (Some(tag), package, version) = (&target.tag, target.package, &target.version) else {
        return Ok(());
    };
    if version.is_prerelease() {
        eprintln!("{tag} is a prerelease and is not promoted.");
        return Ok(());
    }
    if !package.major_tag && !config.owns_latest(package) {
        return Ok(());
    }
    match github.tag_commit(tag)? {
        Some(tagged) if tagged == commit => {}
        Some(tagged) => anyhow::bail!("tag `{tag}` is on {tagged}, not on {commit}"),
        None => anyhow::bail!("tag `{tag}` does not exist; publish it first"),
    }

    let major_tag = package
        .tag_for(&version.major.to_string())
        .filter(|_| package.major_tag && version.major > 0);
    let current_major = match &major_tag {
        Some(major_tag) => github.tag_commit(major_tag)?,
        None => None,
    };
    let move_major =
        match (&major_tag, &current_major) {
            (None, _) => false,
            (Some(_), None) => true,
            (Some(major_tag), Some(current)) => {
                let mut versions = Vec::new();
                for declared in github.versions_at(config, target.name, current)? {
                    versions.push(Version::parse(&declared).with_context(|| {
                        format!("could not read the version behind `{major_tag}`")
                    })?);
                }
                let declared = versions
                    .into_iter()
                    .reduce(|newest, next| if next > newest { next } else { newest })
                    .context("a tagged commit declares a version")?;
                if declared.major != version.major {
                    anyhow::bail!("`{major_tag}` points to version {declared}");
                }
                newer(version, &declared, commit == current, major_tag)?
            }
        };

    let mut mark_latest = false;
    if config.owns_latest(package) {
        mark_latest = match github.get("releases/latest")? {
            None => true,
            Some(latest) => {
                let latest = text_at(&latest, "/tag_name")?;
                match package.version_in(&latest) {
                    Some(current) => newer(version, &current, &latest == tag, "latest release")?,
                    // The marker belongs to something this package replaces.
                    None => true,
                }
            }
        };
    }

    if let Some(major_tag) = &major_tag {
        if !move_major {
            eprintln!("Keeping {major_tag}.");
        } else if current_major.is_some() {
            github.send(
                "PATCH",
                &format!("git/refs/tags/{}", encode(major_tag)),
                &serde_json::json!({ "sha": commit, "force": true }),
            )?;
            eprintln!("Moved {major_tag} to {version}.");
        } else {
            github.send(
                "POST",
                "git/refs",
                &serde_json::json!({ "ref": format!("refs/tags/{major_tag}"), "sha": commit }),
            )?;
            eprintln!("Created {major_tag} at {version}.");
        }
    }
    if mark_latest {
        github.gh(&[
            "release",
            "edit",
            tag,
            "--repo",
            &github.repository,
            "--latest",
        ])?;
        eprintln!("{tag} is now the latest release.");
    }
    Ok(())
}

/// Whether a pointer should move. Equal precedence on different commits is ambiguous.
fn newer(candidate: &Version, current: &Version, same: bool, pointer: &str) -> Result<bool> {
    let precedence = |version: &Version| Version {
        build: None,
        ..version.clone()
    };
    if precedence(candidate) == precedence(current) && !same {
        anyhow::bail!("`{pointer}` already points to a different release of {current}");
    }
    Ok(candidate > current && !same)
}

fn print_report(
    report: &PublishReport,
    pending: &[(&NpmReport, &Version)],
    format: CiOutputFormat,
) -> Result<()> {
    if matches!(format, CiOutputFormat::Json) {
        println!("{}", serde_json::to_string_pretty(report)?);
        return Ok(());
    }
    for package in &report.packages {
        println!(
            "{} {}: {}",
            package.name,
            package.version,
            match (package.publish, report.dry_run) {
                (false, _) => "already released",
                (true, true) => "would be published",
                (true, false) => "published",
            }
        );
    }
    if report.dry_run && !pending.is_empty() {
        println!("npm, in this order:");
        for (package, version) in pending {
            let tag = package.tag.as_deref().unwrap_or("latest");
            let new = if package.new { ", a new package" } else { "" };
            println!("  {}@{version} ({tag}{new})", package.name);
        }
    }
    if report.packages.is_empty() {
        println!("No package has a `tag` or `npm` entry to publish.");
    }
    Ok(())
}

pub fn pull_request(
    root: &Path,
    config: &ReleaseConfig,
    base: &str,
    branch: &str,
    dry_run: bool,
) -> Result<()> {
    if branch == base {
        anyhow::bail!("--branch must differ from --base, because Quality force-pushes it");
    }
    let mut files = Files::new(root);
    let (_, _, releases) = super::pending(root, config, &mut files, None)?;
    if releases.is_empty() {
        println!("No pending changes to release.");
        return Ok(());
    }
    if dry_run {
        super::version(root, config, None, true)?;
        println!("Would push {branch} and open a pull request into {base}.");
        for workflow in &config.checks {
            println!("Would start {workflow} on {branch}.");
        }
        return Ok(());
    }
    if !git(root, &["status", "--porcelain"])?.is_empty() {
        anyhow::bail!("commit or discard local changes before preparing the release");
    }
    let github = GitHub::new(root, config)?;
    let open = github.gh(&[
        "pr",
        "list",
        "--repo",
        &github.repository,
        "--base",
        base,
        "--state",
        "open",
        "--limit",
        "200",
        "--json",
        "number,headRefName,isCrossRepository",
    ])?;
    let open: Vec<Value> = serde_json::from_str(&open).context("could not list pull requests")?;
    let own: Vec<(&str, u64)> = open
        .iter()
        .filter(|request| request.get("isCrossRepository") != Some(&Value::Bool(true)))
        .filter_map(|request| {
            Some((
                request.get("headRefName")?.as_str()?,
                request.get("number")?.as_u64()?,
            ))
        })
        .collect();
    if let Some((other, number)) = own
        .iter()
        .find(|(head, _)| *head != branch && head.starts_with("release/"))
    {
        println!("Pull request #{number} already prepares a release on {other}.");
        return Ok(());
    }

    let original = git(root, &["rev-parse", "--abbrev-ref", "HEAD"])?;
    let original = if original == "HEAD" {
        git(root, &["rev-parse", "HEAD"])?
    } else {
        original
    };
    git(root, &["checkout", "--quiet", "-B", branch])?;
    let result = push_release(root, config, &github, base, branch, &own);
    if result.is_ok() {
        git(root, &["checkout", "--quiet", &original])?;
    }
    result.with_context(|| format!("the release is prepared on local branch `{branch}`"))
}

fn push_release(
    root: &Path,
    config: &ReleaseConfig,
    github: &GitHub,
    base: &str,
    branch: &str,
    open: &[(&str, u64)],
) -> Result<()> {
    let releases = super::version(root, config, None, false)?;
    // One tag for everything names the release better than a list of packages.
    let tags: BTreeSet<Option<String>> = releases
        .iter()
        .map(|release| config.packages[&release.name].tag_for(&release.next.to_string()))
        .collect();
    let title = match (releases.as_slice(), tags.first()) {
        ([release], _) => format!("chore(release): prepare {} {}", release.name, release.next),
        (_, Some(Some(tag))) if tags.len() == 1 => format!("chore(release): prepare {tag}"),
        _ => "chore(release): prepare package versions".to_owned(),
    };
    let mut body = "Merging this pull request releases these versions. Quality updates it when more changes land.\n".to_owned();
    let mut files = Files::new(root);
    for release in &releases {
        let package = &config.packages[&release.name];
        body.push_str(&format!("\n## {} {}\n\n", release.name, release.next));
        match &package.changelog {
            Some(_) => body.push_str(&package.notes(&mut files, &release.next.to_string())?),
            None => body.push_str("This package has no changelog.\n"),
        }
    }
    // GitHub rejects longer descriptions.
    if body.chars().count() > 60_000 {
        body = body.chars().take(60_000).collect();
        body.push_str("\n\nThe changelogs hold the rest of these notes.\n");
    }

    git(root, &["add", "--all"])?;
    let mut commit = Vec::new();
    if crate::changes::git(root, &["config", "user.email"])?
        .stdout
        .is_empty()
    {
        commit.extend([
            "-c",
            "user.name=github-actions[bot]",
            "-c",
            "user.email=41898282+github-actions[bot]@users.noreply.github.com",
        ]);
    }
    commit.extend(["commit", "--quiet", "--message", &title]);
    git(root, &commit)?;
    git(
        root,
        &[
            "push",
            "--quiet",
            "--force",
            "origin",
            &format!("HEAD:refs/heads/{branch}"),
        ],
    )?;

    let mut file = tempfile::NamedTempFile::new()?;
    file.write_all(body.as_bytes())?;
    file.flush()?;
    let body = file.path().to_str().context("unreadable temporary path")?;
    let existing = open
        .iter()
        .find(|(head, _)| *head == branch)
        .map(|(_, number)| number.to_string());
    let shared = [
        "--repo",
        &github.repository,
        "--title",
        &title,
        "--body-file",
        body,
    ];
    if let Some(number) = existing {
        github.gh(&[&["pr", "edit", &number], shared.as_slice()].concat())?;
        println!("Updated pull request #{number}: {title}");
    } else {
        let url = github.gh(&[
            &["pr", "create", "--base", base, "--head", branch],
            shared.as_slice(),
        ]
        .concat())?;
        println!("Opened {url}: {title}");
    }
    // Pull requests from the default workflow token wait for someone to approve
    // their checks. Started by name, the same workflows run at once.
    for workflow in &config.checks {
        github
            .gh(&[
                "workflow",
                "run",
                workflow,
                "--repo",
                &github.repository,
                "--ref",
                branch,
            ])
            .with_context(|| {
                format!(
                    "the pull request is ready, but {workflow} did not start; it needs a `workflow_dispatch` trigger, and the token needs write access to actions"
                )
            })?;
        println!("Started {workflow} on {branch}.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_github_remotes() {
        for remote in [
            "git@github.com:owner/name.git",
            "https://github.com/owner/name",
            "https://token@github.com/owner/name.git/",
            "ssh://git@github.com/owner/name.git",
        ] {
            assert_eq!(
                repository_from_remote(remote).as_deref(),
                Some("owner/name"),
                "{remote}"
            );
        }
        assert_eq!(
            repository_from_remote("git@github.com-work:owner/name.git").as_deref(),
            Some("owner/name")
        );
        assert_eq!(repository_from_remote("https://example.com/a/b"), None);
        assert_eq!(
            repository_from_remote("https://github.company.com/a/b"),
            None
        );
    }

    #[test]
    fn dependencies_are_published_first() {
        let package = |name: &str, dependencies: &[&str]| NpmReport {
            name: name.to_owned(),
            directory: PathBuf::new(),
            published: false,
            tag: None,
            new: false,
            dependencies: dependencies
                .iter()
                .map(|name| ((*name).to_owned(), "*".to_owned()))
                .collect(),
            registry: None,
        };
        let packages = [
            package("a", &["c", "react"]),
            package("b", &["a"]),
            package("c", &["d"]),
            package("d", &["c"]),
        ];
        let version = Version::parse("1.0.0").unwrap();
        let entries: Vec<_> = packages.iter().map(|package| (package, &version)).collect();
        let order: Vec<&str> = publish_order(&entries)
            .iter()
            .map(|(package, _)| package.name.as_str())
            .collect();
        // `c` and `d` need each other, so their order is free but stable.
        assert_eq!(order, ["d", "c", "a", "b"]);
    }

    #[test]
    fn encodes_scoped_tags() {
        assert_eq!(encode("@scope/a@1.0.0"), "%40scope%2Fa%401.0.0");
    }

    #[test]
    fn pointers_only_move_forward() {
        let version = |text: &str| Version::parse(text).unwrap();
        assert!(newer(&version("2.1.0"), &version("2.0.0"), false, "v2").unwrap());
        assert!(!newer(&version("2.0.1"), &version("2.1.0"), false, "v2").unwrap());
        assert!(!newer(&version("2.1.0"), &version("2.1.0"), true, "v2").unwrap());
        assert!(newer(&version("2.1.0"), &version("2.1.0"), false, "v2").is_err());
        assert!(newer(&version("2.1.0+b"), &version("2.1.0+a"), false, "v2").is_err());
    }
}
