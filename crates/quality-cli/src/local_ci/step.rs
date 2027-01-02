//! Running one hook step and keeping the end of its output.

use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Instant;

use super::{LocalCiStatus, LocalCiStepResult, pre_push};
use crate::capture::{OutputReader, Retain};
use crate::config::HookStepConfig;
use crate::diagnostics::{self, Diagnostic, StreamCapture, ToolOutput};

/// What a step keeps of the variables with which Git tells a hook where its repository is.
/// In a linked worktree, Git sets `GIT_DIR`, which would follow a step's Git commands into
/// other directories: `git init` in a test fixture would mark the repository of the hook bare.
/// So a step finds the repository from its own directory, as in CI. A commit from a temporary
/// index, such as `git commit -a` or `git commit <paths>`, is the exception: the step keeps
/// `GIT_INDEX_FILE` as Git gave it, so it sees what the commit will contain.
pub(super) struct HookRepository {
    temporary_index: Option<OsString>,
}

impl HookRepository {
    pub(super) fn from_environment(root: &Path) -> Self {
        Self::new(root, std::env::var_os("GIT_INDEX_FILE"))
    }

    fn new(root: &Path, index: Option<OsString>) -> Self {
        // Every Git command that a step runs in the work tree resolves a relative index from
        // its top, like Git. In another repository, a relative path names a file of that
        // repository, so the step gets the value unchanged.
        Self {
            temporary_index: crate::git::temporary_index(root, index).map(|index| index.value),
        }
    }

    fn apply(&self, command: &mut Command) {
        for variable in crate::git::REPOSITORY_VARIABLES {
            command.env_remove(variable);
        }
        if let Some(index) = &self.temporary_index {
            command.env("GIT_INDEX_FILE", index);
        }
    }
}

/// What a step's process takes from the hook: Git's push input, and what it keeps of the
/// variables that locate the repository of the hook.
pub(super) struct StepEnvironment {
    pub(super) input: pre_push::HookInput,
    pub(super) repository: HookRepository,
}

/// Git sets these for one event, including a fresh timestamp on each commit attempt.
/// Keep them out of both the source check process and its declared-input cache key.
pub(super) const EVENT_VARIABLES: [&str; 5] = [
    crate::hooks::HOOK_VARIABLE,
    "GIT_AUTHOR_DATE",
    "GIT_AUTHOR_EMAIL",
    "GIT_AUTHOR_NAME",
    "GIT_EDITOR",
];

pub(super) fn execute_step(
    root: &Path,
    hook_name: &str,
    number: usize,
    step: &HookStepConfig,
    hook_args: &[OsString],
    max_output_bytes: usize,
    environment: &StepEnvironment,
) -> LocalCiStepResult {
    let started = Instant::now();
    let directory = step
        .working_directory
        .as_ref()
        .map_or_else(|| root.to_path_buf(), |path| root.join(path));
    let passed_args = if step.pass_hook_args { hook_args } else { &[] };
    let display = command_display(step, &[]);
    let requires_hook_args = step.pass_hook_args && !hook_args.is_empty();
    // A managed hook may have selected an explicitly named executable outside PATH.
    // A nested Quality step should use it too, without exposing its siblings to PATH.
    let program = if step.command == Path::new("quality")
        && std::env::var_os(crate::hooks::HOOK_VARIABLE).is_some()
        && std::env::var_os(crate::pin_resolver::BINARY_VARIABLE).is_some()
    {
        std::env::current_exe().unwrap_or_else(|_| step.command.clone())
    } else {
        step.command.clone()
    };
    let mut command = Command::new(program);
    command
        .args(&step.args)
        .args(passed_args)
        .current_dir(&directory)
        .env("NO_COLOR", "1")
        .envs(&step.env)
        .env("QUALITY_LOCAL_CI", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    environment.repository.apply(&mut command);
    if !step.inputs.is_empty() && super::reuse::reusable_tool(root, step).is_some() {
        for variable in EVENT_VARIABLES {
            command.env_remove(variable);
        }
    }

    match environment
        .input
        .configure(root, &mut command)
        .and_then(|()| command.spawn())
        .and_then(|child| read_output(child, max_output_bytes))
    {
        Ok((mut child, stdout, stderr)) => {
            let status = child.wait();
            let stdout = collect_output(stdout);
            let stderr = collect_output(stderr);
            let (output, output_truncated) =
                combine_limited_output(&stdout, &stderr, max_output_bytes);
            match status {
                Ok(status)
                    if status.success()
                        && step.parser != crate::config::DiagnosticParser::PawlJson =>
                {
                    LocalCiStepResult {
                        number,
                        name: step_name(step),
                        status: LocalCiStatus::Passed,
                        duration_ms: started.elapsed().as_millis(),
                        command: display,
                        working_directory: relative_working_directory(step),
                        exit_code: status.code(),
                        output,
                        output_truncated,
                        diagnostics: Vec::new(),
                        failure: None,
                        rerun: None,
                    }
                }
                Ok(status) => {
                    let name = step_name(step);
                    let stdout_text =
                        String::from_utf8_lossy(retained_tail(&stdout, stdout.bytes.len()));
                    let stderr_text =
                        String::from_utf8_lossy(retained_tail(&stderr, stderr.bytes.len()));
                    let parsed = diagnostics::parse_output(
                        step.parser,
                        &name,
                        root,
                        &directory,
                        &ToolOutput {
                            stdout: &stdout_text,
                            stdout_capture: stdout.completeness(max_output_bytes),
                            stderr: &stderr_text,
                            combined: &output,
                        },
                        status.code(),
                    );
                    let passed = status.success() && !parsed.unreadable;
                    LocalCiStepResult {
                        number,
                        name,
                        status: if passed {
                            LocalCiStatus::Passed
                        } else {
                            LocalCiStatus::Failed
                        },
                        duration_ms: started.elapsed().as_millis(),
                        command: display,
                        working_directory: relative_working_directory(step),
                        exit_code: status.code(),
                        output,
                        output_truncated,
                        diagnostics: parsed.diagnostics,
                        failure: (!passed).then(|| match status.code() {
                            Some(0) => "could not read the check report".to_owned(),
                            Some(code) => format!("command exited with code {code}"),
                            None => "command terminated by a signal".to_owned(),
                        }),
                        rerun: (!passed)
                            .then(|| rerun_command(hook_name, number, requires_hook_args)),
                    }
                }
                Err(error) => failed_step(
                    number,
                    step,
                    hook_name,
                    display,
                    started,
                    error,
                    requires_hook_args,
                ),
            }
        }
        Err(error) => failed_step(
            number,
            step,
            hook_name,
            display,
            started,
            error,
            requires_hook_args,
        ),
    }
}

fn failed_step(
    number: usize,
    step: &HookStepConfig,
    hook_name: &str,
    command: String,
    started: Instant,
    error: io::Error,
    requires_hook_args: bool,
) -> LocalCiStepResult {
    LocalCiStepResult {
        number,
        name: step_name(step),
        status: LocalCiStatus::Failed,
        duration_ms: started.elapsed().as_millis(),
        command,
        working_directory: relative_working_directory(step),
        exit_code: None,
        output: String::new(),
        output_truncated: false,
        diagnostics: vec![Diagnostic {
            tool: step_name(step),
            path: None,
            line: None,
            column: None,
            severity: "error".to_owned(),
            message: format!("could not run command: {error}"),
            rule: None,
        }],
        failure: Some(format!("could not run command: {error}")),
        rerun: Some(rerun_command(hook_name, number, requires_hook_args)),
    }
}

pub(super) fn skipped_step(
    number: usize,
    step: &HookStepConfig,
    hook_name: &str,
    requires_hook_args: bool,
) -> LocalCiStepResult {
    LocalCiStepResult {
        number,
        name: step_name(step),
        status: LocalCiStatus::Skipped,
        duration_ms: 0,
        command: command_display(step, &[]),
        working_directory: relative_working_directory(step),
        exit_code: None,
        output: String::new(),
        output_truncated: false,
        diagnostics: Vec::new(),
        failure: None,
        rerun: Some(rerun_command(hook_name, number, requires_hook_args)),
    }
}

/// A step served by a pass recorded earlier for the same commit, refs and push.
pub(super) fn reused_step(
    number: usize,
    step: &HookStepConfig,
    hook_name: &str,
    age_ms: u128,
) -> LocalCiStepResult {
    LocalCiStepResult {
        number,
        name: step_name(step),
        status: LocalCiStatus::Passed,
        duration_ms: 0,
        command: command_display(step, &[]),
        working_directory: relative_working_directory(step),
        exit_code: None,
        output: format!(
            "Reused the pass recorded {}s ago for {}. Set a new {} to run every step again, or run only this one with `{}`.\n",
            age_ms / 1000,
            if step.inputs.is_empty() {
                "this clean commit, its refs and push input"
            } else if hook_name == "pre-push" {
                "the same declared inputs in a clean checkout"
            } else {
                // A pre-commit pass holds staged changes; only unstaged ones decline.
                "the same declared inputs with nothing unstaged"
            },
            crate::cache::SALT_VARIABLE,
            rerun_command(hook_name, number, step.pass_hook_args)
        ),
        output_truncated: false,
        diagnostics: Vec::new(),
        failure: None,
        rerun: None,
    }
}

fn rerun_command(hook_name: &str, number: usize, requires_hook_args: bool) -> String {
    let suffix = if requires_hook_args {
        " -- <git-hook-args>"
    } else {
        ""
    };
    format!("quality ci local --hook {hook_name} --step {number}{suffix}")
}

fn relative_working_directory(step: &HookStepConfig) -> Option<String> {
    step.working_directory
        .as_ref()
        .map(|path| path.display().to_string())
}

pub(super) fn step_name(step: &HookStepConfig) -> String {
    step.name
        .clone()
        .unwrap_or_else(|| command_display(step, &[]))
}

pub(super) fn command_display(step: &HookStepConfig, hook_args: &[OsString]) -> String {
    std::iter::once(step.command.as_os_str())
        .chain(step.args.iter().map(OsStr::new))
        .chain(hook_args.iter().map(OsString::as_os_str))
        .map(display_argument)
        .collect::<Vec<_>>()
        .join(" ")
}

fn display_argument(argument: &OsStr) -> String {
    let text = argument.to_string_lossy();
    if !text.is_empty()
        && text
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "-._/:=@".contains(character))
    {
        text.into_owned()
    } else {
        format!("'{}'", text.replace('\'', "'\"'\"'"))
    }
}

/// The most recent bytes of one stream. A ring buffer discards the oldest
/// bytes in place, so retaining a large tail never shifts the whole capture.
#[derive(Clone, Default)]
struct TailCapture {
    tail: VecDeque<u8>,
    dropped: bool,
    starts_mid_line: bool,
    unfinished: bool,
}

impl Retain for TailCapture {
    fn push(&mut self, bytes: &[u8], limit: usize) {
        let retained = &bytes[bytes.len().saturating_sub(limit)..];
        let excess = (self.tail.len() + retained.len()).saturating_sub(limit);
        let last_dropped = if retained.len() < bytes.len() {
            Some(bytes[bytes.len() - retained.len() - 1])
        } else {
            excess
                .checked_sub(1)
                .and_then(|index| self.tail.get(index).copied())
        };
        if let Some(byte) = last_dropped {
            self.dropped = true;
            self.starts_mid_line = byte != b'\n';
        }
        self.tail.drain(..excess);
        self.tail.extend(retained);
    }

    fn mark_unfinished(&mut self) {
        self.unfinished = true;
    }
}

/// A collected stream. `dropped` means earlier bytes were discarded, and
/// `starts_mid_line` that the first retained line is therefore partial;
/// `unfinished` means later output may be missing because reading failed or
/// the stream stayed open.
#[derive(Default)]
struct CapturedOutput {
    bytes: Vec<u8>,
    dropped: bool,
    starts_mid_line: bool,
    unfinished: bool,
}

impl CapturedOutput {
    fn truncated(&self) -> bool {
        self.dropped || self.unfinished
    }

    fn completeness(&self, limit: usize) -> StreamCapture {
        if self.dropped {
            StreamCapture::Truncated(limit)
        } else if self.unfinished {
            StreamCapture::Unfinished
        } else {
            StreamCapture::Complete
        }
    }
}

type Reader = OutputReader<TailCapture>;

/// Starts reading both streams. An unread pipe can block the child, so it is stopped when
/// that fails.
fn read_output(
    mut child: Child,
    limit: usize,
) -> io::Result<(Child, Option<Reader>, Option<Reader>)> {
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let readers = stdout
        .map(|stream| Reader::spawn(stream, limit))
        .transpose()
        .and_then(|stdout| {
            let stderr = stderr
                .map(|stream| Reader::spawn(stream, limit))
                .transpose()?;
            Ok((stdout, stderr))
        });
    match readers {
        Ok((stdout, stderr)) => Ok((child, stdout, stderr)),
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(error)
        }
    }
}

fn collect_output(reader: Option<Reader>) -> CapturedOutput {
    let captured = reader.map(Reader::collect).unwrap_or_default();
    CapturedOutput {
        bytes: Vec::from(captured.tail),
        dropped: captured.dropped,
        starts_mid_line: captured.starts_mid_line,
        unfinished: captured.unfinished,
    }
}

/// Keeps the tail of both streams, reserving up to half of the limit for
/// standard error, and joins them without merging their boundary lines.
fn combine_limited_output(
    stdout: &CapturedOutput,
    stderr: &CapturedOutput,
    limit: usize,
) -> (String, bool) {
    let stderr_target = if stderr.bytes.is_empty() {
        0
    } else {
        limit.div_ceil(2)
    };
    let mut stderr_keep = stderr.bytes.len().min(stderr_target);
    let stdout_keep = stdout.bytes.len().min(limit.saturating_sub(stderr_keep));
    stderr_keep += stderr
        .bytes
        .len()
        .saturating_sub(stderr_keep)
        .min(limit.saturating_sub(stdout_keep + stderr_keep));
    (
        diagnostics::join_streams(
            retained_tail(stdout, stdout_keep),
            retained_tail(stderr, stderr_keep),
        ),
        stdout.truncated()
            || stderr.truncated()
            || stdout_keep < stdout.bytes.len()
            || stderr_keep < stderr.bytes.len(),
    )
}

/// The last `keep` bytes of a stream. When the tail starts inside a line, that
/// partial line is dropped so its suffix cannot be parsed as a different path.
fn retained_tail(captured: &CapturedOutput, keep: usize) -> &[u8] {
    let start = captured.bytes.len() - keep;
    let tail = &captured.bytes[start..];
    let starts_mid_line = match start.checked_sub(1) {
        Some(previous) => captured.bytes[previous] != b'\n',
        None => captured.starts_mid_line,
    };
    if !starts_mid_line {
        return tail;
    }
    match tail.iter().position(|byte| *byte == b'\n') {
        Some(newline) if newline + 1 < tail.len() => &tail[newline + 1..],
        _ => tail,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn kept_index(root: &Path, index: &str) -> Option<OsString> {
        HookRepository::new(root, Some(OsString::from(index))).temporary_index
    }

    #[test]
    fn steps_keep_only_an_index_other_than_the_usual_one() {
        let temp = tempfile::tempdir().unwrap();
        let init = crate::git::output(temp.path(), &["init", "--quiet"]).unwrap();
        assert!(init.status.success());

        assert_eq!(kept_index(temp.path(), ".git/index"), None);
        assert_eq!(
            kept_index(temp.path(), ".git/next-index-1.lock"),
            Some(OsString::from(".git/next-index-1.lock"))
        );
    }

    #[test]
    fn steps_resolve_the_index_from_the_top_of_the_work_tree() {
        let temp = tempfile::tempdir().unwrap();
        let init = crate::git::output(temp.path(), &["init", "--quiet"]).unwrap();
        assert!(init.status.success());
        let subdirectory = temp.path().join("sub");
        std::fs::create_dir(&subdirectory).unwrap();

        assert_eq!(kept_index(&subdirectory, ".git/index"), None);
        assert_eq!(
            kept_index(&subdirectory, ".git/next-index-1.lock"),
            Some(OsString::from(".git/next-index-1.lock"))
        );
    }

    #[test]
    fn steps_drop_the_index_when_git_cannot_name_the_usual_one() {
        let temp = tempfile::tempdir().unwrap();
        let missing = temp.path().join("not-a-repository");

        assert_eq!(kept_index(&missing, ".git/next-index-1.lock"), None);
    }

    fn captured(bytes: &[u8], dropped_mid_line: bool) -> CapturedOutput {
        CapturedOutput {
            bytes: bytes.to_vec(),
            dropped: dropped_mid_line,
            starts_mid_line: dropped_mid_line,
            unfinished: false,
        }
    }

    #[test]
    fn bounded_output_keeps_the_failure_tail_and_reserves_stderr() {
        let (output, truncated) = combine_limited_output(
            &captured(b"verbose stdout that ends with OUT_TAIL", true),
            &captured(b"diagnostic context and FINAL_ERROR", true),
            24,
        );

        assert!(truncated);
        assert!(output.contains("FINAL_ERROR"));
        assert!(output.contains("OUT_TAIL"));
        assert!(!output.contains("verbose stdout"));
        assert!(
            output.contains("OUT_TAIL\n"),
            "streams stay on separate lines: {output:?}"
        );
    }

    #[test]
    fn bounded_output_drops_partial_leading_lines() {
        let (output, truncated) = combine_limited_output(
            &captured(b"rst.ts:1:1: error: cut\nsrc/b.ts:2:1: error: kept\n", true),
            &CapturedOutput::default(),
            1024,
        );
        assert!(truncated);
        assert_eq!(output, "src/b.ts:2:1: error: kept\n");

        // A single partial line is still better context than nothing.
        let (output, _) =
            combine_limited_output(&captured(b"l-rule)\n", true), &CapturedOutput::default(), 8);
        assert_eq!(output, "l-rule)\n");

        // Complete streams are never trimmed.
        let (output, truncated) = combine_limited_output(
            &captured(b"first\nsecond\n", false),
            &captured(b"error\n", false),
            1024,
        );
        assert!(!truncated);
        assert_eq!(output, "first\nsecond\nerror\n");
    }

    /// Yields a long stream in tiny reads, like a chatty command writing lines.
    struct ChunkedReader {
        remaining: usize,
        chunk: usize,
        next: u8,
    }

    impl Read for ChunkedReader {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            let count = self.remaining.min(self.chunk).min(buffer.len());
            for byte in &mut buffer[..count] {
                *byte = self.next;
                self.next = self.next.wrapping_add(1);
            }
            self.remaining -= count;
            Ok(count)
        }
    }

    #[test]
    fn output_capture_retains_the_exact_tail_across_many_small_reads() {
        let total = 300_007;
        let limit = 4_096;
        let read = |remaining, chunk| {
            let reader = ChunkedReader {
                remaining,
                chunk,
                next: 0,
            };
            Reader::spawn(reader, limit).unwrap().collect()
        };

        let captured: TailCapture = read(total, 7);
        assert!(captured.dropped);
        assert!(!captured.unfinished);
        let expected = (total - limit..total)
            .map(|index| (index % 256) as u8)
            .collect::<Vec<_>>();
        assert_eq!(Vec::from(captured.tail), expected);

        let captured = read(limit, 9_000);
        assert!(!captured.dropped, "output exactly at the limit is complete");
        assert_eq!(captured.tail.len(), limit);
    }

    #[test]
    fn output_capture_keeps_only_the_tail_of_an_oversized_read() {
        let mut capture = TailCapture::default();
        capture.push(b"0123", 6);
        capture.push(b"long-suffix", 6);
        assert!(capture.dropped);
        assert!(capture.starts_mid_line);
        assert_eq!(Vec::from(capture.tail), b"suffix");
    }

    #[test]
    fn whole_lines_survive_a_cut_on_a_line_boundary() {
        let mut capture = TailCapture::default();
        capture.push(b"src/a.ts:1:1: error: old\n", 64);
        capture.push(b"src/b.ts:2:1: error: kept\n", 26);
        assert!(capture.dropped);
        assert!(!capture.starts_mid_line);
        let stream = CapturedOutput {
            bytes: Vec::from(capture.tail),
            dropped: true,
            starts_mid_line: false,
            unfinished: false,
        };
        let (output, truncated) = combine_limited_output(&stream, &CapturedOutput::default(), 64);
        assert!(truncated);
        assert_eq!(output, "src/b.ts:2:1: error: kept\n");

        // A cut made while combining also keeps a line that starts at the cut.
        let (output, _) = combine_limited_output(
            &captured(b"first\nsecond\n", false),
            &CapturedOutput::default(),
            7,
        );
        assert_eq!(output, "second\n");
    }

    #[test]
    fn rerun_marks_required_git_hook_arguments_without_persisting_them() {
        assert_eq!(
            rerun_command("commit-msg", 1, true),
            "quality ci local --hook commit-msg --step 1 -- <git-hook-args>"
        );
    }

    #[test]
    fn rendered_arguments_preserve_literal_shell_semantics() {
        assert_eq!(display_argument(OsStr::new("$TOKEN")), "'$TOKEN'");
        assert_eq!(display_argument(OsStr::new("")), "''");
        assert_eq!(display_argument(OsStr::new("it's")), "'it'\"'\"'s'");
        assert_eq!(display_argument(OsStr::new("pnpm")), "pnpm");
    }
}
