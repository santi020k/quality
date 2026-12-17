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
        let command = options
            .command
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("--command is required with --shared-ref"))?;
        render_shared(
            root,
            reference,
            command,
            options.pull_request_command.as_deref(),
            options.turbo_cache,
        )?
    } else {
        let install_command = options.install.as_deref().ok_or_else(|| {
            anyhow::anyhow!("--install is required unless --shared-ref is provided")
        })?;
        validate_single_line("--install", install_command)?;
        let project = Project::discover(root)?;
        let runner = if project.has_file("Package.swift") || project.path_contains(".xcodeproj/") {
            "macos-latest"
        } else {
            "ubuntu-latest"
        };
        let setup = project_setup(&project, install_command);
        include_str!("../../../templates/github-actions.yml")
            .replace("__QUALITY_RUNNER__", runner)
            .replace("__QUALITY_PROJECT_SETUP__", &setup)
            .replace("__QUALITY_INSTALL_COMMAND__", install_command)
    };
    crate::atomic::write(&path, workflow.as_bytes())
        .with_context(|| format!("could not write {}", path.display()))?;
    Ok(path)
}

fn render_shared(
    root: &Path,
    reference: &str,
    command: &str,
    pull_request_command: Option<&str>,
    turbo_cache: bool,
) -> Result<String> {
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
        "      node-version: \"24\""
    };
    let pnpm_input = if declares_pnpm(root)? {
        ""
    } else {
        "      pnpm-version: \"11.22.0\""
    };
    let mut workflow = include_str!("../../../templates/github-actions-shared.yml")
        .replace("__QUALITY_SHARED_REF__", reference)
        .replace("__QUALITY_NODE_INPUT__", node_input)
        .replace("__QUALITY_PNPM_INPUT__", pnpm_input)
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
    if turbo_cache {
        let config = ["turbo.json", "turbo.jsonc"]
            .into_iter()
            .find(|name| root.join(name).is_file())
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
    // `tilde install` fetches the languages that tilde.toml names beyond the built-in ones, and
    // does nothing when there are none. Without them, `tilde check` cannot run.
    let install_tilde = format!(
        "      - name: Install tilde\n        run: |\n          curl -fsSL https://raw.githubusercontent.com/santi020k/tilde/v{version}/install.sh | sh -s -- santi020k/tilde v{version}\n          echo \"$HOME/.local/bin\" >> \"$GITHUB_PATH\"\n          \"$HOME/.local/bin/tilde\" install",
        version = crate::presets::TILDE_VERSION
    );
    let mut steps = Vec::new();
    if install_command
        .split_ascii_whitespace()
        .next()
        .is_some_and(|command| command == "cargo")
        || project.has_file("Cargo.toml")
    {
        steps.push(
            "      - name: Install Rust\n        uses: dtolnay/rust-toolchain@e3de266d830a87de7ef0d2a8fd0427848d6e58f1 # stable",
        );
    }

    if project.has_file("pnpm-lock.yaml") {
        steps.push(
            "      - name: Install pnpm\n        uses: pnpm/action-setup@0977fd99725f1db4007ccb2928dbb4e90d06cc86 # v6\n        with:\n          run_install: false",
        );
        steps.push(
            "      - name: Set up Node.js\n        uses: actions/setup-node@820762786026740c76f36085b0efc47a31fe5020 # v7\n        with:\n          node-version: lts/*\n          cache: pnpm",
        );
        steps.push(
            "      - name: Install dependencies\n        run: pnpm install --frozen-lockfile",
        );
    } else if project.has_file("yarn.lock") {
        steps.push(
            "      - name: Set up Node.js\n        uses: actions/setup-node@820762786026740c76f36085b0efc47a31fe5020 # v7\n        with:\n          node-version: lts/*\n          cache: yarn",
        );
        steps.push(
            "      - name: Install dependencies\n        run: |\n          corepack enable\n          yarn install --immutable",
        );
    } else if project.has_file("package-lock.json") {
        steps.push(
            "      - name: Set up Node.js\n        uses: actions/setup-node@820762786026740c76f36085b0efc47a31fe5020 # v7\n        with:\n          node-version: lts/*\n          cache: npm",
        );
        steps.push("      - name: Install dependencies\n        run: npm ci");
    } else if project.has_file("bun.lock") || project.has_file("bun.lockb") {
        steps.push("      - name: Set up Bun\n        uses: oven-sh/setup-bun@v2");
        steps
            .push("      - name: Install dependencies\n        run: bun install --frozen-lockfile");
    }

    if project.has_file("AndroidManifest.xml") {
        steps.push(
            "      - name: Set up Java\n        uses: actions/setup-java@v5\n        with:\n          distribution: temurin\n          java-version: '17'\n          cache: gradle",
        );
    }
    if detected_tool(project, "actionlint") {
        steps.push(
            "      - name: Install actionlint\n        run: go install github.com/rhysd/actionlint/cmd/actionlint@v1.7.12",
        );
    }
    if detected_tool(project, "tilde") {
        steps.push(&install_tilde);
    }
    if detected_tool(project, "swiftlint") {
        steps.push("      - name: Install SwiftLint\n        run: brew install swiftlint");
    }
    if detected_tool(project, "swiftformat") {
        steps.push("      - name: Install SwiftFormat\n        run: brew install swiftformat");
    }

    if steps.is_empty() {
        "      # No project toolchain setup was detected.".to_owned()
    } else {
        steps.join("\n\n")
    }
}

fn detected_tool(project: &Project, id: &str) -> bool {
    crate::tools::catalog()
        .into_iter()
        .find(|tool| tool.id == id)
        .is_some_and(|tool| tool.detect(project))
}

#[cfg(test)]
mod tests {
    use super::{project_setup, validate_single_line};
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
}
