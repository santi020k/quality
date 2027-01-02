use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::changes::ChangeSet;
use crate::config::{DiagnosticParser, FileMode, TaskConfig, ToolConfig};
use crate::project::Project;
use crate::runner::Operation;

pub(crate) const RUSTFMT_CONFIG: [&str; 2] = ["rustfmt.toml", ".rustfmt.toml"];
pub(crate) const CLIPPY_CONFIG: [&str; 2] = ["clippy.toml", ".clippy.toml"];

#[derive(Clone, Debug)]
pub struct Tool {
    pub id: &'static str,
    pub name: &'static str,
    pub executable: &'static str,
    pub install_hint: &'static str,
    detector: fn(&Project) -> bool,
    check_args: &'static [&'static str],
    /// Verifies formatting only, for tools whose check also lints.
    format_check_args: Option<&'static [&'static str]>,
    format_args: Option<&'static [&'static str]>,
    fix_args: Option<&'static [&'static str]>,
}

#[derive(Clone, Debug)]
pub struct Invocation {
    pub id: String,
    pub name: String,
    pub command: PathBuf,
    pub working_directory: PathBuf,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub parser: DiagnosticParser,
    pub required: bool,
    pub install_hint: String,
    pub timeout_seconds: Option<u64>,
    /// Most bytes of output to keep, when more than the run's limit.
    pub max_output_bytes: Option<usize>,
    /// Invocation IDs that must pass first; IDs absent from a run are ignored.
    pub requires_files: Vec<String>,
    pub outputs: Vec<String>,
    pub depends_on: Vec<String>,
    /// Present only when the invocation declares what decides its result.
    pub cache: Option<crate::cache::CacheSpec>,
}

impl Tool {
    pub fn detect(&self, project: &Project) -> bool {
        (self.detector)(project)
    }

    /// Whether a missing executable fails the check when quality.yml does not say.
    /// Actionlint found only because the repository has workflows is optional: it
    /// runs where it is installed, and stays out of the way where it is not.
    pub fn default_required(&self, project: &Project) -> bool {
        self.id != "actionlint" || actionlint_configured(project)
    }

    pub fn supports_format_or_fix(&self) -> bool {
        self.format_args.is_some() || self.fix_args.is_some()
    }

    #[cfg(test)]
    pub fn invocation(
        &self,
        project: &Project,
        config: &ToolConfig,
        operation: Operation,
        changes: Option<&ChangeSet>,
    ) -> Option<Invocation> {
        self.invocations(project, config, operation, changes)
            .into_iter()
            .next()
    }

    pub fn invocations(
        &self,
        project: &Project,
        config: &ToolConfig,
        operation: Operation,
        changes: Option<&ChangeSet>,
    ) -> Vec<Invocation> {
        let enabled = config.enabled.unwrap_or_else(|| self.detect(project));
        if !enabled || (matches!(operation, Operation::Check) && config.check == Some(false)) {
            return Vec::new();
        }

        self.working_directories(project, config)
            .into_iter()
            .filter_map(|working_directory| {
                self.invocation_at(project, config, operation, changes, working_directory)
            })
            .collect()
    }

    fn invocation_at(
        &self,
        project: &Project,
        config: &ToolConfig,
        operation: Operation,
        changes: Option<&ChangeSet>,
        working_directory: PathBuf,
    ) -> Option<Invocation> {
        let defaults = match operation {
            Operation::Check => Some(self.check_args),
            Operation::CheckFormat => self
                .format_args
                .map(|_| self.format_check_args.unwrap_or(self.check_args)),
            Operation::Format => self.format_args,
            Operation::Fix => self.fix_args.or(self.format_args),
        }?;
        // A customized formatter command is verified in check mode: the same
        // arguments without writing (`--write` or its `--fix` alias), reporting
        // through the annotation parser.
        let format_check_override = config.format_args.as_ref().map(|arguments| {
            let mut arguments: Vec<_> = arguments
                .iter()
                .filter(|argument| {
                    !["--write", "--fix"].iter().any(|flag| {
                        argument.as_str() == *flag || argument.starts_with(&format!("{flag}="))
                    })
                })
                .cloned()
                .collect();
            if !arguments
                .iter()
                .any(|argument| argument.starts_with("--reporter"))
            {
                let position = arguments
                    .iter()
                    .position(|argument| argument == "format")
                    .map_or(arguments.len(), |index| index + 1);
                arguments.insert(position, "--reporter=github".to_owned());
            }
            arguments
        });
        let configured = match operation {
            Operation::CheckFormat if self.format_check_args.is_some() => &format_check_override,
            Operation::Check | Operation::CheckFormat => &config.check_args,
            Operation::Format => &config.format_args,
            Operation::Fix => &config.fix_args,
        };
        // A command override is assumed to be CLI-compatible (for example, a pinned
        // binary). Custom arguments opt out because appending paths to an arbitrary
        // Gradle or wrapper task may change its meaning.
        let customized = configured.is_some();
        let mut args = configured
            .clone()
            .unwrap_or_else(|| defaults.iter().map(|value| (*value).to_owned()).collect());
        let mut env = BTreeMap::new();

        if let Some(changes) = changes {
            let workspace = working_directory
                .strip_prefix(&project.root)
                .unwrap_or(Path::new(""));
            let relevant: Vec<_> = changes
                .files
                .iter()
                .filter_map(|path| path.strip_prefix(workspace).ok())
                .filter(|path| self.accepts_changed_path(path))
                .map(Path::to_path_buf)
                .collect();
            let active_relevant: Vec<_> = relevant
                .iter()
                .filter(|path| {
                    let repository_path = workspace.join(path);
                    !changes.is_deleted(&repository_path)
                })
                .cloned()
                .collect();
            let check_workspace = changes.workspace_link_changed(workspace)
                || changes
                    .selection_paths()
                    .any(|path| self.configuration_path(path, workspace));
            if relevant.is_empty() && !check_workspace {
                return None;
            }
            if !customized && !check_workspace {
                if active_relevant.is_empty() && self.scopes_changed_files() {
                    return None;
                }
                self.scope_args(&working_directory, &active_relevant, &mut args, &mut env);
            }
        }

        let command = config.command.clone().unwrap_or_else(|| {
            if self.id == "android-lint" {
                let wrapper = working_directory.join("gradlew");
                if wrapper.exists() {
                    return wrapper;
                }
            }
            if matches!(
                self.id,
                "eslint"
                    | "prettier"
                    | "biome"
                    | "oxlint"
                    | "astro-check"
                    | "cspell"
                    | "tilde"
                    | "knip"
                    | "santi-og"
            ) {
                let local = working_directory
                    .join("node_modules/.bin")
                    .join(self.executable);
                if local.exists() {
                    return local;
                }
                let root_local = project.root.join("node_modules/.bin").join(self.executable);
                if root_local.exists() {
                    return root_local;
                }
            }
            PathBuf::from(self.executable)
        });

        let relative_workspace = working_directory
            .strip_prefix(&project.root)
            .unwrap_or(Path::new(""));
        let nested = !relative_workspace.as_os_str().is_empty();

        Some(Invocation {
            id: if nested {
                format!("{}@{}", self.id, relative_workspace.display())
            } else {
                self.id.to_owned()
            },
            name: if nested {
                format!("{} ({})", self.name, relative_workspace.display())
            } else {
                self.name.to_owned()
            },
            command,
            working_directory,
            args,
            env,
            parser: match self.id {
                "codespell" => DiagnosticParser::Codespell,
                "eslint" => DiagnosticParser::EslintJson,
                "swiftlint" => DiagnosticParser::SwiftlintJson,
                "ktlint" => DiagnosticParser::KtlintJson,
                "santi-og" => DiagnosticParser::SantiOgJson,
                "typos" => DiagnosticParser::TyposJson,
                "tilde" => DiagnosticParser::TildeJson,
                "biome" | "oxlint" | "knip" => DiagnosticParser::GithubAnnotations,
                _ => DiagnosticParser::Generic,
            },
            required: config
                .required
                .unwrap_or_else(|| self.default_required(project)),
            install_hint: self.install_hint.to_owned(),
            timeout_seconds: config.timeout_seconds,
            max_output_bytes: None,
            requires_files: if matches!(operation, Operation::Check) {
                config.requires_files.clone()
            } else {
                Vec::new()
            },
            outputs: Vec::new(),
            depends_on: if matches!(operation, Operation::Check) {
                config.depends_on.clone()
            } else {
                Vec::new()
            },
            cache: None,
        })
    }

    fn working_directories(&self, project: &Project, config: &ToolConfig) -> Vec<PathBuf> {
        if let Some(directory) = &config.working_directory {
            return vec![workspace_path(&project.root, directory)];
        }
        let relative = match self.id {
            "android-lint" => android_workspaces(project),
            "detekt" | "ktlint" => kotlin_workspaces(project),
            "swiftlint" | "swiftformat" => swift_workspaces(project),
            "cargo-fmt" | "cargo-clippy" => cargo_workspaces(project),
            "astro-check" => astro_workspaces(project),
            "santi-og" => santi_og_workspaces(project),
            _ => vec![PathBuf::new()],
        };
        relative
            .into_iter()
            .map(|directory| workspace_path(&project.root, &directory))
            .collect()
    }

    fn accepts_changed_path(&self, path: &Path) -> bool {
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or("");
        match self.id {
            "swiftlint" | "swiftformat" => extension == "swift",
            "cargo-fmt" | "cargo-clippy" => matches!(extension, "rs" | "toml"),
            "astro-check" => matches!(
                extension,
                "astro" | "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "mts" | "cts"
            ),
            "android-lint" => matches!(
                extension,
                "kt" | "kts" | "java" | "xml" | "gradle" | "properties" | "toml"
            ),
            "detekt" | "ktlint" => matches!(extension, "kt" | "kts"),
            "eslint" => matches!(
                extension,
                "js" | "jsx"
                    | "ts"
                    | "tsx"
                    | "mjs"
                    | "cjs"
                    | "mts"
                    | "cts"
                    | "astro"
                    | "vue"
                    | "svelte"
            ),
            "prettier" => matches!(
                extension,
                "js" | "jsx"
                    | "ts"
                    | "tsx"
                    | "mjs"
                    | "cjs"
                    | "mts"
                    | "cts"
                    | "astro"
                    | "vue"
                    | "svelte"
                    | "json"
                    | "json5"
                    | "css"
                    | "scss"
                    | "less"
                    | "html"
                    | "md"
                    | "mdx"
                    | "yaml"
                    | "yml"
                    | "graphql"
            ),
            "biome" => matches!(
                extension,
                "js" | "jsx"
                    | "ts"
                    | "tsx"
                    | "mjs"
                    | "cjs"
                    | "mts"
                    | "cts"
                    | "json"
                    | "jsonc"
                    | "css"
                    | "graphql"
                    | "gql"
                    | "html"
                    | "astro"
                    | "vue"
                    | "svelte"
            ),
            "oxlint" => matches!(
                extension,
                "js" | "jsx"
                    | "ts"
                    | "tsx"
                    | "mjs"
                    | "cjs"
                    | "mts"
                    | "cts"
                    | "astro"
                    | "vue"
                    | "svelte"
            ),
            "codespell" | "typos" | "tilde" => true,
            "cspell" => matches!(
                extension,
                "astro"
                    | "css"
                    | "graphql"
                    | "html"
                    | "java"
                    | "js"
                    | "json"
                    | "jsx"
                    | "kt"
                    | "kts"
                    | "md"
                    | "mdx"
                    | "mjs"
                    | "rs"
                    | "scss"
                    | "swift"
                    | "ts"
                    | "tsx"
                    | "vue"
                    | "yaml"
                    | "yml"
            ),
            "knip" => matches!(
                extension,
                "astro" | "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts"
            ),
            "actionlint" => {
                matches!(extension, "yml" | "yaml")
                    && path.starts_with(Path::new(".github/workflows"))
            }
            // The package's content-aware cache decides whether a changed project
            // input actually invalidates an output, so changed mode stays conservative.
            "santi-og" => true,
            _ => false,
        }
    }

    fn configuration_path(&self, path: &Path, workspace: &Path) -> bool {
        let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
            return false;
        };
        if name == "quality.yml" {
            return true;
        }
        // Referenced TypeScript projects often split app, test and build settings.
        if matches!(self.id, "astro-check" | "eslint" | "oxlint" | "knip")
            && name.starts_with("tsconfig.")
            && name.ends_with(".json")
        {
            return true;
        }
        match self.id {
            "swiftlint" => name == ".swiftlint.yml",
            "swiftformat" => name == ".swiftformat",
            "cargo-fmt" => {
                matches!(name, "Cargo.toml" | "Cargo.lock") || RUSTFMT_CONFIG.contains(&name)
            }
            "cargo-clippy" => {
                matches!(name, "Cargo.toml" | "Cargo.lock") || CLIPPY_CONFIG.contains(&name)
            }
            "astro-check" => {
                name == "package.json"
                    || name.starts_with("astro.config.")
                    || javascript_workspace_configuration(name)
            }
            "android-lint" => matches!(
                name,
                "lint.xml"
                    | "build.gradle"
                    | "build.gradle.kts"
                    | "settings.gradle"
                    | "settings.gradle.kts"
                    | "gradle.properties"
                    | "libs.versions.toml"
            ),
            "detekt" => matches!(
                name,
                "detekt.yml" | "detekt.yaml" | "build.gradle" | "build.gradle.kts"
            ),
            "ktlint" => name == ".editorconfig",
            "eslint" => {
                name == "package.json"
                    || name.starts_with("eslint.config.")
                    || name.starts_with(".eslintrc")
                    || javascript_workspace_configuration(name)
            }
            "prettier" => {
                let directory = path.parent().unwrap_or(Path::new(""));
                name == "package.json"
                    || (name == ".prettierignore" && directory == workspace)
                    || (name == ".editorconfig"
                        && (directory.starts_with(workspace) || workspace.starts_with(directory)))
                    || name.starts_with(".prettierrc")
                    || name.starts_with("prettier.config.")
                    || javascript_workspace_configuration(name)
            }
            "biome" => {
                // Biome reads `.editorconfig` and, with `vcs.useIgnoreFile`, Git's ignore files,
                // which can exclude a tracked file that no changed path names.
                matches!(
                    name,
                    "package.json" | "biome.json" | "biome.jsonc" | ".editorconfig" | ".gitignore"
                ) || javascript_workspace_configuration(name)
            }
            "oxlint" => {
                name == "package.json"
                    || name == ".oxlintrc.json"
                    || name.starts_with("oxlint.config.")
                    || javascript_workspace_configuration(name)
            }
            "cspell" => {
                name == "package.json"
                    || name == "cspell.json"
                    || name == "cspell.yaml"
                    || name == "cspell.yml"
                    || name.starts_with("cspell.config.")
                    || javascript_workspace_configuration(name)
            }
            "codespell" => {
                name == ".codespellrc" || name == "setup.cfg" || name == "pyproject.toml"
            }
            "typos" => matches!(
                name,
                "typos.toml" | "_typos.toml" | ".typos.toml" | "Cargo.toml" | "pyproject.toml"
            ),
            "tilde" => matches!(name, "tilde.toml" | ".tilde.toml"),
            "knip" => {
                name == "package.json"
                    || name.starts_with("knip.json")
                    || name.starts_with("knip.config.")
                    || javascript_workspace_configuration(name)
            }
            "actionlint" => {
                matches!(
                    name,
                    "actionlint.yaml" | "actionlint.yml" | ".actionlint.yaml" | ".actionlint.yml"
                )
            }
            "santi-og" => {
                name == "package.json"
                    || name == ".og-cache.json"
                    || name.starts_with("og.config.")
                    || name.starts_with("og.audit.config.")
                    || name.starts_with("generate-og-images.")
                    || javascript_workspace_configuration(name)
            }
            _ => false,
        }
    }

    fn scope_args(
        &self,
        working_directory: &Path,
        files: &[PathBuf],
        args: &mut Vec<String>,
        env: &mut BTreeMap<String, String>,
    ) {
        match self.id {
            "swiftlint" => {
                args.push("--use-script-input-files".to_owned());
                env.insert(
                    "SCRIPT_INPUT_FILE_COUNT".to_owned(),
                    files.len().to_string(),
                );
                for (index, path) in files.iter().enumerate() {
                    env.insert(
                        format!("SCRIPT_INPUT_FILE_{index}"),
                        working_directory.join(path).display().to_string(),
                    );
                }
            }
            "swiftformat" | "eslint" | "prettier" | "biome" | "oxlint" | "cspell" | "codespell"
            | "typos" | "tilde" => {
                args.retain(|arg| arg != ".");
                args.extend(files.iter().map(|path| file_argument(path)));
            }
            "ktlint" => {
                args.extend(files.iter().map(|path| file_argument(path)));
            }
            "detekt" => {
                if !files
                    .iter()
                    .any(|path| path.to_string_lossy().contains(','))
                {
                    args.push("--input".to_owned());
                    args.push(
                        files
                            .iter()
                            .map(|path| file_argument(path))
                            .collect::<Vec<_>>()
                            .join(","),
                    );
                }
            }
            // These adapters analyze their workspace as a unit.
            "android-lint" | "cargo-fmt" | "cargo-clippy" | "astro-check" => {}
            _ => {}
        }
    }

    fn scopes_changed_files(&self) -> bool {
        matches!(
            self.id,
            "swiftlint"
                | "swiftformat"
                | "detekt"
                | "ktlint"
                | "eslint"
                | "prettier"
                | "biome"
                | "oxlint"
                | "cspell"
                | "codespell"
                | "typos"
                | "tilde"
        )
    }
}

/// Turns on an adapter's own file cache in its directory under the Quality
/// cache directory. Customized arguments are left alone: they may already
/// configure a cache, or wrap the tool in a command that would not understand
/// the flags.
///
/// ESLint's cache is opt-in, with `tools.eslint.cache: true`, because ESLint
/// caches each file by its own contents: a type-aware or cross-file rule can
/// reuse a stale pass after another file changes. Content hashing keeps the
/// cache valid on fresh CI checkouts, where modification times differ.
///
/// Tilde's cache is on unless `tools.tilde.cache: false`. Tilde 1.1 keys it by
/// each file's text, `tilde.toml` with its word lists, and its own release, and
/// reports the same findings with or without it.
pub fn enable_adapter_cache(
    id: &str,
    config: &ToolConfig,
    operation: Operation,
    cache_directory: &Path,
    invocation: &mut Invocation,
) {
    let customized = match operation {
        Operation::Check => config.check_args.is_some(),
        Operation::Fix => config.fix_args.is_some(),
        Operation::CheckFormat | Operation::Format => return,
    };
    if customized
        || invocation
            .args
            .iter()
            .any(|argument| argument.starts_with("--cache") || argument == "--no-cache")
    {
        return;
    }
    // A directory, ending in a separator, so the tool names the files it keeps there.
    let location = |name: &str| {
        let mut location = cache_directory.join(name).display().to_string();
        location.push('/');
        location
    };
    match id {
        "eslint" if config.cache == Some(true) => {
            // Options lead so changed-file paths stay the trailing arguments.
            invocation.args.splice(
                0..0,
                [
                    "--cache".to_owned(),
                    "--cache-location".to_owned(),
                    location(crate::cache::ESLINT_DIRECTORY),
                    "--cache-strategy".to_owned(),
                    "content".to_owned(),
                ],
            );
        }
        "tilde"
            if config.cache != Some(false)
                && invocation
                    .args
                    .first()
                    .is_some_and(|argument| argument == "check") =>
        {
            // `--cache-location` turns on `--cache`. It follows the subcommand,
            // so changed-file paths stay the trailing arguments.
            invocation.args.splice(
                1..1,
                [
                    "--cache-location".to_owned(),
                    location(crate::cache::TILDE_DIRECTORY),
                ],
            );
        }
        _ => {}
    }
}

/// Whether a task applies to this repository. A file-scoped task, one with
/// `file_mode`, needs a file with one of its `extensions`; other tasks always apply.
pub fn task_detects(project: &Project, config: &TaskConfig) -> bool {
    config.file_mode.is_none()
        || config.extensions.is_empty()
        || config
            .extensions
            .iter()
            .any(|extension| project.has_extension(extension))
}

/// Whether the task runs at all: it is enabled and applies to this repository.
pub fn task_active(project: &Project, config: &TaskConfig) -> bool {
    config.enabled && task_detects(project, config)
}

/// The command a task runs for `operation`. Every task checks; a task runs for
/// `quality format` and `quality fix` only when it declares arguments for them.
pub fn task_invocation(
    id: &str,
    config: &TaskConfig,
    project: &Project,
    operation: Operation,
    changes: Option<&ChangeSet>,
) -> Option<Invocation> {
    if !task_active(project, config) {
        return None;
    }
    let check = matches!(operation, Operation::Check);
    let mut args = match operation {
        Operation::Check => config.args.clone(),
        Operation::CheckFormat => config.format_check_args.clone()?,
        Operation::Format => config.format_args.clone()?,
        Operation::Fix => config
            .fix_args
            .clone()
            .or_else(|| config.format_args.clone())?,
    };
    let working_directory = workspace_path(
        &project.root,
        config
            .working_directory
            .as_deref()
            .unwrap_or_else(|| Path::new("")),
    );
    let workspace = working_directory
        .strip_prefix(&project.root)
        .unwrap_or(Path::new(""));
    if let Some(changes) = changes {
        match config.file_mode {
            None => {
                if !project_task_changed(project, changes, workspace, config) {
                    return None;
                }
            }
            Some(mode) => {
                args.extend(changed_task_files(
                    project, changes, workspace, config, mode,
                )?);
            }
        }
    }

    Some(Invocation {
        id: id.to_owned(),
        name: config.name.clone().unwrap_or_else(|| id.to_owned()),
        command: config.command.clone(),
        working_directory,
        args,
        env: config.env.clone(),
        parser: config.parser,
        required: config.required,
        install_hint: config.install_hint.clone().unwrap_or_else(|| {
            format!(
                "Install or configure the `{id}` command declared under `tasks` in quality.yml."
            )
        }),
        timeout_seconds: config.timeout_seconds,
        max_output_bytes: config.max_output_bytes,
        // Ordering, artifacts and result reuse belong to checks. Formatting and fixes
        // write files, so they never reuse a result.
        requires_files: if check {
            config.requires_files.clone()
        } else {
            Vec::new()
        },
        outputs: if check {
            config.outputs.clone()
        } else {
            Vec::new()
        },
        depends_on: if check {
            config.depends_on.clone()
        } else {
            Vec::new()
        },
        cache: (check && config.cacheable()).then(|| {
            // The root policy selects every task. Hash it like any other
            // input so a linked policy also gets the usual symlink safeguards.
            let mut inputs = config.inputs.clone();
            inputs.push("quality.yml".to_owned());
            crate::cache::CacheSpec {
                inputs,
                config_files: config.config_files.clone(),
            }
        }),
    })
}

/// Whether a declared input of the task changed. Inputs select the task the same
/// way they key its cache: by their own paths, and by the pins that join every key.
fn task_input_changed(
    project: &Project,
    changes: &ChangeSet,
    workspace: &Path,
    config: &TaskConfig,
) -> bool {
    if config.inputs.is_empty() {
        return false;
    }
    let prefixes = crate::cache::input_prefixes(&config.inputs);
    changes.linked_inputs.iter().any(|path| {
        crate::cache::input_prefix_overlaps(path, &prefixes)
            || crate::cache::is_pinned_file(path, workspace)
    }) || changes.files.iter().any(|path| {
        crate::cache::is_pinned_file(path, workspace)
            || config
                .inputs
                .iter()
                .any(|input| crate::cache::input_matches(input, path))
            || crate::cache::input_overlaps_unlisted_directory(&project.root, path, &prefixes)
    })
}

/// Selection for a task without `file_mode`. A task that declares no inputs,
/// extensions or configuration files runs on every change.
fn project_task_changed(
    project: &Project,
    changes: &ChangeSet,
    workspace: &Path,
    config: &TaskConfig,
) -> bool {
    if config.extensions.is_empty() && config.config_files.is_empty() && config.inputs.is_empty() {
        return true;
    }
    task_input_changed(project, changes, workspace, config)
        || changes.workspace_link_changed(workspace)
        || configured_file_changed(changes, workspace, &config.config_files)
        || changes.selection_paths().any(|path| {
            path == Path::new("quality.yml")
                || (!config.extensions.is_empty()
                    && path
                        .strip_prefix(workspace)
                        .is_ok_and(|path| accepts_extensions(path, &config.extensions)))
        })
}

/// The arguments that `--changed` adds to a file-scoped task, or `None` when
/// nothing it reads changed. A changed policy, configuration file or input runs the
/// whole workspace; otherwise `append` passes the changed files that still exist.
fn changed_task_files(
    project: &Project,
    changes: &ChangeSet,
    workspace: &Path,
    config: &TaskConfig,
    mode: FileMode,
) -> Option<Vec<String>> {
    let relevant: Vec<_> = changes
        .files
        .iter()
        .filter_map(|path| path.strip_prefix(workspace).ok())
        .filter(|path| accepts_extensions(path, &config.extensions))
        .map(Path::to_path_buf)
        .collect();
    let check_workspace = changes.workspace_link_changed(workspace)
        || changes
            .selection_paths()
            .any(|path| path.file_name().is_some_and(|name| name == "quality.yml"))
        || configured_file_changed(changes, workspace, &config.config_files)
        || task_input_changed(project, changes, workspace, config);
    if relevant.is_empty() && !check_workspace {
        return None;
    }
    if check_workspace || mode == FileMode::Project {
        return Some(Vec::new());
    }
    let active: Vec<String> = relevant
        .iter()
        .filter(|path| !changes.is_deleted(&workspace.join(path)))
        .map(|path| file_argument(path))
        .collect();
    (!active.is_empty()).then_some(active)
}

fn file_argument(path: &Path) -> String {
    let rendered = path.display().to_string();
    if rendered.starts_with('-') {
        Path::new(".").join(path).display().to_string()
    } else {
        rendered
    }
}

fn accepts_extensions(path: &Path, extensions: &[String]) -> bool {
    if extensions.is_empty() {
        return true;
    }
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|extension| extensions.iter().any(|value| value == extension))
}

fn configured_file_changed(changes: &ChangeSet, workspace: &Path, files: &[String]) -> bool {
    if files.is_empty() {
        return false;
    }
    changes.selection_paths().any(|path| {
        configured_path(path, files)
            || path
                .strip_prefix(workspace)
                .is_ok_and(|relative| configured_path(relative, files))
    }) || changes.linked_inputs.iter().any(|link| {
        // Git sees a directory link as one entry. A configuration file
        // underneath it can be relative to the project or to the workspace.
        files.iter().any(|file| {
            let file = Path::new(file.strip_prefix("./").unwrap_or(file));
            file.starts_with(link) || workspace.join(file).starts_with(link)
        })
    })
}

pub(crate) fn configured_path(path: &Path, config_files: &[String]) -> bool {
    let rendered = path.to_string_lossy();
    let name = path.file_name().and_then(|value| value.to_str());
    config_files.iter().any(|configured| {
        let configured = configured.strip_prefix("./").unwrap_or(configured);
        configured == rendered.as_ref() || name.is_some_and(|name| name == configured)
    })
}

fn workspace_path(root: &Path, directory: &Path) -> PathBuf {
    if directory.as_os_str().is_empty() {
        root.to_path_buf()
    } else {
        root.join(directory)
    }
}

pub fn catalog() -> Vec<Tool> {
    vec![
        Tool {
            id: "cargo-fmt",
            name: "Cargo fmt",
            executable: "cargo",
            install_hint: "Install the Rust toolchain with the rustfmt component.",
            detector: detects_rust,
            check_args: &["fmt", "--all", "--", "--check"],
            format_check_args: None,
            format_args: Some(&["fmt", "--all"]),
            fix_args: Some(&["fmt", "--all"]),
        },
        Tool {
            id: "cargo-clippy",
            name: "Clippy",
            executable: "cargo",
            install_hint: "Install the Rust toolchain with the clippy component.",
            detector: detects_rust,
            check_args: &[
                "clippy",
                "--all-targets",
                "--all-features",
                "--",
                "-D",
                "warnings",
            ],
            format_check_args: None,
            format_args: None,
            fix_args: None,
        },
        Tool {
            id: "swiftlint",
            name: "SwiftLint",
            executable: "swiftlint",
            install_hint: "Install SwiftLint with Homebrew (`brew install swiftlint`) or a SwiftPM plugin.",
            detector: detects_swiftlint,
            check_args: &["lint", "--quiet", "--reporter", "json"],
            format_check_args: None,
            format_args: None,
            fix_args: Some(&["--fix"]),
        },
        Tool {
            id: "swiftformat",
            name: "SwiftFormat",
            executable: "swiftformat",
            install_hint: "Install SwiftFormat with Homebrew (`brew install swiftformat`) or a SwiftPM plugin.",
            detector: detects_swiftformat,
            check_args: &["--lint", "."],
            format_check_args: None,
            format_args: Some(&["."]),
            fix_args: Some(&["."]),
        },
        Tool {
            id: "android-lint",
            name: "Android Lint",
            executable: "gradle",
            install_hint: "Add the Gradle wrapper to the Android project; quality will run `./gradlew lint`.",
            detector: detects_android,
            check_args: &["lint"],
            format_check_args: None,
            format_args: None,
            fix_args: None,
        },
        Tool {
            id: "detekt",
            name: "detekt",
            executable: "detekt",
            install_hint: "Configure the detekt Gradle plugin or install the detekt CLI.",
            detector: detects_detekt,
            check_args: &[],
            format_check_args: None,
            format_args: None,
            fix_args: None,
        },
        Tool {
            id: "ktlint",
            name: "ktlint",
            executable: "ktlint",
            install_hint: "Install ktlint or configure its Gradle plugin.",
            detector: detects_ktlint,
            check_args: &["--relative", "--log-level=none", "--reporter=json"],
            format_check_args: None,
            format_args: Some(&["--format", "--relative", "--log-level=none"]),
            fix_args: Some(&["--format", "--relative", "--log-level=none"]),
        },
        Tool {
            id: "eslint",
            name: "ESLint",
            executable: "eslint",
            install_hint: "Install ESLint in the repository (`npm install --save-dev eslint`).",
            detector: detects_eslint,
            check_args: &[".", "--format", "json"],
            format_check_args: None,
            format_args: None,
            fix_args: Some(&[".", "--fix"]),
        },
        Tool {
            id: "oxlint",
            name: "Oxlint",
            executable: "oxlint",
            install_hint: "Install Oxlint in the repository (`npm install --save-dev oxlint`).",
            detector: detects_oxlint,
            check_args: &["--format=github", "--no-error-on-unmatched-pattern"],
            format_check_args: None,
            format_args: None,
            fix_args: Some(&["--fix", "--no-error-on-unmatched-pattern"]),
        },
        Tool {
            id: "astro-check",
            name: "Astro Check",
            executable: "astro",
            install_hint: "Install Astro and @astrojs/check in the repository.",
            detector: detects_astro,
            check_args: &["check"],
            format_check_args: None,
            format_args: None,
            fix_args: None,
        },
        Tool {
            id: "prettier",
            name: "Prettier",
            executable: "prettier",
            install_hint: "Install Prettier in the repository (`npm install --save-dev prettier`).",
            detector: detects_prettier,
            check_args: &[".", "--check"],
            format_check_args: None,
            format_args: Some(&[".", "--write"]),
            fix_args: Some(&[".", "--write"]),
        },
        Tool {
            id: "biome",
            name: "Biome",
            executable: "biome",
            install_hint: "Install Biome in the repository (`npm install --save-dev --save-exact @biomejs/biome`).",
            detector: detects_biome,
            check_args: &[
                "check",
                "--reporter=github",
                "--files-ignore-unknown=true",
                "--no-errors-on-unmatched",
                ".",
            ],
            format_check_args: Some(&[
                "format",
                "--reporter=github",
                "--files-ignore-unknown=true",
                "--no-errors-on-unmatched",
                ".",
            ]),
            format_args: Some(&[
                "format",
                "--write",
                "--files-ignore-unknown=true",
                "--no-errors-on-unmatched",
                ".",
            ]),
            fix_args: Some(&[
                "check",
                "--write",
                "--files-ignore-unknown=true",
                "--no-errors-on-unmatched",
                ".",
            ]),
        },
        Tool {
            id: "cspell",
            name: "CSpell",
            executable: "cspell",
            install_hint: "Install CSpell in the repository (`npm install --save-dev cspell`).",
            detector: detects_cspell,
            check_args: &["--no-progress", "."],
            format_check_args: None,
            format_args: None,
            fix_args: None,
        },
        Tool {
            id: "codespell",
            name: "Codespell",
            executable: "codespell",
            install_hint: "Install Codespell (`python3 -m pip install codespell`).",
            detector: detects_codespell,
            check_args: &["--quiet-level=2"],
            format_check_args: None,
            format_args: None,
            fix_args: Some(&["--quiet-level=2", "--write-changes"]),
        },
        Tool {
            id: "typos",
            name: "Typos",
            executable: "typos",
            install_hint: "Install Typos with Homebrew (`brew install typos-cli`) or Cargo (`cargo install typos-cli --locked`).",
            detector: detects_typos,
            check_args: &["--format", "json"],
            format_check_args: None,
            format_args: None,
            fix_args: Some(&["--write-changes"]),
        },
        Tool {
            id: "tilde",
            name: "Tilde",
            executable: "tilde",
            install_hint: "Install Tilde 1.1 or later with its installer (https://github.com/santi020k/tilde#install), in the repository (`npm install --save-dev @santi020k/tilde`), or with Cargo (`cargo install --git https://github.com/santi020k/tilde --tag v1.1.0 --locked`).",
            detector: detects_tilde,
            check_args: &["check", "--format", "json"],
            format_check_args: None,
            format_args: None,
            fix_args: None,
        },
        Tool {
            id: "knip",
            name: "Knip",
            executable: "knip",
            install_hint: "Install Knip 5.64 or later in the repository (`npm install --save-dev knip`).",
            detector: detects_knip,
            // Its default report is a table that names packages and symbols in columns, which
            // no line parser can read reliably. The annotation reporter gives the file,
            // position, severity, and issue type of each finding.
            check_args: &["--reporter", "github-actions", "--no-progress"],
            format_check_args: None,
            format_args: None,
            fix_args: None,
        },
        Tool {
            id: "actionlint",
            name: "Actionlint",
            executable: "actionlint",
            install_hint: "Install actionlint from its release archive, Homebrew, or `go install`.",
            detector: detects_actionlint,
            check_args: &[],
            format_check_args: None,
            format_args: None,
            fix_args: None,
        },
        Tool {
            id: "santi-og",
            name: "santi-og",
            executable: "santi-og",
            install_hint: "Install @santi020k/og in the workspace (`pnpm add --save-dev @santi020k/og`).",
            detector: detects_santi_og,
            check_args: &["check", "--json"],
            format_check_args: None,
            format_args: None,
            fix_args: None,
        },
    ]
}

fn detects_swiftlint(project: &Project) -> bool {
    detects_swift(project)
        && (project.has_file(".swiftlint.yml")
            || project.has_file(".swiftlint.yaml")
            || package_manifest_uses(project, "swiftlint")
            || swift_package_uses(project, "swiftlint"))
}

fn detects_swiftformat(project: &Project) -> bool {
    detects_swift(project)
        && (project.has_file(".swiftformat")
            || package_manifest_uses(project, "swiftformat")
            || swift_package_uses(project, "swiftformat"))
}

fn detects_swift(project: &Project) -> bool {
    project.has_extension("swift")
        || project.has_file("Package.swift")
        || project.path_contains(".xcodeproj/")
        || project.has_directory_extension("xcodeproj")
}

fn detects_rust(project: &Project) -> bool {
    project.has_file("Cargo.toml") || project.has_extension("rs")
}

fn detects_astro(project: &Project) -> bool {
    [
        "astro.config.js",
        "astro.config.mjs",
        "astro.config.cjs",
        "astro.config.ts",
        "astro.config.mts",
    ]
    .iter()
    .any(|name| project.has_file(name))
}

fn detects_kotlin(project: &Project) -> bool {
    project.has_extension("kt") || project.has_extension("kts")
}

fn detects_detekt(project: &Project) -> bool {
    detects_kotlin(project) && (project.has_file("detekt.yml") || project.has_file("detekt.yaml"))
}

fn detects_ktlint(project: &Project) -> bool {
    detects_kotlin(project) && project.has_file(".editorconfig")
}

fn detects_android(project: &Project) -> bool {
    project.has_file("AndroidManifest.xml")
}

fn detects_eslint(project: &Project) -> bool {
    !detects_pawl(project) && detects_eslint_configuration(project)
}

fn detects_eslint_configuration(project: &Project) -> bool {
    package_manifest_uses(project, "eslint")
        || [
            "eslint.config.js",
            "eslint.config.mjs",
            "eslint.config.cjs",
            "eslint.config.ts",
            "eslint.config.mts",
            "eslint.config.cts",
            ".eslintrc",
            ".eslintrc.js",
            ".eslintrc.cjs",
            ".eslintrc.json",
            ".eslintrc.yml",
            ".eslintrc.yaml",
        ]
        .iter()
        .any(|name| project.has_file(name))
}

fn detects_prettier(project: &Project) -> bool {
    !detects_pawl(project) && detects_prettier_configuration(project)
}

fn detects_prettier_configuration(project: &Project) -> bool {
    package_manifest_uses(project, "prettier")
        || project
            .paths_named("package.json")
            .any(|path| package_json_has_prettier_key(&project.root.join(path)))
        || [
            ".prettierrc",
            ".prettierrc.json",
            ".prettierrc.json5",
            ".prettierrc.yml",
            ".prettierrc.yaml",
            ".prettierrc.js",
            ".prettierrc.cjs",
        ]
        .iter()
        .any(|name| project.has_file(name))
        || [
            "prettier.config.js",
            "prettier.config.mjs",
            "prettier.config.cjs",
            "prettier.config.ts",
            "prettier.config.mts",
            "prettier.config.cts",
        ]
        .iter()
        .any(|name| project.has_file(name))
}

fn detects_biome(project: &Project) -> bool {
    !detects_pawl(project)
        && (package_manifest_uses(project, "@biomejs/biome")
            || package_scripts_mention(project, "biome")
            || ["biome.json", "biome.jsonc"]
                .iter()
                .any(|name| project.has_file(name)))
}

fn detects_oxlint(project: &Project) -> bool {
    !detects_pawl(project) && detects_oxlint_configuration(project)
}

fn detects_oxlint_configuration(project: &Project) -> bool {
    package_manifest_uses(project, "oxlint")
        || [
            ".oxlintrc.json",
            "oxlint.config.ts",
            "oxlint.config.mts",
            "oxlint.config.js",
            "oxlint.config.mjs",
            "oxlint.config.cjs",
        ]
        .iter()
        .any(|name| project.has_file(name))
}

/// Pawl (`@santi020k/pawl`) runs Biome, Oxlint, ESLint, and Prettier
/// itself and applies its own baseline ratchet. Its repositories leave those
/// engines to Pawl unless `quality.yml` enables an adapter explicitly, so the
/// same files are not checked twice against two different baselines.
pub(crate) fn detects_pawl(project: &Project) -> bool {
    package_manifest_uses(project, PAWL_PACKAGE)
        || package_scripts_mention(project, "pawl")
        || project
            .paths_named("package.json")
            .any(|path| package_json_named(&project.root.join(path), PAWL_PACKAGE))
        || PAWL_CONFIG_FILES.iter().any(|name| project.has_file(name))
}

/// A policy written as code, which Quality never generates or replaces.
pub(crate) fn has_pawl_module_config(project: &Project) -> bool {
    PAWL_CONFIG_FILES
        .iter()
        .filter(|name| !name.ends_with(".json"))
        .any(|name| project.root.join(name).is_file())
}

const PAWL_PACKAGE: &str = "@santi020k/pawl";

const PAWL_CONFIG_FILES: [&str; 5] = [
    "pawl.config.ts",
    "pawl.config.mts",
    "pawl.config.js",
    "pawl.config.mjs",
    "pawl.config.json",
];

fn package_json_named(path: &Path, name: &str) -> bool {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .is_some_and(|manifest| manifest.get("name").and_then(|value| value.as_str()) == Some(name))
}

/// The files that configure CSpell.
pub(crate) const CSPELL_CONFIG_FILES: [&str; 10] = [
    "cspell.json",
    "cspell.yaml",
    "cspell.yml",
    "cspell.config.js",
    "cspell.config.mjs",
    "cspell.config.cjs",
    "cspell.config.json",
    "cspell.config.ts",
    "cspell.config.yaml",
    "cspell.config.yml",
];

fn detects_cspell(project: &Project) -> bool {
    package_manifest_uses(project, "cspell")
        || CSPELL_CONFIG_FILES
            .iter()
            .any(|name| project.has_file(name))
}

fn detects_codespell(project: &Project) -> bool {
    project.has_file(".codespellrc")
        || project_file_contains(project, "setup.cfg", "[codespell]")
        || project_file_contains(project, "pyproject.toml", "[tool.codespell]")
}

fn detects_typos(project: &Project) -> bool {
    ["typos.toml", "_typos.toml", ".typos.toml"]
        .iter()
        .any(|name| project.has_file(name))
        || project_file_contains(project, "Cargo.toml", "[workspace.metadata.typos]")
        || project_file_contains(project, "Cargo.toml", "[package.metadata.typos]")
        || project_file_contains(project, "pyproject.toml", "[tool.typos]")
}

fn detects_tilde(project: &Project) -> bool {
    ["tilde.toml", ".tilde.toml"]
        .iter()
        .any(|name| project.has_file(name))
}

fn project_file_contains(project: &Project, name: &str, section: &str) -> bool {
    project.paths_named(name).any(|path| {
        std::fs::read_to_string(project.root.join(path))
            .is_ok_and(|contents| contents.lines().any(|line| line.trim() == section))
    })
}

fn detects_knip(project: &Project) -> bool {
    package_manifest_uses(project, "knip")
        || ["knip.json", "knip.jsonc"]
            .iter()
            .any(|name| project.has_file(name))
        || [
            "knip.config.js",
            "knip.config.mjs",
            "knip.config.cjs",
            "knip.config.ts",
        ]
        .iter()
        .any(|name| project.has_file(name))
}

fn detects_actionlint(project: &Project) -> bool {
    actionlint_configured(project)
        || project
            .paths_with_extension("yml")
            .chain(project.paths_with_extension("yaml"))
            .any(|path| path.starts_with(Path::new(".github/workflows")))
}

/// An actionlint configuration, or a workflow that runs actionlint.
pub(crate) fn actionlint_configured(project: &Project) -> bool {
    [
        "actionlint.yaml",
        "actionlint.yml",
        ".actionlint.yaml",
        ".actionlint.yml",
    ]
    .iter()
    .any(|name| project.has_file(name))
        || project
            .paths_named("actionlint.yml")
            .chain(project.paths_named("actionlint.yaml"))
            .any(|path| path.starts_with(Path::new(".github/workflows")))
        || project
            .paths_with_extension("yml")
            .chain(project.paths_with_extension("yaml"))
            .filter(|path| path.starts_with(Path::new(".github/workflows")))
            .any(|path| {
                std::fs::read_to_string(project.root.join(path))
                    .is_ok_and(|contents| contents.contains("actionlint"))
            })
}

fn detects_santi_og(project: &Project) -> bool {
    !santi_og_roots(project).is_empty()
}

/// The configuration files that `santi-og check` reads, in its own order.
const SANTI_OG_CONFIGS: [&str; 5] = [
    "og.config.mjs",
    "og.config.js",
    "og.config.ts",
    "scripts/og.config.mjs",
    "scripts/generate-og-images.mjs",
];

/// Workspaces that declare `@santi020k/og` and configure its cards. A workspace
/// that only imports the library, for example its Astro integration with inline
/// options, has nothing for `santi-og check` to read.
fn santi_og_roots(project: &Project) -> Vec<PathBuf> {
    project
        .paths_named("package.json")
        .filter(|path| {
            let manifest = project.root.join(path);
            let Some(directory) = manifest.parent() else {
                return false;
            };
            package_json_uses(&manifest, "@santi020k/og")
                && (SANTI_OG_CONFIGS
                    .iter()
                    .any(|name| directory.join(name).is_file())
                    || std::fs::read_to_string(&manifest)
                        .ok()
                        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
                        .is_some_and(|manifest| manifest.get("santi-og").is_some()))
        })
        .filter_map(Path::parent)
        .map(Path::to_path_buf)
        .collect()
}

fn package_manifest_uses(project: &Project, tool: &str) -> bool {
    project
        .paths_named("package.json")
        .any(|path| package_json_uses(&project.root.join(path), tool))
}

/// Whether a package script runs `tool`, without matching an unrelated
/// dependency that happens to share the command's bare name.
fn package_scripts_mention(project: &Project, tool: &str) -> bool {
    !package_scripts_running(project, tool).is_empty()
}

/// The package scripts that run `tool`, each with its manifest.
pub(crate) fn package_scripts_running(project: &Project, tool: &str) -> Vec<String> {
    let mut found = Vec::new();
    for path in project.paths_named("package.json") {
        let scripts = std::fs::read_to_string(project.root.join(path))
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .and_then(|manifest| manifest.get("scripts")?.as_object().cloned())
            .unwrap_or_default();
        for (name, script) in &scripts {
            if script
                .as_str()
                .is_some_and(|script| command_mentions(script, tool))
            {
                found.push(format!("`{name}` in {}", path.display()));
            }
        }
    }
    found
}

fn swift_package_uses(project: &Project, tool: &str) -> bool {
    let tool = tool.to_ascii_lowercase();
    project.paths_named("Package.swift").any(|path| {
        std::fs::read_to_string(project.root.join(path))
            .map(|manifest| manifest.to_ascii_lowercase().contains(&tool))
            .unwrap_or(false)
    })
}

fn package_json_uses(path: &Path, tool: &str) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let Ok(manifest) = serde_json::from_str::<serde_json::Value>(&text) else {
        return false;
    };
    crate::config::declares_dependency(&manifest, tool)
        || manifest
            .get("scripts")
            .and_then(|value| value.as_object())
            .is_some_and(|scripts| {
                scripts.values().any(|value| {
                    value
                        .as_str()
                        .is_some_and(|script| command_mentions(script, tool))
                })
            })
}

fn package_json_has_prettier_key(path: &Path) -> bool {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .is_some_and(|manifest| manifest.get("prettier").is_some())
}

pub(crate) fn command_mentions(command: &str, tool: &str) -> bool {
    command
        .split(|character: char| {
            character.is_ascii_whitespace()
                || matches!(character, ';' | '&' | '|' | '(' | ')' | '"' | '\'')
        })
        .any(|token| {
            token == tool || token.ends_with(&format!("/{tool}")) || token == format!("{tool}.cmd")
        })
}

fn javascript_workspace_configuration(name: &str) -> bool {
    matches!(
        name,
        "pnpm-lock.yaml"
            | "pnpm-workspace.yaml"
            | "package-lock.json"
            | "yarn.lock"
            | "bun.lock"
            | "bun.lockb"
            | "tsconfig.json"
            | "tsconfig.base.json"
    )
}

fn android_workspaces(project: &Project) -> Vec<PathBuf> {
    let mut roots: std::collections::BTreeSet<_> = project
        .paths_named("gradlew")
        .filter_map(Path::parent)
        .map(Path::to_path_buf)
        .collect();
    if roots.is_empty() {
        roots.insert(PathBuf::new());
    }
    roots.into_iter().collect()
}

fn kotlin_workspaces(project: &Project) -> Vec<PathBuf> {
    let roots = project
        .paths_named("gradlew")
        .filter_map(Path::parent)
        .map(Path::to_path_buf);
    outermost_workspaces(roots)
}

fn swift_workspaces(project: &Project) -> Vec<PathBuf> {
    let mut roots: std::collections::BTreeSet<_> = project
        .paths_named("Package.swift")
        .filter_map(Path::parent)
        .map(Path::to_path_buf)
        .collect();
    roots.extend(
        project
            .paths_named("project.pbxproj")
            .filter_map(Path::parent)
            .filter_map(Path::parent)
            .map(Path::to_path_buf),
    );
    outermost_workspaces(roots)
}

fn cargo_workspaces(project: &Project) -> Vec<PathBuf> {
    outermost_workspaces(
        project
            .paths_named("Cargo.toml")
            .filter_map(Path::parent)
            .map(Path::to_path_buf),
    )
}

fn astro_workspaces(project: &Project) -> Vec<PathBuf> {
    let roots = [
        "astro.config.js",
        "astro.config.mjs",
        "astro.config.cjs",
        "astro.config.ts",
        "astro.config.mts",
    ]
    .into_iter()
    .flat_map(|name| project.paths_named(name))
    .filter_map(Path::parent)
    .map(Path::to_path_buf);
    unique_workspaces(roots)
}

fn santi_og_workspaces(project: &Project) -> Vec<PathBuf> {
    unique_workspaces(santi_og_roots(project))
}

fn unique_workspaces(roots: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut selected: std::collections::BTreeSet<_> = roots.into_iter().collect();
    if selected.is_empty() {
        selected.insert(PathBuf::new());
    }
    selected.into_iter().collect()
}

fn outermost_workspaces(roots: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut candidates: Vec<_> = roots.into_iter().collect();
    candidates.sort_by_key(|path| path.components().count());
    let mut selected: Vec<PathBuf> = Vec::new();
    for candidate in candidates {
        if !selected.iter().any(|root| candidate.starts_with(root)) {
            selected.push(candidate);
        }
    }
    if selected.is_empty() {
        selected.push(PathBuf::new());
    }
    selected
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::changes::ChangeSet;

    fn changed_with_deleted(files: &[&str], deleted: &[&str]) -> ChangeSet {
        ChangeSet {
            base: "HEAD".to_owned(),
            resolved_base: "HEAD".to_owned(),
            files: files.iter().map(PathBuf::from).collect(),
            deleted: deleted.iter().map(PathBuf::from).collect(),
            linked_inputs: Default::default(),
        }
    }

    fn task(text: &str) -> TaskConfig {
        yaml_serde::from_str(text).unwrap()
    }

    #[test]
    fn file_scoped_tasks_keep_the_custom_adapter_behavior() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("widget.acme"), "").unwrap();
        let project = Project::discover(temp.path()).unwrap();
        let config = task(
            "command: ./acme\nargs: [scan]\nextensions: [acme]\nfile_mode: append\nformat_args: [format]\n",
        );
        let run = |operation, changes: Option<&ChangeSet>| {
            task_invocation("acme", &config, &project, operation, changes)
        };

        assert_eq!(run(Operation::Check, None).unwrap().args, ["scan"]);
        let changes =
            changed_with_deleted(&["widget.acme", "gone.acme", "notes.md"], &["gone.acme"]);
        assert_eq!(
            run(Operation::Check, Some(&changes)).unwrap().args,
            ["scan", "widget.acme"]
        );
        assert!(
            run(
                Operation::Check,
                Some(&changed_with_deleted(&["notes.md"], &[]))
            )
            .is_none()
        );
        assert!(
            run(
                Operation::Check,
                Some(&changed_with_deleted(&["gone.acme"], &["gone.acme"]))
            )
            .is_none()
        );
        assert_eq!(
            run(
                Operation::Check,
                Some(&changed_with_deleted(&["quality.yml"], &[]))
            )
            .unwrap()
            .args,
            ["scan"]
        );
        assert_eq!(
            run(Operation::Format, Some(&changes)).unwrap().args,
            ["format", "widget.acme"]
        );
        assert_eq!(run(Operation::Fix, None).unwrap().args, ["format"]);
        assert!(run(Operation::CheckFormat, None).is_none());

        let project_mode = TaskConfig {
            file_mode: Some(FileMode::Project),
            ..config.clone()
        };
        assert_eq!(
            task_invocation(
                "acme",
                &project_mode,
                &project,
                Operation::Check,
                Some(&changes)
            )
            .unwrap()
            .args,
            ["scan"]
        );

        let elsewhere = TaskConfig {
            extensions: vec!["other".to_owned()],
            ..config.clone()
        };
        assert!(!task_detects(&project, &elsewhere));
        assert!(task_invocation("acme", &elsewhere, &project, Operation::Check, None).is_none());
        // Without `file_mode`, extensions select changes but never skip the task.
        let gate = TaskConfig {
            file_mode: None,
            ..elsewhere
        };
        assert!(task_detects(&project, &gate));
        assert_eq!(
            task_invocation("acme", &gate, &project, Operation::Check, None)
                .unwrap()
                .args,
            ["scan"]
        );
    }

    #[test]
    fn disabled_tasks_and_tasks_without_format_arguments_do_not_run() {
        let temp = tempfile::tempdir().unwrap();
        let project = Project::discover(temp.path()).unwrap();
        let gate = task("command: pnpm\nargs: [run, check]\ninputs: [src]\ndepends_on: [build]\n");
        for operation in [Operation::CheckFormat, Operation::Format, Operation::Fix] {
            assert!(task_invocation("gate", &gate, &project, operation, None).is_none());
        }
        let check = task_invocation("gate", &gate, &project, Operation::Check, None).unwrap();
        assert!(check.cache.is_some());
        assert_eq!(check.depends_on, ["build"]);

        let formatter = TaskConfig {
            fix_args: Some(vec!["run".to_owned(), "fix".to_owned()]),
            ..gate.clone()
        };
        let fix = task_invocation("gate", &formatter, &project, Operation::Fix, None).unwrap();
        assert_eq!(fix.args, ["run", "fix"]);
        assert!(fix.cache.is_none() && fix.depends_on.is_empty());

        let disabled = TaskConfig {
            enabled: false,
            ..formatter
        };
        assert!(!task_active(&project, &disabled));
        for operation in [Operation::Check, Operation::Fix] {
            assert!(task_invocation("gate", &disabled, &project, operation, None).is_none());
        }
    }

    #[test]
    fn detects_a_mixed_mobile_repository() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("App.swift"), "").unwrap();
        std::fs::write(temp.path().join(".swiftlint.yml"), "").unwrap();
        std::fs::write(temp.path().join(".swiftformat"), "").unwrap();
        std::fs::write(temp.path().join("MainActivity.kt"), "").unwrap();
        std::fs::write(temp.path().join("build.gradle.kts"), "").unwrap();
        std::fs::write(temp.path().join("AndroidManifest.xml"), "").unwrap();
        std::fs::write(temp.path().join("detekt.yml"), "").unwrap();
        std::fs::write(temp.path().join(".editorconfig"), "").unwrap();
        let project = Project::discover(temp.path()).unwrap();
        let detected: Vec<_> = catalog()
            .into_iter()
            .filter(|tool| tool.detect(&project))
            .map(|tool| tool.id)
            .collect();
        assert_eq!(
            detected,
            vec![
                "swiftlint",
                "swiftformat",
                "android-lint",
                "detekt",
                "ktlint"
            ]
        );
    }

    #[test]
    fn configuration_changes_keep_swiftlint_at_full_project_scope() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("App.swift"), "").unwrap();
        std::fs::write(temp.path().join(".swiftlint.yml"), "").unwrap();
        let project = Project::discover(temp.path()).unwrap();
        let tool = catalog()
            .into_iter()
            .find(|tool| tool.id == "swiftlint")
            .unwrap();
        let changes = ChangeSet {
            base: "HEAD".to_owned(),
            resolved_base: "HEAD".to_owned(),
            files: vec![PathBuf::from(".swiftlint.yml")],
            deleted: Default::default(),
            linked_inputs: Default::default(),
        };

        let invocation = tool
            .invocation(
                &project,
                &ToolConfig::default(),
                Operation::Check,
                Some(&changes),
            )
            .unwrap();
        assert!(
            !invocation
                .args
                .contains(&"--use-script-input-files".to_owned())
        );
        assert!(invocation.env.is_empty());
    }

    #[test]
    fn javascript_tools_require_project_configuration() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(
            temp.path().join("package.json"),
            r#"{"scripts":{"test":"node --test"}}"#,
        )
        .unwrap();
        std::fs::write(temp.path().join("index.ts"), "export {};").unwrap();
        let project = Project::discover(temp.path()).unwrap();
        let detected: Vec<_> = catalog()
            .into_iter()
            .filter(|tool| tool.detect(&project))
            .map(|tool| tool.id)
            .collect();

        assert!(!detected.contains(&"eslint"));
        assert!(!detected.contains(&"prettier"));
    }

    #[test]
    fn javascript_tools_detect_dependencies_and_scripts_independently() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(
            temp.path().join("package.json"),
            r#"{
                "devDependencies":{"eslint":"9.0.0"},
                "scripts":{"format":"prettier --write ."}
            }"#,
        )
        .unwrap();
        let project = Project::discover(temp.path()).unwrap();
        let detected: Vec<_> = catalog()
            .into_iter()
            .filter(|tool| tool.detect(&project))
            .map(|tool| tool.id)
            .collect();

        assert!(detected.contains(&"eslint"));
        assert!(detected.contains(&"prettier"));
    }

    #[test]
    fn detects_configured_repository_analyzers() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(temp.path().join(".github/workflows")).unwrap();
        std::fs::write(temp.path().join("cspell.config.yaml"), "version: '0.2'\n").unwrap();
        std::fs::write(temp.path().join(".codespellrc"), "[codespell]\n").unwrap();
        std::fs::write(temp.path().join("_typos.toml"), "[default]\n").unwrap();
        std::fs::write(temp.path().join("tilde.toml"), "words = []\n").unwrap();
        std::fs::write(temp.path().join("knip.json"), "{}\n").unwrap();
        std::fs::write(
            temp.path().join(".github/workflows/actionlint.yml"),
            "name: actionlint\n",
        )
        .unwrap();
        let project = Project::discover(temp.path()).unwrap();
        let detected: Vec<_> = catalog()
            .into_iter()
            .filter(|tool| tool.detect(&project))
            .map(|tool| tool.id)
            .collect();

        assert!(detected.contains(&"cspell"));
        assert!(detected.contains(&"codespell"));
        assert!(detected.contains(&"typos"));
        assert!(detected.contains(&"tilde"));
        assert!(detected.contains(&"knip"));
        assert!(detected.contains(&"actionlint"));
    }

    #[test]
    fn any_workflow_enables_actionlint_as_an_optional_check() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(temp.path().join(".github/workflows")).unwrap();
        std::fs::write(
            temp.path().join(".github/workflows/ci.yml"),
            "on: push
jobs: {}
",
        )
        .unwrap();
        let project = Project::discover(temp.path()).unwrap();
        let actionlint = catalog()
            .into_iter()
            .find(|tool| tool.id == "actionlint")
            .unwrap();
        assert!(actionlint.detect(&project));
        assert!(!actionlint.default_required(&project));

        std::fs::write(temp.path().join(".github/actionlint.yaml"), "{}\n").unwrap();
        let project = Project::discover(temp.path()).unwrap();
        assert!(actionlint.default_required(&project));
    }

    #[test]
    fn detects_santi_og_and_runs_each_declaring_workspace() {
        let temp = tempfile::tempdir().unwrap();
        for workspace in ["apps/docs", "apps/store", "apps/blog"] {
            std::fs::create_dir_all(temp.path().join(workspace)).unwrap();
            std::fs::write(
                temp.path().join(workspace).join("package.json"),
                r#"{"devDependencies":{"@santi020k/og":"1.0.0"}}"#,
            )
            .unwrap();
        }
        std::fs::write(
            temp.path().join("apps/docs/og.config.mjs"),
            "export default {}\n",
        )
        .unwrap();
        std::fs::create_dir_all(temp.path().join("apps/store/scripts")).unwrap();
        std::fs::write(
            temp.path()
                .join("apps/store/scripts/generate-og-images.mjs"),
            "export default {}\n",
        )
        .unwrap();
        // `apps/blog` only imports the library, so it has nothing to check.
        std::fs::write(temp.path().join("package.json"), r#"{"private":true}"#).unwrap();
        let project = Project::discover(temp.path()).unwrap();
        let tool = catalog()
            .into_iter()
            .find(|tool| tool.id == "santi-og")
            .unwrap();

        assert!(tool.detect(&project));
        let invocations =
            tool.invocations(&project, &ToolConfig::default(), Operation::Check, None);
        assert_eq!(invocations.len(), 2);
        assert_eq!(
            invocations[0].working_directory,
            temp.path().join("apps/docs")
        );
        assert_eq!(
            invocations[1].working_directory,
            temp.path().join("apps/store")
        );
        assert_eq!(invocations[0].args, vec!["check", "--json"]);
        assert!(matches!(
            invocations[0].parser,
            DiagnosticParser::SantiOgJson
        ));

        // A dependency alone does not enable the adapter; a `santi-og` key does.
        let library = tempfile::tempdir().unwrap();
        let manifest = library.path().join("package.json");
        std::fs::write(&manifest, r#"{"dependencies":{"@santi020k/og":"1.0.0"}}"#).unwrap();
        assert!(!tool.detect(&Project::discover(library.path()).unwrap()));
        std::fs::write(
            &manifest,
            r#"{"dependencies":{"@santi020k/og":"1.0.0"},"santi-og":"cards.mjs"}"#,
        )
        .unwrap();
        assert!(tool.detect(&Project::discover(library.path()).unwrap()));
    }

    #[test]
    fn changed_santi_og_inputs_recheck_the_complete_workspace() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(
            temp.path().join("package.json"),
            r#"{"devDependencies":{"@santi020k/og":"1.0.0"}}"#,
        )
        .unwrap();
        std::fs::write(temp.path().join("og.config.mjs"), "export default {}\n").unwrap();
        std::fs::write(temp.path().join("article.md"), "# Article\n").unwrap();
        let project = Project::discover(temp.path()).unwrap();
        let changes = ChangeSet {
            base: "HEAD".to_owned(),
            resolved_base: "HEAD".to_owned(),
            files: vec![PathBuf::from("article.md")],
            deleted: Default::default(),
            linked_inputs: Default::default(),
        };
        let tool = catalog()
            .into_iter()
            .find(|tool| tool.id == "santi-og")
            .unwrap();

        let invocation = tool
            .invocation(
                &project,
                &ToolConfig::default(),
                Operation::Check,
                Some(&changes),
            )
            .unwrap();

        assert_eq!(invocation.args, vec!["check", "--json"]);
    }

    #[test]
    fn changed_cspell_runs_only_on_active_relevant_files() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("cspell.json"), "{}\n").unwrap();
        std::fs::write(temp.path().join("README.md"), "words\n").unwrap();
        let project = Project::discover(temp.path()).unwrap();
        let changes = ChangeSet {
            base: "HEAD".to_owned(),
            resolved_base: "HEAD".to_owned(),
            files: vec![PathBuf::from("README.md")],
            deleted: Default::default(),
            linked_inputs: Default::default(),
        };
        let tool = catalog()
            .into_iter()
            .find(|tool| tool.id == "cspell")
            .unwrap();

        let invocation = tool
            .invocation(
                &project,
                &ToolConfig::default(),
                Operation::Check,
                Some(&changes),
            )
            .unwrap();

        assert_eq!(invocation.args, vec!["--no-progress", "README.md"]);
    }

    #[test]
    fn tilde_checks_changed_paths_and_rechecks_the_project_after_a_configuration_change() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("tilde.toml"), "words = []\n").unwrap();
        std::fs::write(temp.path().join("README.md"), "words\n").unwrap();
        let project = Project::discover(temp.path()).unwrap();
        let tools = catalog();
        let tilde = tools.iter().find(|tool| tool.id == "tilde").unwrap();
        let args = |file: &str, operation| {
            let changes = ChangeSet {
                base: "HEAD".to_owned(),
                resolved_base: "HEAD".to_owned(),
                files: vec![PathBuf::from(file)],
                deleted: Default::default(),
                linked_inputs: Default::default(),
            };
            tilde
                .invocation(&project, &ToolConfig::default(), operation, Some(&changes))
                .map(|invocation| invocation.args)
        };
        assert_eq!(
            args("README.md", Operation::Check).unwrap(),
            ["check", "--format", "json", "README.md"]
        );
        assert_eq!(
            args("tilde.toml", Operation::Check).unwrap(),
            ["check", "--format", "json"]
        );
        assert!(args("README.md", Operation::Fix).is_none());
    }

    #[test]
    fn changed_spelling_adapters_receive_only_active_paths_and_support_fixes() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join(".codespellrc"), "[codespell]\n").unwrap();
        std::fs::write(temp.path().join("_typos.toml"), "[default]\n").unwrap();
        std::fs::write(temp.path().join("README.md"), "words\n").unwrap();
        let project = Project::discover(temp.path()).unwrap();
        let changes = ChangeSet {
            base: "HEAD".to_owned(),
            resolved_base: "HEAD".to_owned(),
            files: vec![PathBuf::from("README.md")],
            deleted: Default::default(),
            linked_inputs: Default::default(),
        };

        let tools = catalog();
        let codespell = tools.iter().find(|tool| tool.id == "codespell").unwrap();
        let typos = tools.iter().find(|tool| tool.id == "typos").unwrap();
        assert_eq!(
            codespell
                .invocation(
                    &project,
                    &ToolConfig::default(),
                    Operation::Check,
                    Some(&changes),
                )
                .unwrap()
                .args,
            vec!["--quiet-level=2", "README.md"]
        );
        assert_eq!(
            typos
                .invocation(
                    &project,
                    &ToolConfig::default(),
                    Operation::Check,
                    Some(&changes),
                )
                .unwrap()
                .args,
            vec!["--format", "json", "README.md"]
        );
        assert_eq!(
            codespell
                .invocation(
                    &project,
                    &ToolConfig::default(),
                    Operation::Fix,
                    Some(&changes),
                )
                .unwrap()
                .args,
            vec!["--quiet-level=2", "--write-changes", "README.md"]
        );
        assert_eq!(
            typos
                .invocation(
                    &project,
                    &ToolConfig::default(),
                    Operation::Fix,
                    Some(&changes),
                )
                .unwrap()
                .args,
            vec!["--write-changes", "README.md"]
        );
    }

    fn changed(files: &[&str]) -> ChangeSet {
        ChangeSet {
            base: "HEAD".to_owned(),
            resolved_base: "HEAD".to_owned(),
            files: files.iter().map(PathBuf::from).collect(),
            deleted: Default::default(),
            linked_inputs: Default::default(),
        }
    }

    fn find(id: &str) -> Tool {
        catalog().into_iter().find(|tool| tool.id == id).unwrap()
    }

    #[test]
    fn prettier_uses_workspace_ignores_and_inherited_editor_settings() {
        let prettier = find("prettier");
        let selects = |file: &str, workspace: &str| {
            prettier.configuration_path(Path::new(file), Path::new(workspace))
        };
        assert!(selects(".prettierignore", ""));
        assert!(selects("app/.prettierignore", "app"));
        assert!(!selects("app/.prettierignore", ""));
        assert!(selects(".editorconfig", "app"));
        assert!(selects("app/src/.editorconfig", "app"));
        assert!(!selects("other/.editorconfig", "app"));
    }

    #[test]
    fn split_typescript_configs_select_project_analyzers_without_expanding_prettier() {
        let workspace = Path::new("");
        let config = Path::new("app/tsconfig.app.json");
        for id in ["astro-check", "eslint", "oxlint", "knip"] {
            let tool = find(id);
            assert!(tool.configuration_path(config, workspace), "{id}");
            assert!(
                !tool.configuration_path(Path::new("tsconfig-example.json"), workspace),
                "{id}"
            );
        }
        assert!(!find("prettier").configuration_path(config, workspace));
    }

    #[test]
    fn rust_and_biome_configuration_changes_select_only_their_readers() {
        let workspace = Path::new("");
        let selects =
            |id: &str, file: &str| find(id).configuration_path(Path::new(file), workspace);
        for file in ["rustfmt.toml", "crates/a/.rustfmt.toml"] {
            assert!(selects("cargo-fmt", file), "{file}");
            assert!(!selects("cargo-clippy", file), "{file}");
        }
        for file in ["clippy.toml", "crates/a/.clippy.toml"] {
            assert!(selects("cargo-clippy", file), "{file}");
            assert!(!selects("cargo-fmt", file), "{file}");
        }
        for file in [".editorconfig", "packages/a/.gitignore"] {
            assert!(selects("biome", file), "{file}");
            assert!(!selects("eslint", file), "{file}");
        }
    }

    #[test]
    fn detects_biome_and_oxlint_from_dependencies_scripts_and_configs() {
        let detected = |files: &[(&str, &str)]| {
            let temp = tempfile::tempdir().unwrap();
            for (name, contents) in files {
                std::fs::write(temp.path().join(name), contents).unwrap();
            }
            let project = Project::discover(temp.path()).unwrap();
            catalog()
                .into_iter()
                .filter(|tool| tool.detect(&project))
                .map(|tool| tool.id)
                .collect::<Vec<_>>()
        };

        let dependencies = detected(&[(
            "package.json",
            r#"{"devDependencies":{"@biomejs/biome":"2.6.8","oxlint":"1.94.0"}}"#,
        )]);
        assert!(dependencies.contains(&"biome"));
        assert!(dependencies.contains(&"oxlint"));

        let scripts = detected(&[(
            "package.json",
            r#"{"scripts":{"lint":"oxlint && biome check ."}}"#,
        )]);
        assert!(scripts.contains(&"biome"));
        assert!(scripts.contains(&"oxlint"));

        let configs = detected(&[("biome.jsonc", "{}"), (".oxlintrc.json", "{}")]);
        assert!(configs.contains(&"biome"));
        assert!(configs.contains(&"oxlint"));

        let unrelated = detected(&[("package.json", r#"{"scripts":{"test":"node --test"}}"#)]);
        assert!(!unrelated.contains(&"biome"));
        assert!(!unrelated.contains(&"oxlint"));
    }

    #[test]
    fn biome_and_oxlint_scope_changed_files_to_supported_sources() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("biome.json"), "{}").unwrap();
        std::fs::write(temp.path().join(".oxlintrc.json"), "{}").unwrap();
        let project = Project::discover(temp.path()).unwrap();
        let changes = changed(&["src/app.ts", "styles.css", "README.md"]);

        let biome = find("biome")
            .invocation(
                &project,
                &ToolConfig::default(),
                Operation::Check,
                Some(&changes),
            )
            .unwrap();
        assert_eq!(
            biome.args,
            vec![
                "check",
                "--reporter=github",
                "--files-ignore-unknown=true",
                "--no-errors-on-unmatched",
                "src/app.ts",
                "styles.css"
            ]
        );
        assert!(matches!(biome.parser, DiagnosticParser::GithubAnnotations));

        let oxlint = find("oxlint")
            .invocation(
                &project,
                &ToolConfig::default(),
                Operation::Check,
                Some(&changes),
            )
            .unwrap();
        assert_eq!(
            oxlint.args,
            vec![
                "--format=github",
                "--no-error-on-unmatched-pattern",
                "src/app.ts"
            ]
        );
        assert!(matches!(oxlint.parser, DiagnosticParser::GithubAnnotations));

        let unrelated = changed(&["README.md"]);
        for id in ["biome", "oxlint"] {
            assert!(
                find(id)
                    .invocation(
                        &project,
                        &ToolConfig::default(),
                        Operation::Check,
                        Some(&unrelated)
                    )
                    .is_none(),
                "{id} should skip unrelated changes"
            );
        }
    }

    #[test]
    fn biome_and_oxlint_configuration_changes_recheck_the_project() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("biome.json"), "{}").unwrap();
        std::fs::write(temp.path().join(".oxlintrc.json"), "{}").unwrap();
        let project = Project::discover(temp.path()).unwrap();

        let biome = find("biome")
            .invocation(
                &project,
                &ToolConfig::default(),
                Operation::Check,
                Some(&changed(&["biome.json", "src/app.ts"])),
            )
            .unwrap();
        assert_eq!(biome.args.last().map(String::as_str), Some("."));

        let oxlint = find("oxlint")
            .invocation(
                &project,
                &ToolConfig::default(),
                Operation::Check,
                Some(&changed(&["oxlint.config.ts"])),
            )
            .unwrap();
        assert_eq!(
            oxlint.args,
            vec!["--format=github", "--no-error-on-unmatched-pattern"]
        );
    }

    #[test]
    fn knip_always_uses_its_annotation_reporter_and_keeps_custom_arguments() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("knip.json"), "{}").unwrap();
        let project = Project::discover(temp.path()).unwrap();
        let knip = find("knip");

        // The installed Knip version is not read: even an old one gets the reporter.
        let manifest = temp.path().join("node_modules/knip/package.json");
        std::fs::create_dir_all(manifest.parent().unwrap()).unwrap();
        std::fs::write(&manifest, r#"{"version":"5.0.0"}"#).unwrap();
        let check = knip
            .invocation(&project, &ToolConfig::default(), Operation::Check, None)
            .unwrap();
        assert_eq!(
            check.args,
            ["--reporter", "github-actions", "--no-progress"]
        );
        assert_eq!(check.parser, DiagnosticParser::GithubAnnotations);

        // Arguments from quality.yml replace the defaults unchanged.
        for args in [vec![], vec!["--reporter".to_owned(), "compact".to_owned()]] {
            let customized = ToolConfig {
                check_args: Some(args.clone()),
                ..ToolConfig::default()
            };
            assert_eq!(
                knip.invocation(&project, &customized, Operation::Check, None)
                    .unwrap()
                    .args,
                args
            );
        }
    }

    #[test]
    fn biome_format_check_verifies_formatting_without_linting() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("biome.json"), "{}").unwrap();
        let project = Project::discover(temp.path()).unwrap();
        let biome = find("biome");
        let customized = ToolConfig {
            check_args: Some(vec!["lint".to_owned(), ".".to_owned()]),
            ..ToolConfig::default()
        };

        let format_check = biome
            .invocation(&project, &customized, Operation::CheckFormat, None)
            .unwrap();
        assert_eq!(format_check.args[0], "format");
        assert!(!format_check.args.contains(&"--write".to_owned()));
        let custom_format = ToolConfig {
            format_args: Some(
                ["format", "--write", "--config-path", "tools", "."]
                    .map(str::to_owned)
                    .to_vec(),
            ),
            ..ToolConfig::default()
        };
        assert_eq!(
            biome
                .invocation(&project, &custom_format, Operation::CheckFormat, None)
                .unwrap()
                .args,
            vec!["format", "--reporter=github", "--config-path", "tools", "."]
        );
        let alias = ToolConfig {
            format_args: Some(
                ["--config-path", "tools", "format", "--fix=true", "."]
                    .map(str::to_owned)
                    .to_vec(),
            ),
            ..ToolConfig::default()
        };
        assert_eq!(
            biome
                .invocation(&project, &alias, Operation::CheckFormat, None)
                .unwrap()
                .args,
            vec!["--config-path", "tools", "format", "--reporter=github", "."]
        );
        let format = biome
            .invocation(&project, &ToolConfig::default(), Operation::Format, None)
            .unwrap();
        assert_eq!(&format.args[..2], ["format", "--write"]);
        let fix = biome
            .invocation(&project, &ToolConfig::default(), Operation::Fix, None)
            .unwrap();
        assert_eq!(&fix.args[..2], ["check", "--write"]);
        assert!(
            find("oxlint")
                .invocation(
                    &project,
                    &ToolConfig::default(),
                    Operation::CheckFormat,
                    None
                )
                .is_none()
        );
    }

    #[test]
    fn javascript_adapters_prefer_repository_local_binaries() {
        let temp = tempfile::tempdir().unwrap();
        let bin = temp.path().join("node_modules/.bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("biome"), "").unwrap();
        std::fs::write(temp.path().join("biome.json"), "{}").unwrap();
        // `@santi020k/tilde` installs the native binary behind this script.
        std::fs::write(bin.join("tilde"), "").unwrap();
        std::fs::write(temp.path().join("tilde.toml"), "words = []\n").unwrap();
        let project = Project::discover(temp.path()).unwrap();

        let biome = find("biome")
            .invocation(&project, &ToolConfig::default(), Operation::Check, None)
            .unwrap();
        assert_eq!(biome.command, bin.join("biome"));
        let tilde = find("tilde")
            .invocation(&project, &ToolConfig::default(), Operation::Check, None)
            .unwrap();
        assert_eq!(tilde.command, bin.join("tilde"));
        let oxlint = find("oxlint")
            .invocation(
                &project,
                &ToolConfig {
                    enabled: Some(true),
                    ..ToolConfig::default()
                },
                Operation::Check,
                None,
            )
            .unwrap();
        assert_eq!(oxlint.command, PathBuf::from("oxlint"));
    }

    #[test]
    fn pawl_repositories_leave_javascript_engines_to_pawl() {
        let detected = |files: &[(&str, &str)]| {
            let temp = tempfile::tempdir().unwrap();
            for (name, contents) in files {
                let path = temp.path().join(name);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, contents).unwrap();
            }
            let project = Project::discover(temp.path()).unwrap();
            (
                detects_pawl(&project),
                catalog()
                    .into_iter()
                    .filter(|tool| tool.detect(&project))
                    .map(|tool| tool.id)
                    .collect::<Vec<_>>(),
            )
        };
        let engines =
            r#""@biomejs/biome":"2.6.8","oxlint":"1.94.0","eslint":"10.0.0","prettier":"3.0.0""#;

        for signal in [
            vec![(
                "package.json",
                format!(r#"{{"devDependencies":{{"@santi020k/pawl":"0.1.0",{engines}}}}}"#),
            )],
            vec![(
                "package.json",
                format!(
                    r#"{{"scripts":{{"check":"pawl check"}},"devDependencies":{{{engines}}}}}"#
                ),
            )],
            vec![
                (
                    "package.json",
                    format!(r#"{{"devDependencies":{{{engines}}}}}"#),
                ),
                ("pawl.config.ts", "export default {}".to_owned()),
            ],
            vec![
                (
                    "package.json",
                    r#"{"devDependencies":{"@santi020k/pawl":"0.1.0"}}"#.to_owned(),
                ),
                ("eslint.config.js", "export default []".to_owned()),
                (".prettierrc", "{}".to_owned()),
                ("biome.json", "{}".to_owned()),
                (".oxlintrc.json", "{}".to_owned()),
            ],
            vec![
                (
                    "package.json",
                    format!(r#"{{"devDependencies":{{{engines}}}}}"#),
                ),
                (
                    "packages/pawl/package.json",
                    r#"{"name":"@santi020k/pawl"}"#.to_owned(),
                ),
            ],
        ] {
            let files: Vec<_> = signal
                .iter()
                .map(|(name, text)| (*name, text.as_str()))
                .collect();
            let (pawl, tools) = detected(&files);
            assert!(pawl, "{files:?} should be recognized as a Pawl repository");
            for id in ["biome", "oxlint", "eslint", "prettier"] {
                assert!(
                    !tools.contains(&id),
                    "{id} should defer to Pawl for {files:?}"
                );
            }
        }

        let (pawl, tools) = detected(&[(
            "package.json",
            &format!(r#"{{"devDependencies":{{{engines}}}}}"#),
        )]);
        assert!(!pawl);
        for id in ["biome", "oxlint", "eslint", "prettier"] {
            assert!(tools.contains(&id));
        }

        // Unrelated packages that share a bare command name are not signals.
        let (pawl, tools) = detected(&[(
            "package.json",
            r#"{"dependencies":{"pawl":"1.0.0","biome":"1.0.0"}}"#,
        )]);
        assert!(!pawl);
        assert!(!tools.contains(&"biome"));
    }

    #[test]
    fn explicitly_enabled_adapters_still_run_next_to_pawl() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(
            temp.path().join("package.json"),
            r#"{"devDependencies":{"@santi020k/pawl":"0.1.0","@biomejs/biome":"2.6.8"}}"#,
        )
        .unwrap();
        let project = Project::discover(temp.path()).unwrap();
        let biome = find("biome");

        assert!(
            biome
                .invocations(&project, &ToolConfig::default(), Operation::Check, None)
                .is_empty()
        );
        let enabled = ToolConfig {
            enabled: Some(true),
            ..ToolConfig::default()
        };
        assert_eq!(
            biome
                .invocations(&project, &enabled, Operation::Check, None)
                .len(),
            1
        );
    }

    #[test]
    fn check_disabled_tools_keep_format_operations() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(
            temp.path().join("package.json"),
            r#"{"devDependencies":{"prettier":"3.0.0"}}"#,
        )
        .unwrap();
        let project = Project::discover(temp.path()).unwrap();
        let tool = catalog()
            .into_iter()
            .find(|tool| tool.id == "prettier")
            .unwrap();
        let config = ToolConfig {
            enabled: Some(true),
            check: Some(false),
            ..ToolConfig::default()
        };

        assert!(
            tool.invocations(&project, &config, Operation::Check, None)
                .is_empty()
        );
        assert_eq!(
            tool.invocations(&project, &config, Operation::CheckFormat, None)
                .len(),
            1
        );
    }

    #[test]
    fn incidental_swift_files_do_not_enable_unconfigured_tools() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("Bridge.swift"), "").unwrap();
        let project = Project::discover(temp.path()).unwrap();
        let detected: Vec<_> = catalog()
            .into_iter()
            .filter(|tool| tool.detect(&project))
            .map(|tool| tool.id)
            .collect();

        assert!(!detected.contains(&"swiftlint"));
        assert!(!detected.contains(&"swiftformat"));
    }

    #[test]
    fn swift_package_plugins_enable_declared_quality_tools() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(
            temp.path().join("Package.swift"),
            r#".package(url: "https://github.com/realm/SwiftLint", from: "0.60.0")
.package(url: "https://github.com/nicklockwood/SwiftFormat", from: "0.55.0")"#,
        )
        .unwrap();
        let project = Project::discover(temp.path()).unwrap();
        let detected: Vec<_> = catalog()
            .into_iter()
            .filter(|tool| tool.detect(&project))
            .map(|tool| tool.id)
            .collect();

        assert!(detected.contains(&"swiftlint"));
        assert!(detected.contains(&"swiftformat"));
    }

    #[test]
    fn nested_swift_packages_use_the_outermost_workspace() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(temp.path().join("packages/nested")).unwrap();
        std::fs::write(temp.path().join("Package.swift"), "").unwrap();
        std::fs::write(temp.path().join("packages/nested/Package.swift"), "").unwrap();
        std::fs::write(temp.path().join(".swiftlint.yml"), "").unwrap();
        let project = Project::discover(temp.path()).unwrap();
        let tool = catalog()
            .into_iter()
            .find(|tool| tool.id == "swiftlint")
            .unwrap();

        let invocations =
            tool.invocations(&project, &ToolConfig::default(), Operation::Check, None);

        assert_eq!(invocations.len(), 1);
        assert_eq!(invocations[0].working_directory, temp.path());
    }

    #[test]
    fn android_lint_stays_project_wide_for_changed_kotlin() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("AndroidManifest.xml"), "").unwrap();
        std::fs::write(temp.path().join("MainActivity.kt"), "").unwrap();
        let project = Project::discover(temp.path()).unwrap();
        let tool = catalog()
            .into_iter()
            .find(|tool| tool.id == "android-lint")
            .unwrap();
        let changes = ChangeSet {
            base: "HEAD".to_owned(),
            resolved_base: "HEAD".to_owned(),
            files: vec![PathBuf::from("MainActivity.kt")],
            deleted: Default::default(),
            linked_inputs: Default::default(),
        };

        let invocation = tool
            .invocation(
                &project,
                &ToolConfig::default(),
                Operation::Check,
                Some(&changes),
            )
            .unwrap();
        assert_eq!(invocation.args, vec!["lint"]);
    }
}
