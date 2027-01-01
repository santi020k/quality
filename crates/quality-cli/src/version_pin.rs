use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::{ArgMatches, CommandFactory};

use crate::cli::Cli;
use crate::pin_resolver::{self, Resolution};
use crate::release::Version;

const VERSION_FILE: &str = ".quality-version";

/// How a newer binary treats an older pin.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Leniency {
    /// A newer release of the same major version runs with a warning.
    SameMajor,
    /// Any newer release runs with a warning. Hooks use this, so that a merge or the
    /// commit that updates the pin is not blocked by the pin it replaces.
    AnyNewer,
}

/// How a command path is judged against the pin, or `None` for a command that runs under any
/// pin or needs no project: migration guidance and deployment audits must work before a project
/// moves its pin, and a removed deploy migration must never reach an older release that still
/// writes. `instructions` needs a project only with `--write`. Parsed and unparsed invocations
/// both ask this, so they cannot drift apart.
fn policy(path: &[&str], write: bool) -> Option<Leniency> {
    match path {
        ["stack" | "migrate" | "completions" | "help", ..]
        | ["deploy", "audit" | "migrate", ..] => None,
        ["instructions", ..] if !write => None,
        // A hook must not block the merge or the commit that moves the pin forward.
        ["hooks", "run", ..] => Some(Leniency::AnyNewer),
        _ => Some(Leniency::SameMajor),
    }
}

/// The policy for arguments that clap parsed.
pub fn parsed_policy(matches: &ArgMatches) -> Option<Leniency> {
    let mut path = Vec::new();
    let mut leaf = matches;
    while let Some((name, next)) = leaf.subcommand() {
        path.push(name);
        leaf = next;
    }
    let write = matches!(leaf.try_get_one::<bool>("write"), Ok(Some(true)));
    policy(&path, write)
}

/// What raw arguments say before clap has parsed them.
#[derive(Debug, Default, PartialEq)]
struct Invocation {
    root: Option<PathBuf>,
    /// The known subcommand names, as clap would route them.
    path: Vec<String>,
    /// Whether any word outside a flag could name a command, known or not.
    command: bool,
    write: bool,
}

impl Invocation {
    /// Reads `arguments` along Quality's command tree without knowing every flag. `--root` counts
    /// in either spelling and position. A word right after a flag may be that flag's value, so it
    /// is skipped when it names no subcommand. Any other such word ends the path, so an argument
    /// never names a command. Nothing after `--` belongs to Quality. `--write` counts only as the
    /// bare flag that Quality accepts. Words are classified by their ASCII markers, so a flag or
    /// root that is not Unicode is still read as one.
    fn scan(arguments: &[OsString]) -> Self {
        let mut tree = Cli::command();
        tree.build();
        let mut invocation = Self::default();
        let mut level = Some(&tree);
        let mut after_flag = false;
        let mut words = arguments.iter().skip(1);
        while let Some(word) = words.next() {
            // ASCII bytes stand only for themselves in the platform encoding, even on Windows.
            let bytes = word.as_encoded_bytes();
            match bytes {
                b"--" => break,
                b"--root" => invocation.root = words.next().map(PathBuf::from),
                _ if bytes.starts_with(ROOT_ASSIGNMENT.as_bytes()) => {
                    invocation.root = Some(assigned_root(word));
                }
                [b'-', _, ..] => {
                    invocation.write |= bytes == b"--write";
                    after_flag = !bytes.contains(&b'=');
                    continue;
                }
                _ => {
                    invocation.command = true;
                    match level.and_then(|level| level.find_subcommand(word)) {
                        Some(command) => {
                            invocation.path.push(command.get_name().to_owned());
                            level = Some(command);
                        }
                        None if after_flag => {}
                        None => level = None,
                    }
                }
            }
            after_flag = false;
        }
        invocation
    }

    /// Without any word that could name a command, the parse error stands alone, as it always
    /// has. A word that names no known command is judged like any project command.
    fn policy(&self) -> Option<Leniency> {
        if !self.command {
            return None;
        }
        let path: Vec<&str> = self.path.iter().map(String::as_str).collect();
        policy(&path, self.write)
    }
}

const ROOT_ASSIGNMENT: &str = "--root=";

/// The native path after `--root=` in `word`, which starts with it.
#[cfg(unix)]
fn assigned_root(word: &OsStr) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    PathBuf::from(OsStr::from_bytes(&word.as_bytes()[ROOT_ASSIGNMENT.len()..]))
}

/// The native path after `--root=` in `word`, which starts with it. Each ASCII character of the
/// prefix is one UTF-16 unit.
#[cfg(windows)]
fn assigned_root(word: &OsStr) -> PathBuf {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    let wide: Vec<u16> = word.encode_wide().skip(ROOT_ASSIGNMENT.len()).collect();
    PathBuf::from(OsString::from_wide(&wide))
}

/// Without native access, a path that is not Unicode keeps its replacement characters, so it
/// names no existing folder and the pin is not consulted from the current folder instead.
#[cfg(not(any(unix, windows)))]
fn assigned_root(word: &OsStr) -> PathBuf {
    PathBuf::from(&word.to_string_lossy()[ROOT_ASSIGNMENT.len()..])
}

/// Checks the running binary against `.quality-version`. When they differ, the exact pinned
/// release runs instead if [`pin_resolver`] finds a trusted one: this process is replaced and
/// this function does not return. Otherwise the pin is judged as before.
pub fn enforce(root: &Path, leniency: Leniency) -> Result<()> {
    if let Some(warning) = judge(root, leniency)? {
        eprintln!("warning: {warning}");
    }
    Ok(())
}

/// Runs when this binary cannot parse `arguments`, before the parse error is shown. A command
/// that the pin governs gets the same treatment as a parsed one: the exact pinned release, which
/// may know the command or flag, replaces this process when it is found. Otherwise the result is
/// what follows the parse error: a warning for an accepted older pin, or the refusal, invalid pin
/// or resolution setting that a parsed command would report. `None` keeps the parse error alone,
/// as for arguments that name no command at all.
pub fn judge_unparsed(arguments: &[OsString]) -> Result<Option<String>> {
    let invocation = Invocation::scan(arguments);
    let Some(leniency) = invocation.policy() else {
        return Ok(None);
    };
    // A root that does not exist is reported by the parse error or by a corrected invocation.
    let root = invocation.root.or_else(|| std::env::current_dir().ok());
    match root.and_then(|root| root.canonicalize().ok()) {
        Some(root) => judge(&root, leniency),
        None => Ok(None),
    }
}

/// `Ok(None)` without a pin or when it matches, a warning when an older pin is accepted, and an
/// error for an invalid pin or setting and for a refusal, which lists what resolution rejected
/// and how to install or keep the pinned release. A trusted pinned release replaces this process.
fn judge(root: &Path, leniency: Leniency) -> Result<Option<String>> {
    let actual = env!("CARGO_PKG_VERSION");
    let Some((required, pinned)) = read(root)? else {
        return Ok(None);
    };
    if required == actual {
        return Ok(None);
    }
    let settings = pin_resolver::Settings::from_environment()?;
    let notes = match pin_resolver::resolve(root, &required, &settings)? {
        Resolution::Delegate(candidate) => {
            match pin_resolver::delegate(root, &required, &candidate)? {}
        }
        Resolution::Unavailable(notes) => listed(&notes),
    };
    match compare(&required, pinned, actual, leniency) {
        Ok(warning) => Ok(warning.map(|warning| format!("{warning}{notes}"))),
        Err(message) => {
            let guidance = settings
                .home
                .map(|home| cache_guidance(&home, &required))
                .unwrap_or_default();
            anyhow::bail!("{message}{notes}{guidance}")
        }
    }
}

/// What resolution found and refused, one line each.
fn listed(notes: &[String]) -> String {
    let mut list = String::new();
    for note in notes {
        list.push_str("\n  - ");
        list.push_str(note);
    }
    list
}

/// Returns a warning when an older pin is accepted.
#[cfg(test)]
fn check(root: &Path, actual: &str, leniency: Leniency) -> Result<Option<String>> {
    match read(root)? {
        Some((required, pinned)) => {
            compare(&required, pinned, actual, leniency).map_err(anyhow::Error::msg)
        }
        None => Ok(None),
    }
}

/// The validated pin, or `None` when the project has no `.quality-version`.
pub(crate) fn read(root: &Path) -> Result<Option<(String, Version)>> {
    let path = root.join(VERSION_FILE);
    if !path.is_file() {
        return Ok(None);
    }
    let required =
        fs::read_to_string(&path).with_context(|| format!("could not read {}", path.display()))?;
    let required = required
        .strip_prefix('\u{feff}')
        .unwrap_or(&required)
        .trim();
    if required.is_empty() {
        anyhow::bail!("{VERSION_FILE} is empty; write a version such as `2.0.0`");
    }
    let pinned = Version::parse(required).map_err(|error| {
        let correction = corrected_pin(required)
            .map(|fixed| format!("\nWrite `{fixed}` instead: {}", pin_command(&fixed)))
            .unwrap_or_default();
        anyhow::anyhow!(
            "invalid version `{required}` in {VERSION_FILE}: {error}\n\
             Use MAJOR.MINOR.PATCH without a v prefix or leading zeros (for example, 5.0.0 or 5.0.0-rc.1).{correction}"
        )
    })?;
    Ok(Some((required.to_owned(), pinned)))
}

/// Suggest a valid pin only when removing a version prefix or leading zeros is enough.
/// Preserve alphanumeric identifiers and build metadata exactly.
fn corrected_pin(text: &str) -> Option<String> {
    fn trimmed(identifier: &str) -> &str {
        if identifier.is_empty() || !identifier.bytes().all(|byte| byte.is_ascii_digit()) {
            return identifier;
        }
        match identifier.trim_start_matches('0') {
            "" => "0",
            number => number,
        }
    }
    fn joined(part: &str) -> String {
        part.split('.').map(trimmed).collect::<Vec<_>>().join(".")
    }
    let unprefixed = text.strip_prefix(['v', 'V']).unwrap_or(text);
    let (rest, build) = match unprefixed.split_once('+') {
        Some((rest, build)) => (rest, Some(build)),
        None => (unprefixed, None),
    };
    let (core, pre) = match rest.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (rest, None),
    };
    let mut candidate = joined(core);
    if let Some(pre) = pre {
        candidate.push('-');
        candidate.push_str(&joined(pre));
    }
    if let Some(build) = build {
        // Build metadata may keep leading zeros, so it is copied unchanged.
        candidate.push('+');
        candidate.push_str(build);
    }
    (candidate != text && Version::parse(&candidate).is_ok()).then_some(candidate)
}

/// Judges a pin against the running version: `Ok(None)` when they match, a warning when an older
/// pin is accepted, and the refusal with recovery guidance otherwise.
fn compare(
    required: &str,
    mut pinned: Version,
    actual: &str,
    leniency: Leniency,
) -> Result<Option<String>, String> {
    if required == actual {
        return Ok(None);
    }
    let mut running = Version::parse(actual)
        .map_err(|error| format!("the running quality version `{actual}` is invalid: {error}"))?;
    // Build metadata matters for an exact pin but cannot make a release newer.
    running.build = None;
    pinned.build = None;
    let newer = !running.is_prerelease() && running > pinned;
    let same_major = running.major == pinned.major;
    if newer && (same_major || leniency == Leniency::AnyNewer) {
        return Ok(Some(format!(
            "this project pins quality {required} in {VERSION_FILE}, and quality {actual} is running; update the pin when the project is ready: {}",
            pin_command(actual)
        )));
    }
    let mut message = format!(
        "this project requires quality {required} from {VERSION_FILE}, but quality {actual} is running\n{}",
        install_guidance(required)
    );
    if newer {
        message.push_str(&format!(
            "\nOr move the project to quality {actual}: {}",
            pin_command(actual)
        ));
    }
    Err(message)
}

/// How to keep the pinned release beside others, where Quality selects it without a download.
#[cfg(not(windows))]
fn cache_guidance(home: &Path, required: &str) -> String {
    let folder = pin_resolver::cache_folder(home, required);
    let quoted = folder.to_string_lossy().replace('\'', r"'\''");
    format!(
        "\nOr keep quality {required} for pinned projects only, which Quality then runs automatically:\n\
         curl --proto '=https' --tlsv1.2 -fsSL https://raw.githubusercontent.com/santi020k/quality/v{required}/install.sh | QUALITY_INSTALL_DIR='{quoted}' sh -s -- santi020k/quality v{required}"
    )
}

#[cfg(windows)]
fn cache_guidance(home: &Path, required: &str) -> String {
    format!(
        "\nOr keep quality {required} for pinned projects only, which Quality then runs automatically: verify the archive the same way and extract quality.exe into {}",
        pin_resolver::cache_folder(home, required).display()
    )
}

pub(crate) fn pin_command(version: &str) -> String {
    format!("printf '%s\\n' {version} > {VERSION_FILE}")
}

#[cfg(not(windows))]
fn install_guidance(required: &str) -> String {
    format!(
        "Install the required checksum-verified release:\n\
         curl --proto '=https' --tlsv1.2 -fsSL https://raw.githubusercontent.com/santi020k/quality/v{required}/install.sh | sh -s -- santi020k/quality v{required}"
    )
}

#[cfg(windows)]
fn install_guidance(required: &str) -> String {
    format!(
        "Download the Windows archive and its SHA-256 file from the quality v{required} release, verify the checksum, and replace the active quality.exe:\n\
         https://github.com/santi020k/quality/releases/tag/v{required}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_a_matching_version_and_an_absent_pin() {
        let temporary = tempfile::tempdir().unwrap();
        let strict = Leniency::SameMajor;
        assert!(check(temporary.path(), "1.2.0", strict).unwrap().is_none());
        fs::write(temporary.path().join(VERSION_FILE), "\u{feff}2.0.0\r\n").unwrap();
        assert!(check(temporary.path(), "2.0.0", strict).unwrap().is_none());
        fs::write(temporary.path().join(VERSION_FILE), "1.2.0\n").unwrap();
        assert!(check(temporary.path(), "1.2.0", strict).unwrap().is_none());
    }

    #[test]
    fn rejects_mismatched_and_invalid_versions_with_recovery_guidance() {
        let temporary = tempfile::tempdir().unwrap();
        fs::write(temporary.path().join(VERSION_FILE), "1.3.0\n").unwrap();
        let mismatch = check(temporary.path(), "1.2.0", Leniency::AnyNewer)
            .unwrap_err()
            .to_string();
        assert!(mismatch.contains("requires quality 1.3.0"));
        assert!(mismatch.contains("v1.3.0"));
        assert!(!mismatch.contains("Or move"));

        fs::write(temporary.path().join(VERSION_FILE), "v1.3.0\n").unwrap();
        assert!(check(temporary.path(), "1.2.0", Leniency::SameMajor).is_err());

        fs::write(
            temporary.path().join(VERSION_FILE),
            "1.3.0-beta.1+build.4\n",
        )
        .unwrap();
        assert!(
            check(
                temporary.path(),
                "1.3.0-beta.1+build.4",
                Leniency::SameMajor
            )
            .unwrap()
            .is_none()
        );
    }

    #[test]
    fn a_newer_release_warns_within_its_major_and_hooks_accept_any_newer_one() {
        let temporary = tempfile::tempdir().unwrap();
        fs::write(temporary.path().join(VERSION_FILE), "4.0.1\n").unwrap();
        let warning = check(temporary.path(), "4.1.0", Leniency::SameMajor)
            .unwrap()
            .unwrap();
        assert!(warning.contains("pins quality 4.0.1"));
        assert!(warning.contains("printf '%s\\n' 4.1.0 > .quality-version"));

        fs::write(temporary.path().join(VERSION_FILE), "3.5.0\n").unwrap();
        let refused = check(temporary.path(), "4.1.0", Leniency::SameMajor)
            .unwrap_err()
            .to_string();
        assert!(refused.contains("requires quality 3.5.0"));
        assert!(refused.contains("Or move the project to quality 4.1.0"));
        assert!(
            check(temporary.path(), "4.1.0", Leniency::AnyNewer)
                .unwrap()
                .is_some()
        );

        // A prerelease of the next version is not a release of it.
        fs::write(temporary.path().join(VERSION_FILE), "4.1.0\n").unwrap();
        assert!(check(temporary.path(), "4.1.0-rc.1", Leniency::AnyNewer).is_err());
        fs::write(temporary.path().join(VERSION_FILE), "4.1.0-rc.1\n").unwrap();
        assert!(
            check(temporary.path(), "4.1.0", Leniency::SameMajor)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn an_invalid_pin_is_refused_before_any_resolution() {
        let temporary = tempfile::tempdir().unwrap();
        fs::write(temporary.path().join(VERSION_FILE), "../4.0.0\n").unwrap();
        let error = read(temporary.path()).unwrap_err().to_string();
        assert!(error.contains("invalid version"), "{error}");
        fs::write(temporary.path().join(VERSION_FILE), " \n").unwrap();
        assert!(read(temporary.path()).is_err());
        fs::remove_file(temporary.path().join(VERSION_FILE)).unwrap();
        assert_eq!(read(temporary.path()).unwrap(), None);
    }

    fn words<S: AsRef<str>>(text: &[S]) -> Vec<OsString> {
        std::iter::once("quality")
            .chain(text.iter().map(AsRef::as_ref))
            .map(OsString::from)
            .collect()
    }

    fn scanned<S: AsRef<str>>(text: &[S]) -> Invocation {
        Invocation::scan(&words(text))
    }

    fn path(text: &[&str]) -> Vec<String> {
        text.iter().map(|&name| name.to_owned()).collect()
    }

    /// Every command path in the tree, except the generated `help` trees.
    fn command_paths(command: &clap::Command, prefix: &[String], paths: &mut Vec<Vec<String>>) {
        for subcommand in command.get_subcommands() {
            let mut path = prefix.to_vec();
            path.push(subcommand.get_name().to_owned());
            if subcommand.get_name() != "help" {
                command_paths(subcommand, &path, paths);
            }
            paths.push(path);
        }
    }

    #[test]
    fn scans_the_root_and_command_path_from_raw_arguments() {
        let root = |text: &[&str]| scanned(text).root;
        assert_eq!(
            root(&["--root", "/p", "new-command", "--new-flag"]),
            Some(PathBuf::from("/p"))
        );
        assert_eq!(
            root(&["ci", "history", "--root=/q"]),
            Some(PathBuf::from("/q"))
        );
        assert_eq!(
            scanned(&["--", "--root", "/p", "stack"]),
            Invocation::default()
        );

        let routed = |text: &[&str]| scanned(text).path;
        assert_eq!(
            routed(&["--new-flag", "value", "deploy", "migrate"]),
            path(&["deploy", "migrate"])
        );
        assert_eq!(
            routed(&["deploy", "--new-flag", "value", "migrate"]),
            path(&["deploy", "migrate"])
        );
        assert_eq!(routed(&["--new-flag=value", "check"]), path(&["check"]));
        // An unknown word ends the path, so an argument never names a command.
        assert!(routed(&["--new-flag", "new-command"]).is_empty());
        assert!(routed(&["--new-flag", "value", "new-command", "stack"]).is_empty());
        assert!(routed(&["--new-flag=value", "new-command", "stack"]).is_empty());
        assert!(routed(&["new-command", "stack"]).is_empty());
        assert!(routed(&["new-command", "--", "stack"]).is_empty());
        assert_eq!(routed(&["ci", "stack", "migrate"]), path(&["ci"]));
        assert_eq!(routed(&["hooks", "run", "stack"]), path(&["hooks", "run"]));

        assert!(scanned(&["instructions", "--write"]).write);
        assert!(!scanned(&["instructions", "--", "--write"]).write);
        // Quality accepts only the bare flag, so an assignment is not a write.
        assert!(!scanned(&["instructions", "--write=true"]).write);
    }

    #[test]
    fn every_command_path_is_read_as_clap_routes_it() {
        let mut tree = Cli::command();
        tree.build();
        let mut paths = Vec::new();
        command_paths(&tree, &[], &mut paths);
        // The commands that the policy names still exist, so a rename cannot exempt nothing.
        for named in [
            &["stack"][..],
            &["migrate"],
            &["completions"],
            &["help"],
            &["instructions"],
            &["deploy", "audit"],
            &["deploy", "migrate"],
            &["hooks", "run"],
        ] {
            assert!(paths.contains(&path(named)), "{named:?} is not a command");
        }
        for expected in &paths {
            let mut trailing = expected.clone();
            trailing.extend([
                "--flag-from-the-future".to_owned(),
                "--root".to_owned(),
                "/p".to_owned(),
            ]);
            let invocation = scanned(&trailing);
            assert_eq!(&invocation.path, expected);
            assert_eq!(invocation.root, Some(PathBuf::from("/p")));

            // An unknown flag and its possible value, before the command or between a parent
            // and its subcommand, change nothing.
            for split in 0..expected.len() {
                let mut between = expected[..split].to_vec();
                between.extend(["--flag-from-the-future".to_owned(), "value".to_owned()]);
                between.extend(expected[split..].iter().cloned());
                assert_eq!(&scanned(&between).path, expected, "{between:?}");
            }
        }
    }

    #[test]
    fn parsed_and_unparsed_invocations_share_one_policy() {
        use Leniency::{AnyNewer, SameMajor};
        for (text, expected) in [
            (&["stack", "check"][..], None),
            (&["migrate", "--write"][..], None),
            (&["deploy", "audit"][..], None),
            (&["deploy", "migrate", "--write"][..], None),
            (&["completions", "bash"][..], None),
            (&["instructions"][..], None),
            (&["instructions", "--write"][..], Some(SameMajor)),
            (&["hooks", "run", "pre-commit"][..], Some(AnyNewer)),
            (&["ci", "history"][..], Some(SameMajor)),
            (&["check"][..], Some(SameMajor)),
        ] {
            let matches = Cli::command().try_get_matches_from(words(text)).unwrap();
            assert_eq!(parsed_policy(&matches), expected, "{text:?}");
            assert_eq!(scanned(text).policy(), expected, "{text:?}");
            // A flag this binary does not know changes neither the command nor its policy.
            let mut unknown = text.to_vec();
            unknown.push("--flag-from-the-future");
            assert_eq!(scanned(&unknown).policy(), expected, "{unknown:?}");
        }
        assert_eq!(scanned(&["instructions", "--write=true"]).policy(), None);
        // An unknown command is judged like any project command, even after an unknown flag that
        // might take it as a value.
        for text in [
            &["new-command"][..],
            &["--new-flag", "new-command"],
            &["--new-flag", "value", "new-command", "stack"],
            &["deploy", "new-subcommand"],
            &["deploy", "--new-flag", "value", "new-subcommand"],
        ] {
            assert_eq!(scanned(text).policy(), Some(SameMajor), "{text:?}");
        }
        // Without a word that could name a command, the parse error stands alone.
        for text in [
            &["--new-flag"][..],
            &[],
            &["--root"],
            &["--root", "/p"],
            &["--root=/p", "--new-flag"],
            &["--", "--"],
            &["--", "check"],
        ] {
            assert_eq!(scanned(text).policy(), None, "{text:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn scans_arguments_that_are_not_unicode() {
        use std::os::unix::ffi::OsStringExt;
        fn raw(parts: &[&[u8]]) -> Invocation {
            let mut arguments = vec![OsString::from("quality")];
            arguments.extend(parts.iter().map(|part| OsString::from_vec(part.to_vec())));
            Invocation::scan(&arguments)
        }
        // The root keeps its native bytes in either spelling.
        let root = Some(PathBuf::from(OsString::from_vec(b"pr\xff".to_vec())));
        for invocation in [
            raw(&[b"--root=pr\xff", b"new-command"]),
            raw(&[b"--root", b"pr\xff", b"new-command"]),
        ] {
            assert_eq!(invocation.root, root);
            assert_eq!(invocation.policy(), Some(Leniency::SameMajor));
        }
        assert_eq!(raw(&[b"--root=pr\xff"]).policy(), None);
        // A flag stays a flag whatever its value, so it names no command and keeps exemptions.
        assert_eq!(raw(&[b"--x=\xff"]).policy(), None);
        let exempt = raw(&[b"--x=\xff", b"deploy", b"migrate", b"--write"]);
        assert_eq!(exempt.path, path(&["deploy", "migrate"]));
        assert_eq!(exempt.policy(), None);
        assert_eq!(raw(&[b"--x\xff", b"\xff", b"stack"]).policy(), None);
        // A word that is not Unicode and follows no flag could name a command.
        assert_eq!(
            raw(&[b"\xff", b"stack"]).policy(),
            Some(Leniency::SameMajor)
        );
    }

    #[test]
    fn refusals_list_what_resolution_rejected() {
        assert_eq!(listed(&[]), "");
        let notes = ["first".to_owned(), "second".to_owned()];
        assert_eq!(listed(&notes), "\n  - first\n  - second");
    }

    #[cfg(not(windows))]
    #[test]
    fn cache_guidance_installs_into_the_quoted_version_folder() {
        let guidance = cache_guidance(Path::new("/home/o'neil/quality"), "4.2.0");
        assert!(
            guidance.contains("QUALITY_INSTALL_DIR='/home/o'\\''neil/quality/versions/4.2.0'"),
            "{guidance}"
        );
        assert!(guidance.contains("santi020k/quality v4.2.0"), "{guidance}");
    }

    #[test]
    fn rejects_invalid_pins_even_for_hooks() {
        let temporary = tempfile::tempdir().unwrap();
        for pin in [
            "04.0.0",
            "5.0.0-rc.01",
            "4.18446744073709551616.0",
            "v5.0.0",
        ] {
            fs::write(temporary.path().join(VERSION_FILE), pin).unwrap();
            let error = check(temporary.path(), "5.0.0", Leniency::AnyNewer)
                .unwrap_err()
                .to_string();
            assert!(
                error.contains(&format!("invalid version `{pin}` in {VERSION_FILE}")),
                "{error}"
            );
            assert!(error.contains("MAJOR.MINOR.PATCH"));
        }

        fs::write(temporary.path().join(VERSION_FILE), "05.0.0-rc.01\n").unwrap();
        let error = check(temporary.path(), "5.0.0", Leniency::AnyNewer)
            .unwrap_err()
            .to_string();
        assert!(error.contains("Write `5.0.0-rc.1` instead"), "{error}");
        assert!(error.contains("printf '%s\\n' 5.0.0-rc.1 > .quality-version"));
        fs::write(temporary.path().join(VERSION_FILE), "../4.0.0\n").unwrap();
        let error = read(temporary.path()).unwrap_err().to_string();
        assert!(!error.contains("instead"), "{error}");
    }

    #[test]
    fn corrects_only_prefixes_and_leading_zeros() {
        let fixed = corrected_pin;
        assert_eq!(fixed("05.0.0-rc.01").as_deref(), Some("5.0.0-rc.1"));
        assert_eq!(fixed("v5.0.0").as_deref(), Some("5.0.0"));
        assert_eq!(fixed("V5.00.010").as_deref(), Some("5.0.10"));
        assert_eq!(fixed("00.0.0").as_deref(), Some("0.0.0"));
        // Alphanumeric identifiers and build metadata keep their zeros.
        assert_eq!(
            fixed("5.0.0-rc-01.02+007").as_deref(),
            Some("5.0.0-rc-01.2+007")
        );
        assert_eq!(fixed("5.0.0"), None);
        assert_eq!(fixed("4.18446744073709551616.0"), None);
        assert_eq!(fixed("../4.0.0"), None);
        assert_eq!(fixed("5.0"), None);
        assert_eq!(fixed("5.0.0-"), None);
    }

    #[test]
    fn orders_pins_by_semantic_precedence() {
        let temporary = tempfile::tempdir().unwrap();
        let pin = |text: &str, actual: &str, leniency: Leniency| {
            fs::write(temporary.path().join(VERSION_FILE), text).unwrap();
            check(temporary.path(), actual, leniency)
        };

        // Numbers compare numerically, not as text.
        assert!(
            pin("5.9.0\n", "5.10.0", Leniency::SameMajor)
                .unwrap()
                .is_some()
        );
        assert!(pin("5.10.0\n", "5.9.0", Leniency::AnyNewer).is_err());

        // Build metadata never makes a release newer, even for hooks.
        assert!(pin("5.0.0+a\n", "5.0.0+b", Leniency::AnyNewer).is_err());
        assert!(pin("5.0.0+a\n", "5.0.0", Leniency::AnyNewer).is_err());
        assert!(
            pin("5.0.0+a\n", "5.0.1", Leniency::SameMajor)
                .unwrap()
                .is_some()
        );

        // Only a stable binary is newer, and a prerelease never replaces another.
        assert!(pin("5.0.0-rc.1\n", "5.0.0-rc.2", Leniency::AnyNewer).is_err());
        assert!(pin("5.0.0-rc.1\n", "5.1.0-rc.0", Leniency::AnyNewer).is_err());
        assert!(
            pin("5.0.0-rc.1\n", "6.0.0", Leniency::AnyNewer)
                .unwrap()
                .is_some()
        );
        let refused = pin("5.0.0-rc.1\n", "6.0.0", Leniency::SameMajor)
            .unwrap_err()
            .to_string();
        assert!(refused.contains("Or move the project to quality 6.0.0"));
    }
}
