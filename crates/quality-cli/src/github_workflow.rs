//! The workflow that `quality ci github` writes.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::cli::GithubWorkflowOptions;
use crate::commands::display_path;
use crate::project::Project;

/// Writes the workflow and returns its path.
pub fn generate(root: &Path, options: GithubWorkflowOptions) -> Result<PathBuf> {
    let path = root.join(".github/workflows/quality.yml");
    if path.exists() && !options.force {
        anyhow::bail!(
            "{} already exists; pass --force to replace it",
            display_path(&path)
        );
    }
    let workflow = if let Some(reference) = options.shared_ref.as_deref() {
        // An explicit reference always chooses the shared workflow.
        render_shared(root, reference, &options)?
    } else {
        let project = Project::discover(root)?;
        if options.install.is_none()
            && root.join("pnpm-lock.yaml").is_file()
            && shared_workflow_fits(&project)
        {
            render_shared(root, concat!("v", env!("CARGO_PKG_VERSION")), &options)?
        } else {
            render_native(&project, &options)?
        }
    };
    crate::atomic::write(&path, workflow.as_bytes())
        .with_context(|| format!("could not write {}", path.display()))?;
    Ok(path)
}

/// The workflow that sets up the project's own toolchain on its own runner.
fn render_native(project: &Project, options: &GithubWorkflowOptions) -> Result<String> {
    let install = if let Some(command) = &options.install {
        validate_single_line("--install", command)?;
        format!("run: |\n          {command}")
    } else {
        let version = env!("CARGO_PKG_VERSION");
        format!(
            "uses: santi020k/quality/actions/setup-quality@v{version}\n        with:\n          version: \"{version}\""
        )
    };
    let setup = project_setup(project, options.install.as_deref().unwrap_or_default());
    Ok(include_str!("../templates/github-actions.yml")
        .replace("__QUALITY_RUNNER__", native_runner(project))
        .replace("__QUALITY_PROJECT_SETUP__", &setup)
        .replace("__QUALITY_INSTALL_COMMAND__", &install))
}

/// Swift packages, Xcode projects and the Swift analyzers, which the workflow installs with
/// Homebrew, need macOS; everything else runs on Ubuntu.
fn native_runner(project: &Project) -> &'static str {
    if project.has_file("Package.swift")
        || project.path_contains(".xcodeproj/")
        || detected_tool(project, "swiftlint")
        || detected_tool(project, "swiftformat")
    {
        "macos-latest"
    } else {
        "ubuntu-latest"
    }
}

/// Whether the reusable pnpm workflow, which runs on Ubuntu and sets up only pnpm, Node.js
/// from `.node-version` and the frozen install, covers what the native workflow would set
/// up. A project that needs macOS, Rust, Java, Tilde, actionlint or the Swift analyzers, or
/// that names its Node.js release only in `.nvmrc`, keeps the native workflow.
fn shared_workflow_fits(project: &Project) -> bool {
    let root = &project.root;
    let nvmrc_only = root.join(".nvmrc").is_file() && !root.join(".node-version").is_file();
    native_runner(project) == "ubuntu-latest"
        && !project.has_file("Cargo.toml")
        && !project.has_file("AndroidManifest.xml")
        && !detected_tool(project, "tilde")
        && !crate::tools::actionlint_configured(project)
        && !nvmrc_only
}

/// The pnpm release that generated workflows install when `package.json` names none.
const FALLBACK_PNPM_VERSION: &str = "12.31.0";

/// The command Quality 6 runs on every event that has no narrower command.
pub(crate) const DEFAULT_SHARED_COMMAND: &str = "quality check --full --require-checks";
/// The command Quality 6 runs on pull requests: only what changed since the base branch.
pub(crate) const DEFAULT_PULL_REQUEST_COMMAND: &str =
    "quality check --changed \"$QUALITY_BASE_REF\" --require-checks";

fn render_shared(root: &Path, reference: &str, options: &GithubWorkflowOptions) -> Result<String> {
    let command = options.command.as_deref().unwrap_or(DEFAULT_SHARED_COMMAND);
    // Never silently replace an explicit project gate on pull requests.
    let pull_request_command = options.pull_request_command.as_deref().or_else(|| {
        options
            .command
            .is_none()
            .then_some(DEFAULT_PULL_REQUEST_COMMAND)
    });
    validate_single_line("--shared-ref", reference)?;
    validate_single_line("--command", command)?;
    if reference.contains('@') || reference.chars().any(char::is_whitespace) {
        anyhow::bail!("--shared-ref must be a tag or commit without whitespace or @");
    }
    if !root.join("pnpm-lock.yaml").is_file() {
        anyhow::bail!("--shared-ref requires a pnpm-lock.yaml repository");
    }
    let node_input = if root.join(".node-version").is_file() {
        "      node-version-file: .node-version"
    } else {
        "      node-version: \"26\""
    };
    let pnpm_input = if declares_pnpm(root)? {
        String::new()
    } else {
        format!("      pnpm-version: \"{FALLBACK_PNPM_VERSION}\"")
    };
    // The reusable workflow installs Quality only when it is given a version. The
    // project's pin wins, so CI runs the release that hooks and contributors run.
    let version = std::fs::read_to_string(root.join(".quality-version"))
        .ok()
        .map(|text| text.trim_start_matches('\u{feff}').trim().to_owned())
        .filter(|version| !version.is_empty())
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned());
    validate_single_line(".quality-version", &version)?;
    // A commit pin names its release beside it, which `quality stack check` reads.
    let comment = if reference.len() == 40 && reference.chars().all(|c| c.is_ascii_hexdigit()) {
        format!(" # v{version}")
    } else {
        String::new()
    };
    let mut workflow = include_str!("../templates/github-actions-shared.yml")
        .replace("__QUALITY_SHARED_COMMENT__", &comment)
        .replace(
            "__QUALITY_VERSION__",
            &serde_json::to_string(&format!("v{version}"))?,
        )
        .replace("__QUALITY_SHARED_REF__", reference)
        .replace("__QUALITY_NODE_INPUT__", node_input)
        .replace("__QUALITY_PNPM_INPUT__", &pnpm_input)
        .replace(
            "__QUALITY_SHARED_COMMAND__",
            &serde_json::to_string(command)?,
        );
    if let Some(pr_command) = pull_request_command {
        validate_single_line("--pull-request-command", pr_command)?;
        workflow.push_str(&format!(
            "      pull-request-command: {}\n",
            serde_json::to_string(pr_command)?
        ));
    }
    workflow.push_str(
            "      cache-save: default-branch\n      quality-cache: true\n      quality-cache-save: default-branch\n",
        );
    let config = ["turbo.json", "turbo.jsonc"]
        .into_iter()
        .find(|name| root.join(name).is_file());
    if options.turbo_cache || config.is_some() {
        let config = config
            .context("--turbo-cache requires turbo.json or turbo.jsonc in the repository root")?;
        workflow.push_str(&format!("      task-cache-path: .turbo/cache\n      task-cache-config-path: {config}\n      task-cache-save: default-branch\n"));
    }
    Ok(workflow)
}

fn declares_pnpm(root: &Path) -> Result<bool> {
    let manifest_path = root.join("package.json");
    if !manifest_path.is_file() {
        return Ok(false);
    }
    let manifest = std::fs::read_to_string(&manifest_path)
        .with_context(|| format!("could not read {}", manifest_path.display()))?;
    let manifest: serde_json::Value = serde_json::from_str(&manifest)
        .with_context(|| format!("could not parse {}", manifest_path.display()))?;
    Ok(manifest
        .get("packageManager")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|value| value.starts_with("pnpm@")))
}

pub fn validate_single_line(name: &str, value: &str) -> Result<()> {
    if value.trim().is_empty() || value.contains('\n') || value.contains('\r') {
        anyhow::bail!("{name} must be one non-empty command line");
    }
    Ok(())
}

pub fn project_setup(project: &Project, install_command: &str) -> String {
    setup(project, install_command, true)
}

/// The toolchain that a release job needs to version, build and publish, without the
/// analyzers that only `quality check` runs.
pub fn release_setup(project: &Project, install_command: &str) -> String {
    setup(project, install_command, false)
}

/// The Node.js version input: the project's version file, or the current LTS.
fn node_version(project: &Project) -> String {
    [".node-version", ".nvmrc"]
        .into_iter()
        .find(|name| project.root.join(name).is_file())
        .map_or_else(
            || "node-version: lts/*".to_owned(),
            |name| format!("node-version-file: {name}"),
        )
}

fn setup(project: &Project, install_command: &str, checks: bool) -> String {
    let package_manager = lockfile_package_manager(project);
    let install_tilde =
        (checks && detected_tool(project, "tilde")).then(|| tilde_setup(project, package_manager));
    let node = node_version(project);
    let setup_node = |cache: &str| {
        format!(
            "      - name: Set up Node.js\n        uses: actions/setup-node@8fccf151e3ba8038c300f83b40c8fd1e94f9c5ce # v7.2.0\n        with:\n          {node}\n          cache: {cache}"
        )
    };
    let mut steps: Vec<String> = Vec::new();
    if install_command
        .split_ascii_whitespace()
        .next()
        .is_some_and(|command| command == "cargo")
        || project.has_file("Cargo.toml")
    {
        steps.push(
            "      - name: Install Rust\n        uses: dtolnay/rust-toolchain@e3de266d830a87de7ef0d2a8fd0427848d6e58f1 # stable".to_owned(),
        );
    }

    match package_manager {
        Some("pnpm") => {
            // pnpm/action-setup reads `packageManager`; without it, it needs a version. A
            // manifest that cannot be read fails the install either way.
            let version = if declares_pnpm(&project.root).unwrap_or(false) {
                String::new()
            } else {
                format!("\n          version: \"{FALLBACK_PNPM_VERSION}\"")
            };
            steps.push(format!(
                "      - name: Install pnpm\n        uses: pnpm/action-setup@73e46992e05b19abd31f2f3c20e0e7370d762115 # v6.1.1\n        with:{version}\n          run_install: false"
            ));
            steps.push(setup_node("pnpm"));
            steps.push(
                "      - name: Install dependencies\n        run: pnpm install --frozen-lockfile"
                    .to_owned(),
            );
        }
        Some("yarn") => {
            steps.push(setup_node("yarn"));
            steps.push(
                "      - name: Install dependencies\n        run: |\n          corepack enable\n          yarn install --immutable".to_owned(),
            );
        }
        Some("npm") => {
            steps.push(setup_node("npm"));
            steps.push("      - name: Install dependencies\n        run: npm ci".to_owned());
        }
        Some("bun") => {
            steps.push("      - name: Set up Bun\n        uses: oven-sh/setup-bun@0c5077e51419868618aeaa5fe8019c62421857d6 # v2.2.0".to_owned());
            steps.push(
                "      - name: Install dependencies\n        run: bun install --frozen-lockfile"
                    .to_owned(),
            );
        }
        _ => {}
    }

    if project.has_file("AndroidManifest.xml") {
        steps.push(
            "      - name: Set up Java\n        uses: actions/setup-java@d1374f8ac74474200d16ef8ecee22c7ae7a51880 # v6.3.0\n        with:\n          distribution: temurin\n          java-version: '17'\n          cache: gradle".to_owned(),
        );
    }
    if checks && detected_tool(project, "actionlint") {
        steps.push(
            "      - name: Install actionlint\n        run: go install github.com/rhysd/actionlint/cmd/actionlint@v1.7.12".to_owned(),
        );
    }
    if let Some(step) = install_tilde {
        steps.push(step);
    }
    if checks && detected_tool(project, "swiftlint") {
        steps.push(
            "      - name: Install SwiftLint\n        run: brew install swiftlint".to_owned(),
        );
    }
    if checks && detected_tool(project, "swiftformat") {
        steps.push(
            "      - name: Install SwiftFormat\n        run: brew install swiftformat".to_owned(),
        );
    }

    if steps.is_empty() {
        "      # No project toolchain setup was detected.".to_owned()
    } else {
        steps.join("\n\n")
    }
}

/// The package manager whose lockfile the workflow installs dependencies from.
fn lockfile_package_manager(project: &Project) -> Option<&'static str> {
    [
        ("pnpm-lock.yaml", "pnpm"),
        ("yarn.lock", "yarn"),
        ("package-lock.json", "npm"),
        ("bun.lock", "bun"),
        ("bun.lockb", "bun"),
    ]
    .into_iter()
    .find(|(lockfile, _)| project.has_file(lockfile))
    .map(|(_, manager)| manager)
}

/// Installs Tilde and the languages that tilde.toml names beyond the built-in ones. `tilde
/// install` fetches them and does nothing when there are none; without them, `tilde check`
/// cannot run.
fn tilde_setup(project: &Project, package_manager: Option<&str>) -> String {
    // The dependency install already put the package's `tilde` in node_modules/.bin, where
    // Quality runs it, so downloading another release would add a second version to keep.
    if let Some(manager) = package_manager.filter(|manager| {
        links_node_modules(&project.root, manager) && declares_tilde_package(&project.root)
    }) {
        let runner = std::iter::once(manager)
            .chain(crate::config::local_binary_prefix(manager).iter().copied())
            .collect::<Vec<_>>()
            .join(" ");
        return format!(
            "      - name: Install tilde languages\n        run: {runner} tilde install"
        );
    }
    format!(
        "      - name: Install tilde\n        run: |\n          curl -fsSL https://raw.githubusercontent.com/santi020k/tilde/v{version}/install.sh | sh -s -- santi020k/tilde v{version}\n          echo \"$HOME/.local/bin\" >> \"$GITHUB_PATH\"\n          \"$HOME/.local/bin/tilde\" install",
        version = crate::presets::TILDE_VERSION
    )
}

/// Whether the root package.json installs `@santi020k/tilde`. Quality runs a package's `tilde`
/// from the root node_modules/.bin, and a peer dependency is not always installed.
fn declares_tilde_package(root: &Path) -> bool {
    std::fs::read_to_string(root.join("package.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .is_some_and(|manifest| {
            ["dependencies", "devDependencies", "optionalDependencies"]
                .into_iter()
                .any(|field| {
                    manifest
                        .get(field)
                        .and_then(serde_json::Value::as_object)
                        .is_some_and(|dependencies| dependencies.contains_key("@santi020k/tilde"))
                })
        })
}

/// Whether the dependency install links packages into node_modules, where Quality looks for
/// their binaries. Yarn 2 and later use Plug'n'Play, which writes no node_modules/.bin, unless
/// .yarnrc.yml chooses another linker.
fn links_node_modules(root: &Path, manager: &str) -> bool {
    manager != "yarn"
        || std::fs::read_to_string(root.join(".yarnrc.yml"))
            .ok()
            .and_then(|text| yaml_serde::from_str::<serde_json::Value>(&text).ok())
            .is_some_and(|settings| {
                settings
                    .get("nodeLinker")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|linker| matches!(linker, "node-modules" | "pnpm"))
            })
}

fn detected_tool(project: &Project, id: &str) -> bool {
    crate::tools::catalog()
        .into_iter()
        .find(|tool| tool.id == id)
        .is_some_and(|tool| tool.detect(project))
}

#[cfg(test)]
mod tests {
    use super::{generate, project_setup, validate_single_line};
    use crate::cli::GithubWorkflowOptions;
    use crate::project::Project;

    #[test]
    fn rejects_empty_or_multiline_shared_values() {
        assert!(validate_single_line("--command", "").is_err());
        assert!(validate_single_line("--command", "pnpm run check\npnpm test").is_err());
        assert!(validate_single_line("--command", "pnpm run verify").is_ok());
    }

    #[test]
    fn tilde_setup_installs_the_recommended_release_and_its_languages() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(
            temp.path().join("tilde.toml"),
            "languages = [\"en\", \"es\"]\n",
        )
        .unwrap();
        let project = Project::discover(temp.path()).unwrap();
        let setup = project_setup(&project, "true");
        let version = crate::presets::TILDE_VERSION;
        assert!(
            setup.contains(&format!("santi020k/tilde/v{version}/install.sh")),
            "{setup}"
        );
        let install = setup.find("santi020k/tilde v").unwrap();
        let languages = setup.find("\"$HOME/.local/bin/tilde\" install").unwrap();
        assert!(install < languages, "{setup}");
    }

    /// A tag can move to other code, so every action that a generated workflow uses names a
    /// commit, and Dependabot updates it with the version in the comment.
    #[test]
    fn every_setup_action_is_pinned_to_a_commit() {
        for lockfile in [
            "pnpm-lock.yaml",
            "yarn.lock",
            "package-lock.json",
            "bun.lock",
        ] {
            let temp = tempfile::tempdir().unwrap();
            for name in [lockfile, "Cargo.toml", "AndroidManifest.xml"] {
                std::fs::write(temp.path().join(name), "").unwrap();
            }
            let setup = project_setup(&Project::discover(temp.path()).unwrap(), "true");
            let actions: Vec<&str> = setup
                .lines()
                .filter_map(|line| line.trim().strip_prefix("uses: "))
                .collect();
            assert!(actions.len() >= 3, "{setup}");
            for action in actions {
                let (_, reference) = action.split_once('@').expect(action);
                let (commit, comment) = reference.split_once(" # ").expect(action);
                assert!(
                    commit.len() == 40 && commit.chars().all(|c| c.is_ascii_hexdigit()),
                    "{lockfile}: {action}"
                );
                assert!(comment.starts_with('v') || comment == "stable", "{action}");
            }
        }
    }

    /// Repository files, each a name and its contents.
    type Files<'a> = &'a [(&'a str, &'a str)];

    fn setup_with(files: Files) -> String {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(
            temp.path().join("tilde.toml"),
            "languages = [\"en\", \"es\"]\n",
        )
        .unwrap();
        for (name, contents) in files {
            std::fs::write(temp.path().join(name), contents).unwrap();
        }
        let project = Project::discover(temp.path()).unwrap();
        project_setup(&project, "true")
    }

    /// Generated workflows use the action commits that `setup-pnpm` uses, so one Quality
    /// release does not pin two commits of the same action.
    #[test]
    fn setup_matches_the_shared_pnpm_action_and_reads_the_node_version() {
        let shared = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../actions/setup-pnpm/action.yml"
        ))
        .unwrap();
        let setup = setup_with(&[("pnpm-lock.yaml", ""), (".node-version", "24\n")]);
        for line in setup
            .lines()
            .filter_map(|line| line.trim().strip_prefix("uses: "))
        {
            let (action, _) = line.split_once('@').unwrap();
            let pinned = shared
                .lines()
                .filter_map(|line| line.trim().strip_prefix("uses: "))
                .find(|shared| shared.starts_with(&format!("{action}@")));
            if let Some(pinned) = pinned {
                let commit = |text: &str| text.split(' ').next().unwrap().to_owned();
                assert_eq!(commit(line), commit(pinned), "{action}");
            }
        }
        assert!(
            setup.contains("node-version-file: .node-version"),
            "{setup}"
        );
        assert!(setup_with(&[("pnpm-lock.yaml", "")]).contains("node-version: lts/*"));
    }

    #[test]
    fn tilde_from_the_package_manager_installs_its_languages_without_a_second_release() {
        let manifest = (
            "package.json",
            r#"{"devDependencies":{"@santi020k/tilde":"1.1.0"}}"#,
        );
        let cases: [(Files, &str, &str); 4] = [
            (
                &[manifest, ("pnpm-lock.yaml", "")],
                "pnpm install --frozen-lockfile",
                "run: pnpm exec tilde install",
            ),
            (
                &[manifest, ("package-lock.json", "")],
                "npm ci",
                "run: npm exec --no -- tilde install",
            ),
            (
                &[
                    manifest,
                    ("yarn.lock", ""),
                    (".yarnrc.yml", "nodeLinker: node-modules\n"),
                ],
                "yarn install --immutable",
                "run: yarn exec tilde install",
            ),
            (
                &[manifest, ("bun.lock", "")],
                "bun install --frozen-lockfile",
                "run: bun x --no-install tilde install",
            ),
        ];
        for (files, dependencies, languages) in cases {
            let setup = setup_with(files);
            assert!(!setup.contains("install.sh"), "{files:?}: {setup}");
            assert!(!setup.contains(".local/bin"), "{files:?}: {setup}");
            let installed = setup.find(dependencies).unwrap();
            let languages = setup.find(languages).unwrap();
            assert!(installed < languages, "{files:?}: {setup}");
        }
    }

    fn options(shared_ref: Option<&str>, install: Option<&str>) -> GithubWorkflowOptions {
        GithubWorkflowOptions {
            force: true,
            install: install.map(str::to_owned),
            shared_ref: shared_ref.map(str::to_owned),
            command: None,
            pull_request_command: None,
            turbo_cache: false,
        }
    }

    /// Writes the files, nested paths included, and returns the generated workflow.
    fn workflow_with(files: Files, shared_ref: Option<&str>, install: Option<&str>) -> String {
        let temp = tempfile::tempdir().unwrap();
        for (name, contents) in files {
            let path = temp.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        }
        let path = generate(temp.path(), options(shared_ref, install)).unwrap();
        std::fs::read_to_string(path).unwrap()
    }

    const SHARED: &str = "reusable-pnpm-ci.yml";
    const PNPM: (&str, &str) = ("pnpm-lock.yaml", "lockfileVersion: '9.0'\n");

    #[test]
    fn plain_pnpm_projects_choose_the_shared_workflow_and_keep_it_on_regeneration() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join(PNPM.0), PNPM.1).unwrap();
        std::fs::write(temp.path().join("index.ts"), "export {};\n").unwrap();
        for _ in 0..2 {
            // The second run sees the first workflow, which actionlint detects.
            let path = generate(temp.path(), options(None, None)).unwrap();
            let workflow = std::fs::read_to_string(path).unwrap();
            assert!(workflow.contains(SHARED), "{workflow}");
        }
        let incidental = workflow_with(&[PNPM, ("ios/Bridge.swift", "")], None, None);
        assert!(incidental.contains(SHARED), "{incidental}");
        let versions = [PNPM, (".node-version", "24\n"), (".nvmrc", "22\n")];
        let pinned = workflow_with(&versions, None, None);
        assert!(pinned.contains(SHARED), "{pinned}");
        assert!(
            pinned.contains("node-version-file: .node-version"),
            "{pinned}"
        );
    }

    /// The shared workflow runs on Ubuntu with only pnpm and Node.js, so a project that needs
    /// another runner or toolchain keeps its native setup.
    #[test]
    fn mixed_pnpm_projects_keep_their_native_runner_and_setup() {
        let cases: [(Files, &str, &str); 9] = [
            (
                &[PNPM, ("tilde.toml", "languages = [\"en\", \"es\"]\n")],
                "runs-on: ubuntu-latest",
                "name: Install tilde",
            ),
            (
                &[PNPM, ("Package.swift", "")],
                "runs-on: macos-latest",
                "run: pnpm install --frozen-lockfile",
            ),
            (
                &[PNPM, ("App.xcodeproj/project.pbxproj", "")],
                "runs-on: macos-latest",
                "run: pnpm install --frozen-lockfile",
            ),
            (
                &[
                    PNPM,
                    ("Package.swift", ""),
                    ("Sources/App/main.swift", ""),
                    (".swiftlint.yml", ""),
                    (".swiftformat", ""),
                ],
                "runs-on: macos-latest",
                "run: brew install swiftformat",
            ),
            // Homebrew installs the Swift analyzers, so they need macOS without a package.
            (
                &[PNPM, ("ios/App.swift", ""), (".swiftlint.yml", "")],
                "runs-on: macos-latest",
                "run: brew install swiftlint",
            ),
            (
                &[PNPM, ("ios/App.swift", ""), (".swiftformat", "")],
                "runs-on: macos-latest",
                "run: brew install swiftformat",
            ),
            (
                &[PNPM, ("Cargo.toml", "[package]\nname = \"app\"\n")],
                "runs-on: ubuntu-latest",
                "name: Install Rust",
            ),
            (
                &[PNPM, ("android/app/src/main/AndroidManifest.xml", "")],
                "runs-on: ubuntu-latest",
                "name: Set up Java",
            ),
            (
                &[PNPM, (".nvmrc", "22\n")],
                "runs-on: ubuntu-latest",
                "node-version-file: .nvmrc",
            ),
        ];
        for (files, runner, step) in cases {
            let workflow = workflow_with(files, None, None);
            assert!(!workflow.contains(SHARED), "{files:?}: {workflow}");
            assert!(workflow.contains(runner), "{files:?}: {workflow}");
            assert!(workflow.contains(step), "{files:?}: {workflow}");
            assert!(
                workflow.contains("name: Install pnpm"),
                "{files:?}: {workflow}"
            );
            assert!(
                workflow.contains("santi020k/quality/actions/setup-quality@v"),
                "{files:?}: {workflow}"
            );
        }
    }

    #[test]
    fn explicit_options_still_choose_the_workflow() {
        let swift = [PNPM, ("Package.swift", "")];
        let shared = workflow_with(&swift, Some("v6.0.0"), None);
        assert!(shared.contains(&format!("{SHARED}@v6.0.0")), "{shared}");
        let installed = workflow_with(&[PNPM], None, Some("cargo install quality"));
        assert!(!installed.contains(SHARED), "{installed}");
        assert!(installed.contains("runs-on: ubuntu-latest"), "{installed}");
        assert!(installed.contains("cargo install quality"), "{installed}");
        let swift_installed = workflow_with(&swift, None, Some("cargo install quality"));
        assert!(
            swift_installed.contains("runs-on: macos-latest"),
            "{swift_installed}"
        );
        let analyzed = [PNPM, ("ios/App.swift", ""), (".swiftlint.yml", "")];
        let shared_analyzed = workflow_with(&analyzed, Some("v6.0.0"), None);
        assert!(shared_analyzed.contains(SHARED), "{shared_analyzed}");
        let analyzed_installed = workflow_with(&analyzed, None, Some("cargo install quality"));
        assert!(
            analyzed_installed.contains("runs-on: macos-latest"),
            "{analyzed_installed}"
        );
    }

    /// pnpm/action-setup fails without a version or `packageManager`, so the native setup
    /// names the release that the shared workflow falls back to, and only then.
    #[test]
    fn native_pnpm_setup_falls_back_to_the_shared_pnpm_version() {
        let fallback = format!("version: \"{}\"", super::FALLBACK_PNPM_VERSION);
        let shared_fallback = format!("pnpm-version: \"{}\"", super::FALLBACK_PNPM_VERSION);
        let cargo = ("Cargo.toml", "[package]\nname = \"app\"\n");
        for manifest in [
            None,
            Some(r#"{"name":"app"}"#),
            Some(r#"{"packageManager":"yarn@4.0.0"}"#),
        ] {
            let mut files = vec![PNPM, cargo];
            files.extend(manifest.map(|text| ("package.json", text)));
            let native = workflow_with(&files, None, None);
            assert!(!native.contains(SHARED), "{native}");
            assert!(
                native.contains(&format!("with:\n          {fallback}\n")),
                "{native}"
            );
            let shared = workflow_with(&files, Some("v6.0.0"), None);
            assert!(shared.contains(&shared_fallback), "{shared}");
        }
        let declared = [
            PNPM,
            cargo,
            ("package.json", r#"{"packageManager":"pnpm@11.0.0"}"#),
        ];
        let native = workflow_with(&declared, None, None);
        assert!(!native.contains(&fallback), "{native}");
        assert!(
            native.contains("with:\n          run_install: false"),
            "{native}"
        );
        let shared = workflow_with(&declared, Some("v6.0.0"), None);
        assert!(!shared.contains("pnpm-version:"), "{shared}");
    }

    #[test]
    fn tilde_keeps_its_installer_when_the_package_manager_does_not_install_it() {
        let version = crate::presets::TILDE_VERSION;
        let installer = format!("santi020k/tilde/v{version}/install.sh");
        let manifest = (
            "package.json",
            r#"{"devDependencies":{"@santi020k/tilde":"1.1.0"}}"#,
        );
        let cases: [Files; 6] = [
            // No lockfile, so the workflow installs no dependencies.
            &[manifest],
            // Yarn's Plug'n'Play, its default, writes no node_modules/.bin for Quality.
            &[manifest, ("yarn.lock", "")],
            &[
                manifest,
                ("yarn.lock", ""),
                (".yarnrc.yml", "nodeLinker: pnp\n"),
            ],
            // Dependencies are installed, but not Tilde.
            &[
                ("package.json", r#"{"devDependencies":{"cspell":"10.0.0"}}"#),
                ("pnpm-lock.yaml", ""),
            ],
            // A peer dependency is not always installed.
            &[
                (
                    "package.json",
                    r#"{"peerDependencies":{"@santi020k/tilde":"1.1.0"}}"#,
                ),
                ("package-lock.json", ""),
            ],
            // A lockfile without a manifest at the root.
            &[("yarn.lock", "")],
        ];
        for files in cases {
            let setup = setup_with(files);
            assert!(setup.contains(&installer), "{files:?}: {setup}");
            assert!(!setup.contains("tilde languages"), "{files:?}: {setup}");
        }
    }
}
