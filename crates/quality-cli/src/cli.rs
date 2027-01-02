use std::ffi::OsString;
use std::num::{NonZeroU64, NonZeroUsize};
use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};
use serde::{Deserialize, Serialize};

use crate::release::Level;

/// The colors of `--help`: Quality's blue for headings and commands, gray for placeholders.
pub const HELP_STYLES: clap::builder::Styles = {
    use clap::builder::styling::{AnsiColor, Styles};
    Styles::styled()
        .header(AnsiColor::BrightCyan.on_default().bold())
        .usage(AnsiColor::BrightCyan.on_default().bold())
        .literal(AnsiColor::BrightCyan.on_default())
        .placeholder(AnsiColor::BrightBlack.on_default())
        .error(AnsiColor::Red.on_default().bold())
        .valid(AnsiColor::Green.on_default())
        .invalid(AnsiColor::Yellow.on_default())
};

#[derive(Debug, Parser)]
#[command(
    name = "quality",
    version,
    about = "One code-quality workflow for every project",
    styles = HELP_STYLES
)]
pub struct Cli {
    /// Project directory. Defaults to the current directory.
    #[arg(long, global = true, value_name = "PATH")]
    pub root: Option<PathBuf>,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Prepare automatic checks or preview an upgrade to an existing configuration.
    ///
    /// `--dry-run` also previews the recommended setup: quality.yml, the `.quality-version`
    /// pin, the managed AGENTS.md section and Git hooks. `--setup` applies it.
    Init {
        /// Record a profile in an existing policy. Preview unless --write is set.
        #[arg(long, conflicts_with_all = ["force", "install", "expanded", "gate", "setup", "skip"])]
        upgrade: bool,
        /// Save the reviewed upgrade.
        #[arg(long, requires = "upgrade", conflicts_with = "dry_run")]
        write: bool,
        /// Apply the reviewed setup. Stops before writing anything when a part conflicts.
        #[arg(long, conflicts_with_all = ["install", "write"])]
        setup: bool,
        /// Leave parts out of the setup, comma-separated.
        #[arg(long, value_enum, value_delimiter = ',', conflicts_with = "install")]
        skip: Vec<SetupPart>,
        /// Write the detected tool settings explicitly.
        #[arg(long, conflicts_with = "install")]
        expanded: bool,
        /// Apply the matching ecosystem preset and install its dependencies.
        #[arg(long, conflicts_with = "upgrade")]
        install: bool,
        /// Select how much verification to run.
        #[arg(long, value_enum)]
        profile: Option<PresetProfile>,
        /// Replace an existing quality.yml.
        #[arg(long)]
        force: bool,
        /// Print the detected configuration without writing a file.
        #[arg(long)]
        dry_run: bool,
        /// Choose which repository script becomes the generated canonical gate.
        #[arg(long, value_enum, default_value_t = GateProfile::Auto)]
        gate: GateProfile,
    },
    /// Inspect or apply language-aware quality presets.
    Preset {
        #[command(subcommand)]
        command: PresetCommand,
    },
    /// Show the effective quality.yml, or preview one that relies on a shared preset.
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    /// Check installed tools and project configuration.
    Doctor {
        /// Defaults to `pretty`, or `agent` when a coding agent runs Quality.
        #[arg(long, value_enum)]
        format: Option<DoctorFormat>,
    },
    /// Run every applicable analyzer.
    Check(CheckArgs),
    /// Format the project or verify formatting without changing files.
    Format(FormatArgs),
    /// Apply safe fixes exposed by configured tools.
    Fix(FixArgs),
    /// Record existing findings so adoption can focus on new regressions.
    Baseline {
        #[command(subcommand)]
        command: BaselineCommand,
    },
    /// Generate tab-completion scripts for your shell.
    Completions {
        #[arg(value_enum)]
        shell: clap_complete::Shell,
    },
    /// Print instructions for AI coding agents.
    Instructions {
        /// Update only the managed Quality section of AGENTS.md.
        #[arg(long)]
        write: bool,
        #[arg(long, value_enum, default_value_t = InstructionsFormat::Agents)]
        format: InstructionsFormat,
    },
    /// Generate continuous-integration configuration.
    Ci {
        #[command(subcommand)]
        command: CiCommand,
    },
    /// Audit or configure a folder containing multiple Git repositories.
    Repositories {
        #[command(subcommand)]
        command: RepositoriesCommand,
    },
    /// Compare this repository with the recommended santi020k tools and versions.
    Stack {
        #[command(subcommand)]
        command: StackCommand,
    },
    /// Audit the upgrade to this major release or apply safe configuration changes.
    Migrate {
        /// Preview only (the default).
        #[arg(long, conflicts_with = "write")]
        dry_run: bool,
        /// Apply automatic conversions to quality.yml.
        #[arg(long)]
        write: bool,
        #[arg(long, value_enum, default_value_t = AdoptionFormat::Pretty)]
        format: AdoptionFormat,
    },
    /// Profile a real check and compare it with profiles retained in this worktree.
    Perf {
        #[command(subcommand)]
        command: PerfCommand,
    },
    /// Plan affected validation and verify complete, revision-bound results.
    Impact {
        #[command(subcommand)]
        command: ImpactCommand,
    },
    /// Check commit messages against the Conventional Commits rules, without Node.js.
    Commit {
        #[command(subcommand)]
        command: CommitCommand,
    },
    /// Version, describe, and publish releases from reviewed change files.
    Release {
        #[command(subcommand)]
        command: ReleaseCommand,
    },
    /// Deploy only what changed since each target was last deployed.
    Deploy {
        #[command(subcommand)]
        command: DeployCommand,
    },
    /// Manage the repository-defined tasks in quality.yml.
    Tasks {
        #[command(subcommand)]
        command: TasksCommand,
    },
    /// Inspect working tree contents and duplicate file data without writing a cache.
    Snapshot {
        #[arg(long, value_enum, default_value_t = CiOutputFormat::Pretty)]
        format: CiOutputFormat,
    },
    /// Inspect, prune, or clear the result cache.
    Cache {
        #[command(subcommand)]
        command: CacheCommand,
    },
    /// Install and run package-manager-independent Git hooks.
    Hooks {
        #[command(subcommand)]
        command: HooksCommand,
    },
    /// Run the configured pre-pull gate, then git pull with the supplied arguments.
    Pull {
        /// Arguments for git pull, for example: -- --ff-only origin main.
        #[arg(last = true, value_name = "GIT_ARGS")]
        args: Vec<OsString>,
    },
}

#[derive(Debug, Args)]
pub struct CheckArgs {
    /// Check the entire project even when a local branch comparison is available.
    #[arg(long, conflicts_with_all = ["changed", "quick"])]
    pub full: bool,
    /// Run the editing loop without inferred tests and builds.
    #[arg(long)]
    pub quick: bool,
    /// Preview the check commands without executing analyzers. Text, or `--format json`.
    #[arg(long, conflicts_with = "report")]
    pub dry_run: bool,
    /// Include selection and scope reasons in the preview. Implies --dry-run.
    #[arg(long, conflicts_with_all = ["report", "format"])]
    pub explain: bool,
    /// With --dry-run, write `any`, `checks`, and one true or false per check to GITHUB_OUTPUT.
    #[arg(long, requires = "dry_run", conflicts_with_all = ["format", "explain"])]
    pub github_output: bool,
    #[command(flatten)]
    pub adapters: AdapterSelection,
    #[command(flatten)]
    pub execution: ExecutionOptions,
    /// Defaults to `pretty`, or `agent` when a coding agent runs Quality.
    #[arg(long, value_enum)]
    pub format: Option<OutputFormat>,
    /// Also write a SARIF report without changing console output.
    #[arg(long = "sarif", value_name = "PATH")]
    pub report: Option<PathBuf>,
    /// Stop scheduling on failure and finish active checks. With a baseline, evaluate the complete run.
    #[arg(long)]
    pub fail_fast: bool,
    /// Check files changed since BASE. With no BASE, include local changes since HEAD.
    #[arg(long, num_args = 0..=1, default_missing_value = "HEAD", value_name = "BASE")]
    pub changed: Option<String>,
    /// Lowest severity shown in human, GitHub, and SARIF reports.
    #[arg(long, value_enum, default_value_t = Severity::Warning)]
    pub report_level: Severity,
    /// Lowest diagnostic severity that makes the command fail.
    #[arg(long, value_enum, default_value_t = Severity::Warning)]
    pub fail_level: Severity,
    /// Fail on every visible diagnostic, missing analyzer or truncated result.
    #[arg(long, conflicts_with_all = ["fail_level", "report_level"])]
    pub strict: bool,
    /// Fail when no check adapters are configured, while allowing changed scopes to skip work.
    #[arg(long)]
    pub require_checks: bool,
    /// Run selected checks without reading or writing the result cache.
    #[arg(long)]
    pub no_cache: bool,
}

#[derive(Debug, Subcommand)]
pub enum PerfCommand {
    /// Summarize local hook timings and cache misses from one or more check directories.
    Dashboard {
        /// Same directory passed to cachedCheck or recordPerformance.
        #[arg(required = true, value_name = "DIRECTORY")]
        directories: Vec<PathBuf>,
    },
    /// Run the check and report where its time went.
    Check(PerfCheckArgs),
    /// List retained profiles, newest first.
    History {
        /// Maximum number of profiles to display.
        #[arg(long, default_value = "10")]
        limit: NonZeroUsize,
        #[arg(long, value_enum, default_value_t = CiOutputFormat::Pretty)]
        format: CiOutputFormat,
    },
    /// Compare two retained profiles (`latest`, `previous`, or a run ID).
    Compare {
        /// Defaults to the newest earlier profile that selected the same tasks.
        base: Option<String>,
        /// Defaults to `latest`.
        head: Option<String>,
        /// Percentage a slowdown must exceed to count as a regression.
        #[arg(long, value_name = "PERCENT", default_value_t = 10)]
        threshold: u32,
        /// Exit unsuccessfully when the head regressed.
        #[arg(long)]
        fail_on_regression: bool,
        #[arg(long, value_enum, default_value_t = CiOutputFormat::Pretty)]
        format: CiOutputFormat,
    },
    /// Combine a pre-push report and GitHub Actions jobs into one release timeline.
    /// Reads only the given files; runs nothing and contacts no service.
    Release(PerfReleaseArgs),
}

#[derive(Debug, Args)]
pub struct PerfReleaseArgs {
    /// A pre-push report, from `quality ci show latest --hook pre-push --format json`.
    #[arg(long, value_name = "FILE")]
    pub pre_push: Option<PathBuf>,
    /// Jobs of a CI run, from `gh api --paginate --slurp repos/OWNER/REPO/actions/runs/ID/jobs`.
    /// Repeat it for several workflows.
    #[arg(long, value_name = "FILE", required = true)]
    pub ci: Vec<PathBuf>,
    /// Jobs of a publication or deployment run, in the same form. Repeat it for several.
    #[arg(long, value_name = "FILE")]
    pub publish: Vec<PathBuf>,
    /// Require every job to describe this commit (at least 7 hexadecimal characters).
    #[arg(long, value_name = "SHA")]
    pub sha: Option<String>,
    /// Fail when the verified release reaches DURATION, for example 15m or 1h30m.
    #[arg(long, value_name = "DURATION", value_parser = crate::perf::parse_budget)]
    pub budget: Option<std::time::Duration>,
    #[arg(long, value_enum, default_value_t = CiOutputFormat::Pretty)]
    pub format: CiOutputFormat,
}

#[derive(Debug, Args)]
pub struct PerfCheckArgs {
    /// Check the entire project even when a local branch comparison is available.
    #[arg(long, conflicts_with_all = ["changed", "quick"])]
    pub full: bool,
    /// Run the editing loop without inferred tests and builds.
    #[arg(long)]
    pub quick: bool,
    /// Check files changed since BASE. With no BASE, include local changes since HEAD.
    #[arg(long, num_args = 0..=1, default_missing_value = "HEAD", value_name = "BASE")]
    pub changed: Option<String>,
    #[command(flatten)]
    pub adapters: AdapterSelection,
    #[command(flatten)]
    pub execution: ExecutionOptions,
    /// Stop scheduling on failure and finish active checks.
    #[arg(long)]
    pub fail_fast: bool,
    /// Lowest diagnostic severity that makes the command fail.
    #[arg(long, value_enum, default_value_t = Severity::Warning)]
    pub fail_level: Severity,
    /// Fail on every visible diagnostic, missing analyzer or truncated result.
    #[arg(long, conflicts_with = "fail_level")]
    pub strict: bool,
    /// Fail when no check adapters are configured.
    #[arg(long)]
    pub require_checks: bool,
    /// Run selected checks without reading or writing the result cache.
    #[arg(long)]
    pub no_cache: bool,
    /// Fail when the profiled run reaches DURATION, for example 90s, 2m or 1m30s.
    #[arg(long, value_name = "DURATION", value_parser = crate::perf::parse_budget)]
    pub budget: Option<std::time::Duration>,
    /// Percentage a slowdown must exceed to be reported as a regression.
    #[arg(long, value_name = "PERCENT", default_value_t = 10)]
    pub threshold: u32,
    /// Do not retain this profile in the worktree's Git directory.
    #[arg(long)]
    pub no_history: bool,
    #[arg(long, value_enum, default_value_t = CiOutputFormat::Pretty)]
    pub format: CiOutputFormat,
}

impl PerfCheckArgs {
    /// The `quality check` this profile runs.
    pub fn check_args(&self) -> CheckArgs {
        CheckArgs {
            full: self.full,
            quick: self.quick,
            dry_run: false,
            explain: false,
            github_output: false,
            adapters: self.adapters.clone(),
            execution: self.execution,
            format: None,
            report: None,
            fail_fast: self.fail_fast,
            changed: self.changed.clone(),
            report_level: Severity::Warning,
            fail_level: self.fail_level,
            strict: self.strict,
            require_checks: self.require_checks,
            no_cache: self.no_cache,
        }
    }
}

#[derive(Debug, Args)]
pub struct FormatArgs {
    #[command(flatten)]
    pub adapters: AdapterSelection,
    #[command(flatten)]
    pub execution: ExecutionOptions,
    /// Only check formatting; do not change files.
    #[arg(long)]
    pub check: bool,
    /// Defaults to `pretty`, or `agent` when a coding agent runs Quality.
    #[arg(long, value_enum)]
    pub format: Option<OutputFormat>,
    /// Also write a SARIF report without changing console output.
    #[arg(long = "sarif", value_name = "PATH")]
    pub report: Option<PathBuf>,
    /// Format files changed since BASE. With no BASE, include local changes since HEAD.
    #[arg(long, num_args = 0..=1, default_missing_value = "HEAD", value_name = "BASE")]
    pub changed: Option<String>,
}

#[derive(Debug, Args)]
pub struct FixArgs {
    #[command(flatten)]
    pub adapters: AdapterSelection,
    #[command(flatten)]
    pub execution: ExecutionOptions,
    /// Defaults to `pretty`, or `agent` when a coding agent runs Quality.
    #[arg(long, value_enum)]
    pub format: Option<OutputFormat>,
    /// Also write a SARIF report without changing console output.
    #[arg(long = "sarif", value_name = "PATH")]
    pub report: Option<PathBuf>,
    /// Fix files changed since BASE. With no BASE, include local changes since HEAD.
    #[arg(long, num_args = 0..=1, default_missing_value = "HEAD", value_name = "BASE")]
    pub changed: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum StackCommand {
    /// Print the recommended tools and versions.
    List {
        #[arg(long, value_enum, default_value_t = AdoptionFormat::Pretty)]
        format: AdoptionFormat,
    },
    /// Check tool versions and setup without changing files or using the network.
    Check {
        #[arg(long, value_enum, default_value_t = AdoptionFormat::Pretty)]
        format: AdoptionFormat,
    },
    /// Raise outdated tool versions to the recommended ones. Exits with 1 when something
    /// is left to change by hand.
    Update {
        #[arg(long, value_enum, default_value_t = CiOutputFormat::Pretty)]
        format: CiOutputFormat,
        /// Update only these tools, such as `pawl` or `lumen`. Defaults to every tool in use.
        #[arg(value_name = "TOOL")]
        tools: Vec<String>,
        /// Show the changes without writing them.
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum ConfigCommand {
    /// Print the configuration Quality uses: `extends` merged, `uses` presets expanded, and
    /// defaults filled in. Nothing is written.
    Show {
        #[arg(long, value_enum, default_value_t = CiOutputFormat::Pretty)]
        format: CiOutputFormat,
    },
    /// Preview quality.yml without the settings that a preset already gives. Nothing is
    /// written, and the preview is printed only when it loads to the same configuration.
    Simplify {
        /// The preset to build on, such as `@santi020k/way` or `@team/quality-preset`. Defaults to `extends` in quality.yml.
        #[arg(long, value_name = "PRESET")]
        extends: Option<String>,
        /// Rewrite the preview using short workflow forms. Only header comments are retained.
        #[arg(long)]
        compact: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum CacheCommand {
    /// Print the resolved cache directory.
    Dir,
    /// Remove cached results that are old or beyond the entry limit.
    Prune {
        /// Remove results not written or reused within this many days.
        #[arg(long, value_name = "DAYS", default_value = "30")]
        max_age_days: u64,
        /// Keep at most this many of the most recently used results.
        #[arg(long, value_name = "COUNT", default_value = "5000")]
        max_entries: usize,
        /// Report what would be removed without deleting anything.
        #[arg(long)]
        dry_run: bool,
    },
    /// Remove every cached result and adapter cache.
    Clear,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub enum StatusFormat {
    Pretty,
    Json,
    /// A preview for a pull request summary.
    Markdown,
}

#[derive(Debug, Subcommand)]
pub enum CommitCommand {
    /// Check a message file, some text, or the commits on a branch.
    Check {
        /// Message file supplied by Git's commit-msg hook. Use `-` for standard input.
        #[arg(required_unless_present_any = ["message", "since"])]
        file: Option<PathBuf>,
        /// Check this text, such as a pull request title.
        #[arg(short, long, value_name = "TEXT", conflicts_with_all = ["file", "since"])]
        message: Option<String>,
        /// Check every commit after this revision, up to HEAD.
        #[arg(long, value_name = "REF", conflicts_with = "file")]
        since: Option<String>,
        #[arg(long, value_enum, default_value_t = CiOutputFormat::Pretty)]
        format: CiOutputFormat,
    },
}

#[derive(Debug, Subcommand)]
pub enum ReleaseCommand {
    /// Run fresh release checks on a clean commit and record every test attempt.
    Validate(ValidationArgs),
    /// Check release readiness for this checkout or an exact pull request revision.
    Doctor(ReadinessArgs),
    /// Add a `release` section to quality.yml, converting Changesets when present.
    Init {
        #[arg(long, value_enum, default_value_t = CiOutputFormat::Pretty)]
        format: CiOutputFormat,
        /// Print the section without writing it.
        #[arg(long)]
        dry_run: bool,
    },
    /// Describe one user-visible change for the next release.
    Add {
        /// How much the change moves the version. A terminal asks for what is missing.
        #[arg(value_enum)]
        level: Option<Level>,
        /// Record that the work needs no release.
        #[arg(long, conflicts_with_all = ["level", "package"])]
        empty: bool,
        /// Affected package. Repeat it for several. Defaults to the packages changed on this branch.
        #[arg(short, long, value_name = "NAME")]
        package: Vec<String>,
        /// Text for the changelog, in Markdown.
        #[arg(short, long, value_name = "TEXT")]
        message: Option<String>,
    },
    /// Show the versions that the pending changes would produce.
    Status {
        /// Fail when packages changed since this revision and no change file was added.
        #[arg(long, value_name = "REF")]
        since: Option<String>,
        #[arg(long, value_enum, default_value_t = StatusFormat::Pretty)]
        format: StatusFormat,
    },
    /// Apply the pending changes: versions, changelogs, and generated files.
    Version {
        #[arg(long, value_enum, default_value_t = CiOutputFormat::Pretty)]
        format: CiOutputFormat,
        /// Prepare `-<NAME>.N` and keep the change files for the stable version.
        #[arg(long, value_name = "NAME")]
        prerelease: Option<String>,
        /// Report the result without writing it.
        #[arg(long)]
        dry_run: bool,
    },
    /// Verify a prepared release: version files, changelogs, and tags agree, and no
    /// change file is left. Run it after `release version`. For a pull request, use
    /// `release status --since` and `release sync --check`.
    Check {
        /// Tag that the prepared version must produce.
        #[arg(long, value_name = "TAG")]
        tag: Option<String>,
        /// Check only this package. Repeat it for several.
        #[arg(short, long, value_name = "NAME")]
        package: Vec<String>,
        #[arg(long, value_enum, default_value_t = CiOutputFormat::Pretty)]
        format: CiOutputFormat,
    },
    /// Copy each package's version into the files that repeat it.
    Sync {
        #[arg(long, value_enum, default_value_t = CiOutputFormat::Pretty)]
        format: CiOutputFormat,
        /// Fail when a file is out of date instead of updating it.
        #[arg(long)]
        check: bool,
    },
    /// Print the changelog section of the current version.
    Notes {
        #[arg(long, value_enum, default_value_t = CiOutputFormat::Pretty)]
        format: CiOutputFormat,
        /// Package to read; optional with one package.
        #[arg(short, long, value_name = "NAME")]
        package: Option<String>,
        /// Write the notes to this path instead of printing them.
        #[arg(long, value_name = "PATH")]
        output: Option<PathBuf>,
    },
    /// Write a GitHub workflow that maintains the release pull request and publishes.
    Workflow {
        /// Command that installs Quality. Defaults to this version's installer.
        #[arg(long, value_name = "COMMAND")]
        install: Option<String>,
        /// Replace an existing workflow.
        #[arg(long)]
        force: bool,
    },
    /// Push the next versions to a branch and open or update its pull request.
    Pr {
        /// Branch that receives the release.
        #[arg(long, default_value = "main")]
        base: String,
        /// Branch that Quality owns and force-pushes.
        #[arg(long, default_value = "release/next")]
        branch: String,
        /// Report the result without writing or pushing it.
        #[arg(long)]
        dry_run: bool,
    },
    /// Publish every version that is not released yet: npm, tag, GitHub Release.
    Publish {
        /// Publish only this package. Repeat it for several.
        #[arg(short, long, value_name = "NAME")]
        package: Vec<String>,
        /// File, or directory of files, to attach to the GitHub Release.
        #[arg(long, value_name = "PATH")]
        assets: Vec<PathBuf>,
        /// Leave the major tag and GitHub's latest release for `promote`.
        #[arg(long)]
        no_promote: bool,
        /// Inspect the remote state without changing it.
        #[arg(long)]
        dry_run: bool,
        #[arg(long, value_enum, default_value_t = CiOutputFormat::Pretty)]
        format: CiOutputFormat,
    },
    /// Point the major tag and GitHub's latest release at the published version.
    Promote {
        /// Promote only this package. Repeat it for several.
        #[arg(short, long, value_name = "NAME")]
        package: Vec<String>,
    },
}

#[derive(Debug, Args)]
pub struct DeploySelection {
    /// Consider only this target. Repeat it for several.
    #[arg(short, long, value_name = "ID")]
    pub target: Vec<String>,
    /// Environment whose last deployments are compared.
    #[arg(long, value_name = "NAME", default_value = "production")]
    pub environment: String,
    /// Compare every target with this commit instead of its last recorded deployment.
    #[arg(long, value_name = "REF")]
    pub base: Option<String>,
    /// Select the targets without comparing anything, for example after changing a secret.
    #[arg(long, conflicts_with = "base")]
    pub force: bool,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum ArtifactOperation {
    Create,
    Verify,
}

#[derive(Debug, Subcommand)]
pub enum DeployCommand {
    /// Check deployment and publication for repeated validation or builds, without running them.
    Audit {
        #[arg(long, value_enum, default_value_t = CiOutputFormat::Pretty)]
        format: CiOutputFormat,
    },
    /// Fingerprint a single frozen pnpm deployment dependency and its transitive graph.
    CacheKey {
        /// Lockfile importer directory.
        #[arg(long, default_value = ".")]
        importer: String,
        /// Direct registry package, for example wrangler.
        #[arg(long)]
        dependency: String,
    },
    /// Summarize phase timings and repeated work across workflows on the same revision.
    History {
        /// Quality deployment timing logs, oldest first.
        #[arg(value_name = "JSONL")]
        files: Vec<PathBuf>,
        /// Read main-branch workflow history using gh (opt in). Repeat for several.
        #[arg(long, value_name = "OWNER/REPO", requires = "workflow")]
        repository: Vec<String>,
        /// Map a workflow to a target in every repository, or in one with
        /// OWNER/REPO:TARGET=FILE.yml. Use ci=ci.yml for validation only.
        #[arg(long, value_name = "TARGET=FILE.yml", requires = "repository")]
        workflow: Vec<String>,
        /// Number of completed runs per workflow [default: 10, or 100 with --latest].
        #[arg(long, value_parser=clap::value_parser!(u8).range(1..=100))]
        limit: Option<u8>,
        /// Keep the latest N distinct runs across workflows, excluding skips and plan-only runs.
        #[arg(long, value_name = "N", requires = "repository",
              value_parser=clap::value_parser!(u8).range(1..=100))]
        latest: Option<u8>,
        #[arg(long, value_enum,default_value_t=CiOutputFormat::Pretty)]
        format: CiOutputFormat,
    },
    /// Bind a site directory to this GitHub revision and workflow run, or verify it.
    Artifact {
        #[arg(value_enum)]
        operation: ArtifactOperation,
        /// Repository-relative directory whose files are uploaded and restored.
        directory: PathBuf,
        /// File required in addition to index.html. Repeat for several.
        #[arg(long, value_name = "PATH")]
        require: Vec<PathBuf>,
    },
    /// Show which targets need a deployment, and why, without changing anything.
    Plan {
        #[command(flatten)]
        selection: DeploySelection,
        /// Plan for this commit instead of HEAD, such as a past commit under review.
        /// quality.yml and the workspace still come from the work tree.
        #[arg(long, value_name = "REF")]
        head: Option<String>,
        /// Write `any`, `targets`, and one true or false per target to GITHUB_OUTPUT.
        #[arg(long)]
        github_output: bool,
        #[arg(long, value_enum, default_value_t = CiOutputFormat::Pretty)]
        format: CiOutputFormat,
    },
    /// Build the targets that need a deployment in one Turbo run.
    Build {
        #[arg(long, value_enum, default_value_t = CiOutputFormat::Pretty)]
        format: CiOutputFormat,
        #[command(flatten)]
        selection: DeploySelection,
    },
    /// Build and deploy the targets that need it, then record each one.
    Run {
        #[arg(long, value_enum, default_value_t = CiOutputFormat::Pretty)]
        format: CiOutputFormat,
        #[command(flatten)]
        selection: DeploySelection,
        /// Use the files that `quality deploy build` already built.
        #[arg(long)]
        skip_build: bool,
        /// Require a production revision check on every selected target before deploying.
        #[arg(long)]
        require_revision_check: bool,
        /// Recheck an earlier publication from this run without running build or publish steps.
        #[arg(long)]
        verify_only: bool,
        /// Do not record the deployments on GitHub. The next run repeats them.
        #[arg(long)]
        no_record: bool,
        /// Targets to deploy at the same time. Defaults to the number of cores.
        #[arg(short, long, value_name = "COUNT")]
        jobs: Option<NonZeroUsize>,
        /// Report a build, publish step, or check still running after this many seconds,
        /// and again at that interval, on standard error. Never stops publication.
        #[arg(long, value_name = "SECONDS",
              value_parser = clap::value_parser!(u64).range(1..))]
        warn_after: Option<u64>,
    },
    /// Removed in Quality 6. Use `quality migrate` to preview revision markers and other upgrades.
    /// Hidden, and kept only so old scripts get that guidance instead of a parse error.
    #[command(hide = true)]
    Migrate {
        /// Accepted so old invocations get the same guidance.
        #[arg(long)]
        write: bool,
    },
    /// Record that the current commit was deployed by other means.
    Record {
        #[arg(long, value_enum, default_value_t = CiOutputFormat::Pretty)]
        format: CiOutputFormat,
        /// Deployed target. Repeat it for several.
        #[arg(short, long, value_name = "ID", required = true)]
        target: Vec<String>,
        /// Record this commit instead of HEAD, such as the one production already serves.
        #[arg(long, value_name = "REF")]
        revision: Option<String>,
        /// Environment that received it.
        #[arg(long, value_name = "NAME", default_value = "production")]
        environment: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum TasksCommand {
    /// Split a serial package script (`a && b`, `run-s a b`) into ordered tasks.
    Import {
        #[arg(long, value_enum, default_value_t = CiOutputFormat::Pretty)]
        format: CiOutputFormat,
        /// Package script to split. Defaults to the detected repository gate.
        script: Option<String>,
        /// Print the plan and the resulting tasks without writing quality.yml.
        #[arg(long)]
        dry_run: bool,
        /// Run the named step without waiting for earlier steps. Repeat or comma-separate IDs.
        #[arg(long, value_name = "ID", value_delimiter = ',')]
        independent: Vec<String>,
        /// Also free read-only lint, type, format, spell, and unused-code checks from the order.
        #[arg(long)]
        independent_known: bool,
        /// Replace existing tasks that use the same IDs.
        #[arg(long)]
        force: bool,
        /// Choose which repository script is detected when SCRIPT is omitted.
        #[arg(long, value_enum, default_value_t = GateProfile::Auto)]
        gate: GateProfile,
    },
    /// List tasks and hook steps that run exactly what a `uses` preset runs.
    Presets {
        /// Rewrite those entries in quality.yml to name the preset, keeping their overrides.
        #[arg(long)]
        write: bool,
        #[arg(long, value_enum, default_value_t = AdoptionFormat::Pretty)]
        format: AdoptionFormat,
    },
}

#[derive(Debug, Subcommand)]
pub enum ImpactCommand {
    /// Replay recent commits against the current impact policy without running checks.
    Audit {
        /// Path to the impact configuration to evaluate.
        #[arg(long, default_value = "quality-impact.json", value_name = "PATH")]
        config: PathBuf,
        /// Maximum number of first-parent commits to inspect.
        #[arg(long, default_value = "50", value_name = "COUNT")]
        last: usize,
        /// Estimate task time from a successful, uncached `impact run --full --format json` report.
        #[arg(long, value_name = "PATH")]
        timings: Option<PathBuf>,
        #[arg(long, value_enum, default_value_t = CiOutputFormat::Pretty)]
        format: CiOutputFormat,
    },
    /// Plan committed changes without executing commands or reading local source edits.
    Plan {
        /// Impact configuration that declares the nodes, their inputs, and global inputs.
        #[arg(long, default_value = "quality-impact.json", value_name = "PATH")]
        config: PathBuf,
        /// Committed revision to compare against, such as `origin/main`. Required unless --full.
        #[arg(long, required_unless_present = "full", value_name = "REF")]
        base: Option<String>,
        /// Committed revision whose changes are planned.
        #[arg(long, default_value = "HEAD", value_name = "REF")]
        head: String,
        /// Compare HEAD with its merge base with BASE, or with BASE itself.
        #[arg(long, value_enum, default_value_t = ImpactComparison::MergeBase)]
        comparison: ImpactComparison,
        /// Select every configured node, regardless of changed paths.
        #[arg(long)]
        full: bool,
        #[arg(long, value_enum, default_value_t = CiOutputFormat::Pretty)]
        format: CiOutputFormat,
        /// Also write `any`, `nodes`, and one true or false per node to GITHUB_OUTPUT.
        #[arg(long)]
        github_output: bool,
    },
    /// Plan committed changes, then run the selected nodes in dependency order.
    Run {
        /// Impact configuration that declares the nodes, their inputs, and global inputs.
        #[arg(long, default_value = "quality-impact.json", value_name = "PATH")]
        config: PathBuf,
        /// Committed revision to compare against, such as `origin/main`. Required unless --full.
        #[arg(long, required_unless_present = "full", value_name = "REF")]
        base: Option<String>,
        /// Committed revision whose changes are planned.
        #[arg(long, default_value = "HEAD", value_name = "REF")]
        head: String,
        /// Compare HEAD with its merge base with BASE, or with BASE itself.
        #[arg(long, value_enum, default_value_t = ImpactComparison::MergeBase)]
        comparison: ImpactComparison,
        /// Select every configured node, regardless of changed paths.
        #[arg(long)]
        full: bool,
        #[command(flatten)]
        execution: ExecutionOptions,
        /// Reuse passing nodes with unchanged inputs, including with --results.
        /// Quality 6 enables reuse by default for runs without --results.
        #[arg(long)]
        cache: bool,
        /// Run fresh checks without reading or populating the impact cache.
        #[arg(long, conflicts_with = "cache")]
        no_cache: bool,
        /// Write the executed plan for `quality impact verify`.
        #[arg(long, value_name = "PATH")]
        plan: Option<PathBuf>,
        /// Write commit-bound results; requires a clean checkout at the planned HEAD before and after execution.
        #[arg(long, value_name = "PATH")]
        results: Option<PathBuf>,
        #[arg(long, value_enum, default_value_t = CiOutputFormat::Pretty)]
        format: CiOutputFormat,
    },
    /// Reject missing, stale, malformed, failed, or skipped planned results.
    Verify {
        /// Plan written by `quality impact run --plan`.
        #[arg(long, value_name = "PATH")]
        plan: PathBuf,
        /// Results written by `quality impact run --results`.
        #[arg(long, value_name = "PATH")]
        results: PathBuf,
        #[arg(long, value_enum, default_value_t = CiOutputFormat::Pretty)]
        format: CiOutputFormat,
    },
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize, ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum ImpactComparison {
    #[default]
    MergeBase,
    Direct,
}

#[derive(Debug, Args)]
pub struct GithubWorkflowOptions {
    /// Replace an existing workflow.
    #[arg(long)]
    pub force: bool,
    /// Command CI should run to install quality (for example, a pinned Cargo --git command).
    #[arg(long, value_name = "COMMAND", conflicts_with = "shared_ref")]
    pub install: Option<String>,
    /// Shared pnpm workflow tag or commit. Defaults to the running version for pnpm projects.
    #[arg(long, value_name = "REF", conflicts_with = "install")]
    pub shared_ref: Option<String>,
    /// Trusted repository command for shared CI. Defaults to quality check --full --require-checks.
    #[arg(long, value_name = "COMMAND", requires = "shared_ref")]
    pub command: Option<String>,
    /// Trusted command for pull requests. Other events use --command.
    #[arg(long, value_name = "COMMAND", requires = "shared_ref")]
    pub pull_request_command: Option<String>,
    /// Require Turbo caching. Quality 6 detects turbo.json or turbo.jsonc automatically.
    #[arg(long, requires = "shared_ref")]
    pub turbo_cache: bool,
}

#[derive(Debug, Subcommand)]
pub enum CiCommand {
    /// Plan incremental GitHub checks, enforce their gate or test decisions offline.
    Incremental {
        #[command(subcommand)]
        command: crate::incremental::Command,
    },
    /// Detect inconsistent outcomes for the same test, revision and environment.
    Flaky {
        /// JSON array of test attempts from release validation.
        #[arg(long, value_name = "PATH")]
        history: PathBuf,
        #[arg(long, value_enum, default_value_t = CiOutputFormat::Pretty)]
        format: CiOutputFormat,
    },
    /// Compare local tool versions with the CI requirements.
    Parity {
        #[command(flatten)]
        options: ParityArgs,
        /// Compare against observed tool versions from a normalized CI report.
        #[arg(long, value_name = "PATH")]
        evidence: Option<PathBuf>,
    },
    /// Find failing jobs, dependent failures and focused reproduction commands.
    Diagnose(ReadinessArgs),
    /// Generate a readiness policy from GitHub Actions workflow definitions.
    Readiness(ReadinessGenerateArgs),
    /// Generate a GitHub Actions workflow.
    Github(GithubWorkflowOptions),
    /// Inspect pull-request workflow coverage before running a local gate.
    Plan {
        /// Configured Git hook whose steps define the local gate.
        #[arg(long, default_value = "pre-push")]
        hook: String,
        #[arg(long, value_enum, default_value_t = CiOutputFormat::Pretty)]
        format: CiOutputFormat,
        /// Exit unsuccessfully when a localizable workflow step is uncovered.
        #[arg(long)]
        strict: bool,
    },
    /// Run a configured hook as a timed local CI gate.
    Local {
        /// Configured Git hook whose steps define the local gate.
        #[arg(long, default_value = "pre-push")]
        hook: String,
        /// Run only one one-based step number for a focused retry.
        #[arg(long, value_name = "NUMBER")]
        step: Option<NonZeroUsize>,
        #[arg(long, value_enum, default_value_t = CiOutputFormat::Pretty)]
        format: CiOutputFormat,
        /// Also write the versioned JSON report to this path.
        #[arg(long = "json", value_name = "PATH")]
        report: Option<PathBuf>,
        /// Do not retain this run under the repository's Git directory.
        #[arg(long)]
        no_history: bool,
        /// Maximum bytes retained from each step's combined output.
        #[arg(long, value_name = "BYTES", default_value = "1048576")]
        max_output_bytes: NonZeroUsize,
        /// Arguments supplied by Git to the hook.
        #[arg(last = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },
    /// List retained metadata-only local CI runs.
    History {
        /// Limit results to one configured Git hook.
        #[arg(long)]
        hook: Option<String>,
        /// Maximum number of runs to display.
        #[arg(long, default_value = "10")]
        limit: NonZeroUsize,
        /// Compare each run of one hook with a wall-clock budget (pretty output only).
        #[arg(long, value_name = "SECONDS", requires = "hook")]
        budget_seconds: Option<NonZeroU64>,
        #[arg(long, value_enum, default_value_t = CiOutputFormat::Pretty)]
        format: CiOutputFormat,
    },
    /// Show one retained local CI run (`latest`, `previous`, or a run ID).
    Show {
        #[arg(default_value = "latest")]
        run: String,
        /// Limit selectors to one configured Git hook.
        #[arg(long)]
        hook: Option<String>,
        #[arg(long, value_enum, default_value_t = CiOutputFormat::Pretty)]
        format: CiOutputFormat,
    },
    /// Compare two retained local CI runs.
    Compare {
        /// Base run (`previous`, `latest`, a timestamp, or a run ID). Defaults to the run before HEAD.
        base: Option<String>,
        /// Head run. Defaults to `latest`.
        head: Option<String>,
        /// Limit selectors to one configured Git hook.
        #[arg(long)]
        hook: Option<String>,
        #[arg(long, value_enum, default_value_t = CiOutputFormat::Pretty)]
        format: CiOutputFormat,
    },
}

#[derive(Debug, Subcommand)]
pub enum PresetCommand {
    /// List the built-in preset profiles.
    List {
        #[arg(long, value_enum, default_value_t = CiOutputFormat::Pretty)]
        format: CiOutputFormat,
    },
    /// Explain a preset and preview its language policy.
    Show {
        #[arg(long, value_enum, default_value_t = CiOutputFormat::Pretty)]
        format: CiOutputFormat,
        #[arg(value_enum)]
        profile: PresetProfile,
    },
    /// Generate configs for the languages detected in this repository.
    Apply {
        #[arg(value_enum)]
        profile: PresetProfile,
        /// Preview every file and dependency command without changing the repository.
        #[arg(long)]
        dry_run: bool,
        /// Replace preset-owned files that already contain different content.
        #[arg(long)]
        force: bool,
        /// Install pinned JavaScript development dependencies with the detected package manager.
        #[arg(long)]
        install: bool,
        /// Limit generation to ecosystems. Repeat or comma-separate values.
        #[arg(long, value_enum, value_name = "ECOSYSTEM", value_delimiter = ',')]
        only: Vec<PresetEcosystem>,
        /// Choose which repository script becomes the generated canonical gate.
        #[arg(long, value_enum, default_value_t = GateProfile::Auto)]
        gate: GateProfile,
    },
    /// Compare the applied preset with the current built-in catalog.
    Diff {
        #[arg(long, value_enum, default_value_t = CiOutputFormat::Pretty)]
        format: CiOutputFormat,
    },
    /// Refresh an applied preset while preserving user-owned changes.
    Update {
        /// Preview changes without writing files or installing dependencies.
        #[arg(long)]
        dry_run: bool,
        /// Replace generated files that were edited after the preset was applied.
        #[arg(long)]
        force: bool,
        /// Install missing or outdated JavaScript development dependencies.
        #[arg(long)]
        install: bool,
    },
    /// Explain or install native tools required by the applied preset.
    Setup {
        /// Run supported setup commands instead of only printing them.
        #[arg(long)]
        install: bool,
    },
}

/// A part of the setup that `quality init --setup` applies.
#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub enum SetupPart {
    /// The recommended quality.yml.
    Policy,
    /// The `.quality-version` pin.
    Pin,
    /// The managed Quality section of AGENTS.md.
    Instructions,
    /// Managed Git hook launchers.
    Hooks,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize, ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum PresetProfile {
    Minimal,
    Recommended,
    Strict,
}

impl std::fmt::Display for PresetProfile {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Minimal => "minimal",
            Self::Recommended => "recommended",
            Self::Strict => "strict",
        })
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize, ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum PresetEcosystem {
    #[value(name = "javascript")]
    JavaScript,
    Python,
    Rust,
    Swift,
    Kotlin,
    GithubActions,
}

impl std::fmt::Display for PresetEcosystem {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::JavaScript => "javascript",
            Self::Python => "python",
            Self::Rust => "rust",
            Self::Swift => "swift",
            Self::Kotlin => "kotlin",
            Self::GithubActions => "github-actions",
        })
    }
}

#[derive(Clone, Copy, Debug, Args)]
pub struct ExecutionOptions {
    /// Cap the automatic worker budget shared by analyzers, Cargo, Turbo and Vitest.
    #[arg(long, value_name = "COUNT")]
    pub job_budget: Option<NonZeroUsize>,
    /// Maximum analyzer processes to run concurrently.
    #[arg(long, value_name = "COUNT")]
    pub jobs: Option<NonZeroUsize>,
    /// Override every configured adapter timeout.
    #[arg(long, value_name = "SECONDS")]
    pub timeout_seconds: Option<NonZeroU64>,
    /// Maximum bytes retained from each analyzer's combined output.
    #[arg(long, value_name = "BYTES", default_value = "1048576")]
    pub max_output_bytes: NonZeroUsize,
}

#[derive(Debug, Subcommand)]
pub enum HooksCommand {
    /// Print the standalone Node module for parallel checks and clean push retries.
    ParallelHelper,
    /// Print the Node helper for isolated background validation and Turbo runtime keys.
    ValidationHelper,
    /// Print the Node helper for incremental screenshot comparisons.
    ScreenshotHelper,
    /// Install small managed hook launchers for the events in quality.yml.
    Install,
    /// Report whether every configured hook is installed.
    Status {
        #[arg(long, value_enum, default_value_t = CiOutputFormat::Pretty)]
        format: CiOutputFormat,
    },
    /// Remove only hook launchers managed by quality.
    Uninstall,
    /// Run the configured steps for one Git hook event.
    Run {
        /// Git hook name, such as pre-commit, commit-msg, or pre-push.
        event: String,
        /// Arguments supplied by Git to the hook.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize, ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum GateProfile {
    #[default]
    Auto,
    Fast,
    Full,
}

#[derive(Debug, Subcommand)]
pub enum RepositoriesCommand {
    /// Find identical package scripts, script files and workflows across repositories.
    Duplicates {
        #[arg(long, value_enum, default_value_t = AdoptionFormat::Pretty)]
        format: AdoptionFormat,
    },
    /// Report adoption readiness without changing repositories.
    Audit {
        #[arg(long, value_enum, default_value_t = AdoptionFormat::Pretty)]
        format: AdoptionFormat,
        /// Exit unsuccessfully when a selected condition is found. Repeat or comma-separate values.
        #[arg(long, value_enum, value_name = "CONDITION", value_delimiter = ',')]
        fail_on: Vec<AuditFailureCondition>,
        /// Compare shared Quality Action and reusable workflow references with a full commit SHA.
        #[arg(long, value_name = "SHA", value_parser = parse_action_target)]
        action_target: Option<String>,
    },
    /// Create quality.yml in repositories that do not have one.
    Apply {
        /// Preview which configurations would be created.
        #[arg(long)]
        dry_run: bool,
        #[arg(long, value_enum, default_value_t = AdoptionFormat::Pretty)]
        format: AdoptionFormat,
    },
}

fn parse_action_target(value: &str) -> Result<String, String> {
    if value.len() == 40 && value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Ok(value.to_ascii_lowercase())
    } else {
        Err("expected a full 40-character hexadecimal commit SHA".to_owned())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub enum AuditFailureCondition {
    Invalid,
    MissingConfiguration,
    MissingToolchain,
}

pub type AdoptionFormat = CiOutputFormat;

#[derive(Clone, Debug, Default, Args)]
pub struct AdapterSelection {
    /// Run only the named adapter. Repeat the flag or separate IDs with commas.
    #[arg(long, value_name = "ID", value_delimiter = ',')]
    pub only: Vec<String>,
    /// Skip the named adapter. Repeat the flag or separate IDs with commas.
    #[arg(long, value_name = "ID", value_delimiter = ',')]
    pub exclude: Vec<String>,
}

impl AdapterSelection {
    pub fn is_empty(&self) -> bool {
        self.only.is_empty() && self.exclude.is_empty()
    }

    pub fn includes(&self, id: &str) -> bool {
        (self.only.is_empty() || self.only.iter().any(|selected| selected == id))
            && !self.exclude.iter().any(|excluded| excluded == id)
    }

    pub fn normalize(&mut self) {
        self.only.sort();
        self.only.dedup();
        self.exclude.sort();
        self.exclude.dedup();
    }
}

#[derive(Debug, Subcommand)]
pub enum BaselineCommand {
    /// Verify one-to-one rule renames against fresh findings. Dry run by default.
    Migrate {
        #[command(flatten)]
        execution: ExecutionOptions,
        /// Exact diagnostic tool ID whose rules changed.
        #[arg(long)]
        tool: String,
        /// Replace the baseline atomically after verifying every match.
        #[arg(long)]
        write: bool,
    },
    /// Run all checks and record their current file findings.
    Create {
        #[command(flatten)]
        execution: ExecutionOptions,
        /// Write to a path other than the configured baseline.
        #[arg(long, value_name = "PATH")]
        output: Option<PathBuf>,
        /// Replace an existing baseline.
        #[arg(long)]
        force: bool,
    },
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum OutputFormat {
    /// Emit a readable report: colors and live progress in a terminal, plain text in a pipe.
    #[default]
    Pretty,
    /// Emit compact, bounded Markdown for AI coding agents.
    Agent,
    /// Emit `file:line:col: severity: message [rule]` lines for editor problem matchers.
    Editor,
    /// Emit the complete report as JSON for scripts.
    Json,
    /// Emit a SARIF 2.1.0 log for code-scanning tools.
    Sarif,
    /// Emit GitHub Actions workflow commands for inline annotations.
    Github,
}

#[derive(
    Clone, Copy, Debug, Default, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize, ValueEnum,
)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    #[default]
    Info,
    Warning,
    Error,
}

impl Severity {
    pub fn includes(self, severity: &str) -> bool {
        severity_rank(severity) >= self as u8
    }
}

fn severity_rank(severity: &str) -> u8 {
    match severity.to_ascii_lowercase().as_str() {
        "error" => Severity::Error as u8,
        "warning" => Severity::Warning as u8,
        _ => Severity::Info as u8,
    }
}

#[derive(Clone, Copy, Debug, Default, ValueEnum)]
pub enum CiOutputFormat {
    /// Emit a readable summary.
    #[default]
    Pretty,
    /// Emit the complete result as JSON for scripts.
    Json,
}

#[derive(Clone, Copy, Debug, Default, ValueEnum)]
pub enum InstructionsFormat {
    #[default]
    Agents,
}

#[derive(Debug, Args)]
pub struct ParityArgs {
    /// Read the project's readiness policy from a different JSON file.
    #[arg(long, default_value = "quality-readiness.json")]
    pub policy: PathBuf,
    #[arg(long, value_enum, default_value_t = CiOutputFormat::Pretty)]
    pub format: CiOutputFormat,
}

#[derive(Debug, Args)]
pub struct ReadinessArgs {
    #[command(flatten)]
    pub options: ParityArgs,
    /// Read job results from a local JSON report for HEAD.
    #[arg(long, value_name = "PATH", conflicts_with = "pr")]
    pub evidence: Option<PathBuf>,
    /// Read the current pull request head and its jobs using the GitHub CLI.
    #[arg(long, value_name = "NUMBER")]
    pub pr: Option<NonZeroU64>,
}

#[derive(Debug, Args)]
pub struct ReadinessGenerateArgs {
    #[command(flatten)]
    pub options: ParityArgs,
    /// Workflow file to read. Repeat it for several. Defaults to every pull request workflow.
    #[arg(long, value_name = "PATH")]
    pub workflow: Vec<PathBuf>,
    /// Write the policy to the --policy file instead of printing it.
    #[arg(long)]
    pub write: bool,
    /// Replace an existing policy file.
    #[arg(long, requires = "write")]
    pub force: bool,
}

#[derive(Debug, Args)]
pub struct ValidationArgs {
    /// Impact graph of checks to run on the release branch.
    #[arg(long, default_value = "quality-validation.json", value_name = "PATH")]
    pub config: PathBuf,
    /// Compare directly against the last successful validation commit.
    #[arg(long, conflicts_with = "full", value_name = "REF")]
    pub base: Option<String>,
    /// Run every check (also the default without --base).
    #[arg(long)]
    pub full: bool,
    /// Number of fresh attempts per selected check. A failure always fails the run.
    #[arg(long,default_value="1",value_parser=clap::value_parser!(u8).range(1..=10))]
    pub repeat: u8,
    /// Label for compatible runner, toolchain and test settings.
    #[arg(long, value_name = "LABEL")]
    pub environment: String,
    /// New JSON file for test samples, suitable for quality ci flaky.
    #[arg(long, value_name = "PATH")]
    pub history: PathBuf,
    #[command(flatten)]
    pub execution: ExecutionOptions,
    #[arg(long, value_enum, default_value_t = CiOutputFormat::Pretty)]
    pub format: CiOutputFormat,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum DoctorFormat {
    Pretty,
    Agent,
    Editor,
    Json,
    Github,
}

#[test]
fn agent_instructions_use_valid_cli_examples() {
    use clap::error::ErrorKind;

    // Parse the actual Markdown examples without running repository commands.
    let guide = include_str!("../templates/agent-instructions.md");
    for example in guide.split('`').skip(1).step_by(2) {
        if !example.starts_with("quality ") {
            continue;
        }
        let command = example.replace("<command>", "check");
        if let Err(error) = Cli::try_parse_from(command.split_whitespace()) {
            assert!(
                matches!(
                    error.kind(),
                    ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
                ),
                "{example}: {error}"
            );
        }
    }
}
