//! `quality impact audit` replays recent first-parent commits through the current impact
//! policy, each against its first parent, with the same classification and selection as
//! `impact plan`. It only reads Git history: it never runs node commands, checks out or
//! fetches source or uses timing estimates in selection decisions.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read as _, Write as _};
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use super::{
    FullReason, ImpactConfig, PlanMode, SelectionReason, Selections, changed_paths_with,
    git_relative_path, load_config, matches_input, select_nodes,
};
use crate::cli::CiOutputFormat;
use crate::git::isolated_command;

/// The version of the `impact audit` JSON report.
const AUDIT_SCHEMA_VERSION: u8 = 1;
/// The most commits one audit replays.
pub(super) const MAX_COMMITS: usize = 500;
/// The most changed-path output read from Git for the whole audit.
const MAX_DIFF_BYTES: u64 = 64 * 1024 * 1024;
/// The largest shallow-boundary file read to tell shallow boundaries from root commits.
const MAX_SHALLOW_BYTES: u64 = 4 * 1024 * 1024;
/// The most entries each ranked list keeps; the rest are counted in `omitted`.
const MAX_LISTED: usize = 25;
/// The most full-run reasons kept for each replayed commit.
const MAX_COMMIT_REASONS: usize = 10;
/// The most sample paths shown for a rule or input.
const MAX_SAMPLES: usize = 5;
/// The most rules and inputs that receive feedback.
const MAX_FEEDBACK: usize = 10;

#[derive(Debug, Serialize)]
struct AuditReport {
    schema_version: u8,
    quality_version: &'static str,
    config_path: String,
    head: String,
    requested_commits: usize,
    shallow_repository: bool,
    summary: Summary,
    #[serde(skip_serializing_if = "Option::is_none")]
    estimate: Option<Estimate>,
    commits: Vec<CommitReplay>,
    trigger_rules: Listing<TriggerRule>,
    trigger_paths: Listing<TriggerPath>,
    nodes: Vec<NodeCounts>,
    broad_inputs: Listing<BroadInput>,
    feedback: Vec<Feedback>,
}

#[derive(Debug, Serialize)]
struct Listing<T> {
    /// Entries left out after the first [`MAX_LISTED`].
    omitted: usize,
    items: Vec<T>,
}

impl<T> Listing<T> {
    fn new(mut items: Vec<T>) -> Self {
        let omitted = items.len().saturating_sub(MAX_LISTED);
        items.truncate(MAX_LISTED);
        Self { omitted, items }
    }
}

#[derive(Debug, Default, Serialize)]
struct Summary {
    /// Replayed first-parent commits, newest first.
    commits: usize,
    /// Commits compared with their first parent.
    compared: usize,
    affected: usize,
    full: usize,
    /// Commits without a comparable parent; their plans select every node.
    history_unavailable: usize,
    merges: usize,
    nodes: usize,
    node_runs: usize,
    possible_node_runs: usize,
    /// Commits whose plan was full for at least one reason of each kind.
    full_by_cause: FullByCause,
}

#[derive(Debug, Default, Serialize)]
struct FullByCause {
    policy_changed: usize,
    global_input: usize,
    unclassified_input: usize,
    history_unavailable: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum History {
    /// Compared with its first parent.
    Compared,
    /// The first commit of the repository, which has no parent.
    Root,
    /// The parent is outside a shallow clone.
    ShallowBoundary,
    /// Git could not compare the commit with its parent, such as a missing object.
    ComparisonUnavailable,
}

#[derive(Debug, Serialize)]
struct CommitReplay {
    commit: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    parent: Option<String>,
    merge: bool,
    history: History,
    mode: PlanMode,
    changed_paths: usize,
    selected: Vec<String>,
    reasons: Vec<FullReason>,
    omitted_reasons: usize,
    /// What the commit's other changes select once its full-run triggers are left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    without_triggers: Option<WhatIf>,
}

#[derive(Debug, Serialize)]
struct WhatIf {
    co_occurring_paths: usize,
    mode: PlanMode,
    selected: usize,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
enum TriggerKind {
    PolicyChanged,
    GlobalInput,
    /// Grouped by the changed path's directory, the narrowest prefix to declare.
    UnclassifiedInput,
}

impl TriggerKind {
    fn label(self) -> &'static str {
        match self {
            Self::PolicyChanged => "policy",
            Self::GlobalInput => "global",
            Self::UnclassifiedInput => "unclassified",
        }
    }
}

type Rule = (TriggerKind, String);

#[derive(Debug, Serialize)]
struct TriggerRule {
    kind: TriggerKind,
    rule: String,
    /// Commits this rule made full.
    full_runs: usize,
    /// Of those, commits that changed nothing outside this rule.
    only_trigger_runs: usize,
    /// Of those, commits that also changed paths outside this rule.
    co_occurring_runs: usize,
    /// Commits in which this rule was the only full-run cause.
    sole_cause_runs: usize,
    /// Node runs the other changes of the sole-cause commits select anyway.
    co_occurring_node_runs: usize,
    /// Node runs of the sole-cause commits beyond those: an upper bound that a narrower
    /// declaration could avoid, depending on which nodes really read these paths.
    node_runs_at_stake: usize,
    distinct_paths: usize,
    sample_paths: Vec<String>,
}

#[derive(Debug, Serialize)]
struct TriggerPath {
    kind: TriggerKind,
    path: String,
    full_runs: usize,
    /// Commits in which this path was the only full-run trigger.
    sole_cause_runs: usize,
}

#[derive(Debug, Serialize)]
struct NodeCounts {
    id: String,
    always: bool,
    selected: usize,
    in_full: usize,
    in_affected: usize,
    /// Affected plans that selected the node for each kind of reason.
    by_input: usize,
    by_dependency: usize,
    by_prerequisite: usize,
}

#[derive(Debug, Serialize)]
struct BroadInput {
    /// A directory prefix that one or more nodes declare.
    input: String,
    nodes: Vec<String>,
    /// Compared commits that changed a path under the prefix.
    matched_commits: usize,
    /// Of those, affected commits whose only changes were under the prefix.
    only_input_runs: usize,
    /// Of those, affected commits that also changed paths elsewhere.
    co_occurring_runs: usize,
    /// Node runs in affected plans that only changes under the prefix selected.
    attributable_node_runs: usize,
    distinct_paths: usize,
    sample_paths: Vec<String>,
}

#[derive(Debug, Serialize)]
struct Feedback {
    kind: &'static str,
    subject: String,
    message: String,
}

#[derive(Default)]
struct RuleStats {
    full_runs: usize,
    only_trigger_runs: usize,
    sole_cause_runs: usize,
    co_occurring_node_runs: usize,
    paths: BTreeSet<String>,
}

#[derive(Default)]
struct PathStats {
    full_runs: usize,
    sole_cause_runs: usize,
}

#[derive(Default)]
struct InputStats {
    matched_commits: usize,
    only_input_runs: usize,
    co_occurring_runs: usize,
    attributable_node_runs: usize,
    paths: BTreeSet<String>,
}

#[derive(Default)]
struct NodeStats {
    selected: usize,
    in_full: usize,
    in_affected: usize,
    by_input: usize,
    by_dependency: usize,
    by_prerequisite: usize,
}

/// One first-parent commit and the paths it changed, when Git could compare it.
struct Replay {
    commit: String,
    parent: Option<String>,
    merge: bool,
    history: History,
    paths: Vec<String>,
}

/// Sum node durations across the replay. Parallel steps overlap in wall time.
#[derive(Debug, Serialize)]
struct Estimate {
    full_task_ms: u128,
    selected_task_ms: u128,
    skipped_task_ms: u128,
}

fn estimate(path: &Path, report: &AuditReport) -> Result<Estimate> {
    #[derive(Deserialize)]
    struct Sample {
        ok: bool,
        schema_version: u8,
        results: Vec<Measurement>,
    }
    #[derive(Deserialize)]
    struct Measurement {
        tool: String,
        duration_ms: u64,
        status: String,
        #[serde(default)]
        cached: bool,
    }
    let sample: Sample =
        super::read_json(path).context("expected JSON from impact run --full --format json")?;
    ensure!(
        sample.ok && sample.schema_version == crate::runner::OK_REPORT_SCHEMA_VERSION,
        "timings require a successful impact run report"
    );
    let mut measured = BTreeMap::new();
    for item in sample.results {
        ensure!(
            !item.cached
                && item.status == "passed"
                && measured
                    .insert(item.tool, u128::from(item.duration_ms))
                    .is_none(),
            "timings require one uncached pass for each node"
        );
    }
    let mut full_task_ms = 0;
    let mut selected_task_ms = 0;
    for node in &report.nodes {
        let duration = measured
            .remove(&node.id)
            .with_context(|| format!("missing timing for node `{}`", node.id))?;
        full_task_ms += duration * report.summary.commits as u128;
        selected_task_ms += duration * node.selected as u128;
    }
    ensure!(
        measured.is_empty(),
        "timings contain nodes outside the current policy"
    );
    Ok(Estimate {
        full_task_ms,
        selected_task_ms,
        skipped_task_ms: full_task_ms - selected_task_ms,
    })
}

pub(super) fn run(
    root: &Path,
    config: &Path,
    last: usize,
    timings: Option<&Path>,
    format: CiOutputFormat,
) -> Result<()> {
    ensure!(
        (1..=MAX_COMMITS).contains(&last),
        "--last must be between 1 and {MAX_COMMITS}"
    );
    let (config_path, config) = load_config(root, config)?;
    let mut report = audit(root, config_path, &config, last)?;
    if let Some(path) = timings {
        report.estimate = Some(estimate(&root.join(path), &report)?);
    }
    match format {
        CiOutputFormat::Json => println!("{}", serde_json::to_string_pretty(&report)?),
        CiOutputFormat::Pretty => print_report(&report),
    }
    Ok(())
}

/// Git that reads local objects only. A partial clone must not fetch missing history.
fn local_git(root: &Path) -> Command {
    let mut git = isolated_command(root);
    git.env("GIT_NO_LAZY_FETCH", "1");
    git
}

fn git_text(root: &Path, args: &[&str]) -> Result<String> {
    let output = local_git(root)
        .args(args)
        .stderr(Stdio::null())
        .output()
        .context("could not run Git")?;
    ensure!(output.status.success(), "Git command failed");
    Ok(String::from_utf8(output.stdout)
        .context("Git returned non-UTF-8 output")?
        .trim()
        .to_owned())
}

fn is_object_id(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Up to `last` first-parent commits from HEAD, newest first, with their parents.
fn first_parent_history(root: &Path, last: usize) -> Result<Vec<(String, Vec<String>)>> {
    let head = crate::git::resolve_revision(local_git(root), "HEAD")
        .context("impact audit needs a committed HEAD; commit at least once, then rerun it")?;
    let text = git_text(
        root,
        &[
            "rev-list",
            "--first-parent",
            "--parents",
            &format!("--max-count={last}"),
            &head,
            "--",
        ],
    )
    .context("could not read the first-parent history of HEAD")?;
    let mut commits = Vec::new();
    for line in text.lines() {
        let mut ids = line.split_ascii_whitespace();
        let commit = ids.next().context("Git returned an empty history line")?;
        let parents: Vec<String> = ids.map(str::to_owned).collect();
        ensure!(
            is_object_id(commit) && parents.iter().all(|parent| is_object_id(parent)),
            "Git returned an invalid commit identifier"
        );
        commits.push((commit.to_owned(), parents));
    }
    ensure!(
        commits.first().is_some_and(|(commit, _)| *commit == head),
        "Git returned history that does not start at HEAD"
    );
    Ok(commits)
}

/// Whether the repository is shallow and, when readable, its boundary commits.
fn shallow_boundaries(root: &Path) -> (bool, Option<BTreeSet<String>>) {
    if !git_text(root, &["rev-parse", "--is-shallow-repository"]).is_ok_and(|value| value == "true")
    {
        return (false, None);
    }
    let boundaries = git_text(root, &["rev-parse", "--git-path", "shallow"])
        .ok()
        .and_then(|path| {
            let path = root.join(path);
            let metadata = fs::metadata(&path).ok()?;
            (metadata.is_file() && metadata.len() <= MAX_SHALLOW_BYTES).then_some(())?;
            let text = fs::read_to_string(path).ok()?;
            Some(
                text.lines()
                    .map(str::trim)
                    .filter(|line| is_object_id(line))
                    .map(str::to_owned)
                    .collect(),
            )
        });
    (true, boundaries)
}

/// The paths each `(commit, parent)` pair changed, from a single `git diff-tree` that
/// reads the pairs from standard input. `None` when the output does not follow the
/// expected shape or Git fails, such as for a missing object; the caller then compares
/// the commits one by one.
fn batch_changed_paths(root: &Path, pairs: &[(&str, &str)]) -> Result<Option<Vec<Vec<String>>>> {
    if pairs.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let mut child = local_git(root)
        .args([
            "diff-tree",
            "--stdin",
            "--always",
            "-r",
            "-z",
            "--name-only",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--relative",
            "--",
            ".",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("could not run Git")?;
    let input: String = pairs
        .iter()
        .map(|(commit, parent)| format!("{commit} {parent}\n"))
        .collect();
    let mut stdin = child.stdin.take().context("could not open Git input")?;
    let mut stdout = child.stdout.take().context("could not read Git output")?;
    let mut bytes = Vec::new();
    // Write and read at once: either pipe can fill while Git works on the other.
    let (read, written) = std::thread::scope(|scope| {
        let writer = scope.spawn(move || stdin.write_all(input.as_bytes()));
        let read = (&mut stdout)
            .take(MAX_DIFF_BYTES + 1)
            .read_to_end(&mut bytes);
        if read.is_err() || bytes.len() as u64 > MAX_DIFF_BYTES {
            // Unblock a writer that waits on a Git process no longer read from.
            let _ = child.kill();
        }
        (read, writer.join().is_ok_and(|result| result.is_ok()))
    });
    drop(stdout);
    let status = child.wait().context("could not wait for Git")?;
    if bytes.len() as u64 > MAX_DIFF_BYTES {
        bail!(
            "the replayed commits change more than 64 MiB of paths; audit fewer commits with a smaller --last"
        );
    }
    if read.is_err() || !written || !status.success() {
        return Ok(None);
    }
    Ok(parse_batch(&bytes, pairs))
}

/// Each commit appears once as a header, because of `--always`, followed by its paths.
/// A header is recognized only as the next expected commit, so a path cannot shift the
/// sequence unless it spells that commit's full object ID.
fn parse_batch(bytes: &[u8], pairs: &[(&str, &str)]) -> Option<Vec<Vec<String>>> {
    let mut result: Vec<Vec<String>> = Vec::with_capacity(pairs.len());
    let headers: BTreeSet<&[u8]> = pairs.iter().map(|pair| pair.0.as_bytes()).collect();
    let mut current: Option<Vec<String>> = None;
    let mut next = 0;
    for token in bytes
        .split(|byte| *byte == 0)
        .filter(|token| !token.is_empty())
    {
        if pairs
            .get(next)
            .is_some_and(|(commit, _)| commit.as_bytes() == token)
        {
            result.extend(current.replace(Vec::new()));
            next += 1;
            continue;
        }
        // A path equal to a header makes the boundary ambiguous. Compare individually.
        if headers.contains(token) {
            return None;
        }
        current.as_mut()?.push(git_relative_path(token).ok()?);
    }
    result.extend(current);
    if result.len() != pairs.len() {
        return None;
    }
    for paths in &mut result {
        paths.sort();
        paths.dedup();
    }
    Some(result)
}

fn replays(root: &Path, last: usize) -> Result<(String, bool, Vec<Replay>)> {
    let history = first_parent_history(root, last)?;
    let (shallow, boundaries) = shallow_boundaries(root);
    let head = history[0].0.clone();
    let mut replays: Vec<Replay> = history
        .into_iter()
        .map(|(commit, parents)| {
            let state = if !parents.is_empty() {
                History::Compared
            } else if shallow
                && boundaries
                    .as_ref()
                    .is_none_or(|boundaries| boundaries.contains(&commit))
            {
                History::ShallowBoundary
            } else {
                History::Root
            };
            Replay {
                merge: parents.len() > 1,
                parent: parents.into_iter().next(),
                commit,
                history: state,
                paths: Vec::new(),
            }
        })
        .collect();
    let pairs: Vec<(&str, &str)> = replays
        .iter()
        .filter_map(|replay| Some((replay.commit.as_str(), replay.parent.as_deref()?)))
        .collect();
    let batch = batch_changed_paths(root, &pairs)?;
    let mut batch = batch.map(Vec::into_iter);
    for replay in &mut replays {
        let Some(parent) = replay.parent.clone() else {
            continue;
        };
        let paths = batch
            .as_mut()
            .and_then(Iterator::next)
            .map(Ok)
            .unwrap_or_else(|| changed_paths_with(local_git(root), &parent, &replay.commit));
        match paths {
            Ok(paths) => replay.paths = paths,
            Err(_) => replay.history = History::ComparisonUnavailable,
        }
    }
    Ok((head, shallow, replays))
}

/// The directory to declare for a path no node declares, or the root file itself.
fn unclassified_rule(path: &str) -> String {
    path.rsplit_once('/')
        .map_or_else(|| path.to_owned(), |(directory, _)| format!("{directory}/"))
}

/// The full-run rules behind each triggering path of a plan.
fn trigger_rules(
    config: &ImpactConfig,
    config_path: &str,
    reasons: &BTreeSet<FullReason>,
) -> BTreeMap<String, BTreeSet<Rule>> {
    let mut rules: BTreeMap<String, BTreeSet<Rule>> = BTreeMap::new();
    for reason in reasons {
        match reason {
            FullReason::PolicyChanged => {
                rules
                    .entry(config_path.to_owned())
                    .or_default()
                    .insert((TriggerKind::PolicyChanged, config_path.to_owned()));
            }
            FullReason::GlobalInput { path } => {
                let entry = rules.entry(path.clone()).or_default();
                for input in config
                    .global_inputs
                    .iter()
                    .filter(|input| matches_input(input, path))
                {
                    entry.insert((TriggerKind::GlobalInput, input.clone()));
                }
            }
            FullReason::UnclassifiedInput { path } => {
                rules
                    .entry(path.clone())
                    .or_default()
                    .insert((TriggerKind::UnclassifiedInput, unclassified_rule(path)));
            }
            _ => {}
        }
    }
    rules
}

fn without(paths: &[String], removed: &BTreeSet<&str>) -> Vec<String> {
    paths
        .iter()
        .filter(|path| !removed.contains(path.as_str()))
        .cloned()
        .collect()
}

#[derive(Default)]
struct Totals {
    rules: BTreeMap<Rule, RuleStats>,
    paths: BTreeMap<(TriggerKind, String), PathStats>,
    inputs: BTreeMap<String, InputStats>,
    nodes: BTreeMap<String, NodeStats>,
}

fn audit(
    root: &Path,
    config_path: String,
    config: &ImpactConfig,
    last: usize,
) -> Result<AuditReport> {
    let (head, shallow, replays) = replays(root, last)?;
    let node_count = config.nodes.len();
    let prefix_inputs: BTreeMap<&str, Vec<&str>> =
        config
            .nodes
            .iter()
            .fold(BTreeMap::new(), |mut inputs, (id, node)| {
                for input in node.inputs.iter().filter(|input| input.ends_with('/')) {
                    inputs
                        .entry(input.as_str())
                        .or_insert_with(Vec::new)
                        .push(id.as_str());
                }
                inputs
            });
    let mut summary = Summary {
        commits: replays.len(),
        nodes: node_count,
        possible_node_runs: replays.len() * node_count,
        ..Summary::default()
    };
    let mut totals = Totals::default();
    let mut commits = Vec::with_capacity(replays.len());
    for replay in &replays {
        let initial = match replay.history {
            History::Compared => BTreeSet::new(),
            History::Root | History::ShallowBoundary => {
                BTreeSet::from([FullReason::BaseUnavailable])
            }
            History::ComparisonUnavailable => BTreeSet::from([FullReason::ComparisonUnavailable]),
        };
        let (mode, reasons, selections) =
            select_nodes(config, &config_path, &replay.paths, initial);
        summary.merges += usize::from(replay.merge);
        summary.node_runs += selections.len();
        if replay.history == History::Compared {
            summary.compared += 1;
        } else {
            summary.history_unavailable += 1;
            summary.full_by_cause.history_unavailable += 1;
        }
        match mode {
            PlanMode::Affected => summary.affected += 1,
            PlanMode::Full => summary.full += 1,
        }
        count_nodes(&mut totals.nodes, mode, &selections);
        let mut without_triggers = None;
        if replay.history == History::Compared {
            let triggers = trigger_rules(config, &config_path, &reasons);
            let kinds: BTreeSet<TriggerKind> =
                triggers.values().flatten().map(|(kind, _)| *kind).collect();
            summary.full_by_cause.policy_changed +=
                usize::from(kinds.contains(&TriggerKind::PolicyChanged));
            summary.full_by_cause.global_input +=
                usize::from(kinds.contains(&TriggerKind::GlobalInput));
            summary.full_by_cause.unclassified_input +=
                usize::from(kinds.contains(&TriggerKind::UnclassifiedInput));
            if !triggers.is_empty() {
                without_triggers = Some(record_triggers(
                    &mut totals,
                    config,
                    &config_path,
                    &replay.paths,
                    &triggers,
                ));
            }
            record_inputs(
                &mut totals.inputs,
                config,
                &config_path,
                &prefix_inputs,
                &replay.paths,
                mode,
                &selections,
            );
        }
        let omitted_reasons = reasons.len().saturating_sub(MAX_COMMIT_REASONS);
        commits.push(CommitReplay {
            commit: replay.commit.clone(),
            parent: replay.parent.clone(),
            merge: replay.merge,
            history: replay.history,
            mode,
            changed_paths: replay.paths.len(),
            selected: selections.into_keys().collect(),
            reasons: reasons.into_iter().take(MAX_COMMIT_REASONS).collect(),
            omitted_reasons,
            without_triggers,
        });
    }
    let trigger_rules = ranked_rules(totals.rules, node_count);
    let trigger_paths = ranked_paths(totals.paths);
    let broad_inputs = ranked_inputs(totals.inputs, &prefix_inputs);
    let nodes = node_counts(config, totals.nodes);
    let feedback = feedback(&summary, &trigger_rules, &broad_inputs, shallow);
    Ok(AuditReport {
        schema_version: AUDIT_SCHEMA_VERSION,
        quality_version: env!("CARGO_PKG_VERSION"),
        config_path,
        head,
        requested_commits: last,
        shallow_repository: shallow,
        summary,
        estimate: None,
        commits,
        trigger_rules: Listing::new(trigger_rules),
        trigger_paths: Listing::new(trigger_paths),
        nodes,
        broad_inputs: Listing::new(broad_inputs),
        feedback,
    })
}

fn count_nodes(nodes: &mut BTreeMap<String, NodeStats>, mode: PlanMode, selections: &Selections) {
    for (id, reasons) in selections {
        let stats = nodes.entry(id.clone()).or_default();
        stats.selected += 1;
        match mode {
            PlanMode::Full => stats.in_full += 1,
            PlanMode::Affected => {
                stats.in_affected += 1;
                let has =
                    |pick: fn(&SelectionReason) -> bool| usize::from(reasons.iter().any(pick));
                stats.by_input += has(|reason| matches!(reason, SelectionReason::Input { .. }));
                stats.by_dependency +=
                    has(|reason| matches!(reason, SelectionReason::Dependent { .. }));
                stats.by_prerequisite +=
                    has(|reason| matches!(reason, SelectionReason::Prerequisite { .. }));
            }
        }
    }
}

/// Records a full plan's triggers and returns what its other changes select alone.
fn record_triggers(
    totals: &mut Totals,
    config: &ImpactConfig,
    config_path: &str,
    paths: &[String],
    triggers: &BTreeMap<String, BTreeSet<Rule>>,
) -> WhatIf {
    let mut rule_paths: BTreeMap<&Rule, BTreeSet<&str>> = BTreeMap::new();
    for (path, rules) in triggers {
        for rule in rules {
            rule_paths.entry(rule).or_default().insert(path.as_str());
            let stats = totals.paths.entry((rule.0, path.clone())).or_default();
            stats.full_runs += 1;
            stats.sole_cause_runs += usize::from(triggers.len() == 1);
        }
    }
    let sole = rule_paths.len() == 1;
    for (rule, matched) in &rule_paths {
        let stats = totals.rules.entry((*rule).clone()).or_default();
        stats.full_runs += 1;
        stats.only_trigger_runs += usize::from(matched.len() == paths.len());
        stats
            .paths
            .extend(matched.iter().map(|path| (*path).to_owned()));
        if sole {
            stats.sole_cause_runs += 1;
            let (mode, _, selections) = select_nodes(
                config,
                config_path,
                &without(paths, matched),
                BTreeSet::new(),
            );
            stats.co_occurring_node_runs += match mode {
                PlanMode::Affected => selections.len(),
                PlanMode::Full => config.nodes.len(),
            };
        }
    }
    let triggered: BTreeSet<&str> = triggers.keys().map(String::as_str).collect();
    let remaining = without(paths, &triggered);
    let (mode, _, selections) = select_nodes(config, config_path, &remaining, BTreeSet::new());
    WhatIf {
        co_occurring_paths: remaining.len(),
        mode,
        selected: selections.len(),
    }
}

/// Records how often each declared directory prefix matched, and in affected plans, how
/// many node runs only its changes selected.
fn record_inputs(
    inputs: &mut BTreeMap<String, InputStats>,
    config: &ImpactConfig,
    config_path: &str,
    prefix_inputs: &BTreeMap<&str, Vec<&str>>,
    paths: &[String],
    mode: PlanMode,
    selections: &Selections,
) {
    for input in prefix_inputs.keys() {
        let matched: BTreeSet<&str> = paths
            .iter()
            .map(String::as_str)
            .filter(|path| matches_input(input, path))
            .collect();
        if matched.is_empty() {
            continue;
        }
        let stats = inputs.entry((*input).to_owned()).or_default();
        stats.matched_commits += 1;
        stats
            .paths
            .extend(matched.iter().map(|path| (*path).to_owned()));
        if mode != PlanMode::Affected {
            continue;
        }
        if matched.len() == paths.len() {
            stats.only_input_runs += 1;
        } else {
            stats.co_occurring_runs += 1;
        }
        let (_, _, remaining) = select_nodes(
            config,
            config_path,
            &without(paths, &matched),
            BTreeSet::new(),
        );
        stats.attributable_node_runs += selections
            .keys()
            .filter(|id| !remaining.contains_key(*id))
            .count();
    }
}

fn samples(paths: &BTreeSet<String>) -> Vec<String> {
    paths.iter().take(MAX_SAMPLES).cloned().collect()
}

fn ranked_rules(rules: BTreeMap<Rule, RuleStats>, node_count: usize) -> Vec<TriggerRule> {
    let mut ranked: Vec<TriggerRule> = rules
        .into_iter()
        .map(|((kind, rule), stats)| {
            let sole_node_runs = stats.sole_cause_runs * node_count;
            TriggerRule {
                kind,
                rule,
                full_runs: stats.full_runs,
                only_trigger_runs: stats.only_trigger_runs,
                co_occurring_runs: stats.full_runs - stats.only_trigger_runs,
                sole_cause_runs: stats.sole_cause_runs,
                co_occurring_node_runs: stats.co_occurring_node_runs,
                node_runs_at_stake: sole_node_runs.saturating_sub(stats.co_occurring_node_runs),
                distinct_paths: stats.paths.len(),
                sample_paths: samples(&stats.paths),
            }
        })
        .collect();
    ranked.sort_by(|left, right| {
        right
            .node_runs_at_stake
            .cmp(&left.node_runs_at_stake)
            .then(right.full_runs.cmp(&left.full_runs))
            .then(left.kind.cmp(&right.kind))
            .then(left.rule.cmp(&right.rule))
    });
    ranked
}

fn ranked_paths(paths: BTreeMap<(TriggerKind, String), PathStats>) -> Vec<TriggerPath> {
    let mut ranked: Vec<TriggerPath> = paths
        .into_iter()
        .map(|((kind, path), stats)| TriggerPath {
            kind,
            path,
            full_runs: stats.full_runs,
            sole_cause_runs: stats.sole_cause_runs,
        })
        .collect();
    ranked.sort_by(|left, right| {
        right
            .full_runs
            .cmp(&left.full_runs)
            .then(right.sole_cause_runs.cmp(&left.sole_cause_runs))
            .then(left.kind.cmp(&right.kind))
            .then(left.path.cmp(&right.path))
    });
    ranked
}

fn ranked_inputs(
    inputs: BTreeMap<String, InputStats>,
    prefix_inputs: &BTreeMap<&str, Vec<&str>>,
) -> Vec<BroadInput> {
    let mut ranked: Vec<BroadInput> = inputs
        .into_iter()
        .map(|(input, stats)| BroadInput {
            nodes: prefix_inputs
                .get(input.as_str())
                .map(|nodes| nodes.iter().map(|id| (*id).to_owned()).collect())
                .unwrap_or_default(),
            input,
            matched_commits: stats.matched_commits,
            only_input_runs: stats.only_input_runs,
            co_occurring_runs: stats.co_occurring_runs,
            attributable_node_runs: stats.attributable_node_runs,
            distinct_paths: stats.paths.len(),
            sample_paths: samples(&stats.paths),
        })
        .collect();
    ranked.sort_by(|left, right| {
        right
            .attributable_node_runs
            .cmp(&left.attributable_node_runs)
            .then(right.matched_commits.cmp(&left.matched_commits))
            .then(right.distinct_paths.cmp(&left.distinct_paths))
            .then(left.input.cmp(&right.input))
    });
    ranked
}

fn node_counts(config: &ImpactConfig, mut stats: BTreeMap<String, NodeStats>) -> Vec<NodeCounts> {
    let mut counts: Vec<NodeCounts> = config
        .nodes
        .iter()
        .map(|(id, node)| {
            let stats = stats.remove(id).unwrap_or_default();
            NodeCounts {
                id: id.clone(),
                always: node.always,
                selected: stats.selected,
                in_full: stats.in_full,
                in_affected: stats.in_affected,
                by_input: stats.by_input,
                by_dependency: stats.by_dependency,
                by_prerequisite: stats.by_prerequisite,
            }
        })
        .collect();
    counts.sort_by(|left, right| {
        right
            .selected
            .cmp(&left.selected)
            .then(right.in_affected.cmp(&left.in_affected))
            .then(left.id.cmp(&right.id))
    });
    counts
}

/// Where to look next. Every suggestion narrows or declares what a check reads; none
/// removes a check, skips a node, or ignores a path that a check may read.
fn feedback(
    summary: &Summary,
    rules: &[TriggerRule],
    inputs: &[BroadInput],
    shallow: bool,
) -> Vec<Feedback> {
    let mut feedback = Vec::new();
    if summary.history_unavailable > 0 {
        let hint = if shallow {
            "fetch more history, such as `git fetch --deepen`, for a complete audit"
        } else {
            "these plans run every node by design because no base can be compared"
        };
        feedback.push(Feedback {
            kind: "history",
            subject: "history".to_owned(),
            message: format!(
                "{} had no comparable parent. For this history, {hint}.",
                crate::term::plural(summary.history_unavailable, "replayed commit")
            ),
        });
    }
    for rule in rules.iter().take(MAX_FEEDBACK) {
        let mut message = match rule.kind {
            TriggerKind::PolicyChanged => format!(
                "Changes to the policy file `{}` selected every node in {}.",
                rule.rule,
                crate::term::plural(rule.full_runs, "commit")
            ),
            TriggerKind::GlobalInput => format!(
                "Global input `{}` selected every node in {}. Verify which nodes read it before narrowing its scope.",
                rule.rule,
                crate::term::plural(rule.full_runs, "commit")
            ),
            TriggerKind::UnclassifiedInput => format!(
                "No node declares {} under `{}`, so {} selected every node. Declare each consumer. Use ignored_inputs only for files that no check reads.",
                crate::term::plural(rule.distinct_paths, "changed path"),
                rule.rule,
                crate::term::plural(rule.full_runs, "commit")
            ),
        };
        if rule.kind != TriggerKind::PolicyChanged {
            if rule.sole_cause_runs > 0 {
                message.push_str(&format!(
                    " It was the only cause in {}, with up to {} beyond what their other changes select.",
                    crate::term::plural(rule.sole_cause_runs, "commit"),
                    crate::term::plural(rule.node_runs_at_stake, "node run")
                ));
            }
            if rule.only_trigger_runs > 0 {
                message.push_str(&format!(
                    " {} changed nothing else.",
                    crate::term::plural(rule.only_trigger_runs, "commit")
                ));
            }
        }
        feedback.push(Feedback {
            kind: match rule.kind {
                TriggerKind::PolicyChanged => "policy_changed",
                TriggerKind::GlobalInput => "global_input",
                TriggerKind::UnclassifiedInput => "unclassified_input",
            },
            subject: rule.rule.clone(),
            message,
        });
    }
    for input in inputs
        .iter()
        .filter(|input| input.attributable_node_runs > 0 && input.distinct_paths > 1)
        .take(MAX_FEEDBACK)
    {
        feedback.push(Feedback {
            kind: "broad_input",
            subject: input.input.clone(),
            message: format!(
                "Changes under `{}` alone selected {} for {} across {}. Check whether {} reads every file under it before narrowing the prefix.",
                input.input,
                crate::term::plural(input.attributable_node_runs, "node run"),
                input.nodes.join(", "),
                crate::term::plural(input.distinct_paths, "distinct path"),
                if input.nodes.len() == 1 { "the node" } else { "each node" }
            ),
        });
    }
    if feedback.is_empty() {
        feedback.push(Feedback {
            kind: "none",
            subject: String::new(),
            message:
                "No replayed commit selected every node because of a global or unclassified input."
                    .to_owned(),
        });
    }
    feedback
}

/// Shows a Git path on one line, quoting it when it holds control characters.
fn shown(path: &str) -> String {
    if path.chars().any(char::is_control) {
        format!("{path:?}")
    } else {
        path.to_owned()
    }
}

fn short(commit: &str) -> &str {
    commit.get(..12).unwrap_or(commit)
}

fn print_report(report: &AuditReport) {
    let summary = &report.summary;
    println!(
        "Impact audit: {} from {} with {}",
        crate::term::plural(summary.commits, "first-parent commit"),
        short(&report.head),
        report.config_path
    );
    println!(
        "The current policy is applied to each first-parent change. Node commands are not executed."
    );
    println!();
    println!(
        "Plans: {} affected, {} full ({} without comparable history, {} merges)",
        summary.affected, summary.full, summary.history_unavailable, summary.merges
    );
    println!(
        "Node runs: {} of {} possible",
        summary.node_runs, summary.possible_node_runs
    );
    if let Some(estimate) = &report.estimate {
        println!("Estimated task time across commits (parallel tasks overlap)");
        println!(
            "  {} ms selected of {} ms for all nodes, {} ms skipped",
            estimate.selected_task_ms, estimate.full_task_ms, estimate.skipped_task_ms
        );
    }
    if !report.trigger_rules.items.is_empty() {
        println!();
        println!("Full-run trigger rules:");
        for rule in report.trigger_rules.items.iter().take(MAX_FEEDBACK) {
            println!(
                "  {:<12} {}  {} full, {} sole cause, {} nothing else changed, up to {} at stake",
                rule.kind.label(),
                shown(&rule.rule),
                rule.full_runs,
                rule.sole_cause_runs,
                rule.only_trigger_runs,
                crate::term::plural(rule.node_runs_at_stake, "node run")
            );
        }
    }
    if !report.trigger_paths.items.is_empty() {
        println!();
        println!("Top trigger paths:");
        for path in report.trigger_paths.items.iter().take(MAX_FEEDBACK) {
            println!(
                "  {:<12} {}  {} full, {} sole cause",
                path.kind.label(),
                shown(&path.path),
                path.full_runs,
                path.sole_cause_runs
            );
        }
    }
    println!();
    println!("Node selections:");
    let width = report
        .nodes
        .iter()
        .map(|node| crate::term::visible_width(&node.id))
        .max()
        .unwrap_or(0);
    for node in &report.nodes {
        println!(
            "  {}  {} selected ({} full, {} affected: {} input, {} dependency, {} prerequisite{})",
            crate::term::pad(&node.id, width),
            node.selected,
            node.in_full,
            node.in_affected,
            node.by_input,
            node.by_dependency,
            node.by_prerequisite,
            if node.always { ", always" } else { "" }
        );
    }
    if !report.broad_inputs.items.is_empty() {
        println!();
        println!("Broad inputs:");
        for input in report.broad_inputs.items.iter().take(MAX_FEEDBACK) {
            println!(
                "  {} ({})  {} matched, {} only, {} co-occurring, {} attributable, {}",
                shown(&input.input),
                input.nodes.join(", "),
                input.matched_commits,
                input.only_input_runs,
                input.co_occurring_runs,
                crate::term::plural(input.attributable_node_runs, "node run"),
                crate::term::plural(input.distinct_paths, "distinct path")
            );
        }
    }
    println!();
    println!("Feedback:");
    for item in &report.feedback {
        println!("  - {}", shown(&item.message));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batches_follow_the_expected_commit_sequence() {
        let first = "a".repeat(40);
        let second = "b".repeat(40);
        let pairs = [(first.as_str(), "c"), (second.as_str(), "d")];
        let output = format!("{first}\0src/b.rs\0src/a.rs\0{second}\0");
        assert_eq!(
            parse_batch(output.as_bytes(), &pairs),
            Some(vec![
                vec!["src/a.rs".to_owned(), "src/b.rs".to_owned()],
                Vec::new()
            ])
        );
        // A missing header or a path before the first header falls back to single diffs.
        assert_eq!(
            parse_batch(format!("{first}\0x\0").as_bytes(), &pairs),
            None
        );
        assert_eq!(parse_batch(b"x\0", &pairs), None);
        assert_eq!(
            parse_batch(
                format!("{first}\0{second}\0x\0{second}\0").as_bytes(),
                &pairs
            ),
            None
        );
        assert_eq!(
            parse_batch(format!("{first}\0../x\0{second}\0").as_bytes(), &pairs),
            None
        );
    }

    #[test]
    fn unclassified_paths_group_by_directory() {
        assert_eq!(unclassified_rule("scripts/ci/run.sh"), "scripts/ci/");
        assert_eq!(unclassified_rule("README.md"), "README.md");
    }
}
