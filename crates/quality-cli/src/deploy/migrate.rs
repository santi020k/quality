//! `quality deploy migrate`: replaces a shell step that writes `QUALITY_DEPLOY_REVISION` to a
//! JSON file with the target's `revision_file` and `revision_before_step`.
//!
//! quality.yml is read without validation, because newer rules reject the legacy layout that
//! this command converts. Each edit is made to the text, so comments and layout stay, and the
//! edited text must parse to exactly the intended configuration before anything is written.

use std::path::{Component, Path};

use anyhow::{Context, Result};
use serde_json::Value;

use super::settings::{DeployStep, Target};
use crate::config::{Config, Legacy};

const VARIABLE: &str = "QUALITY_DEPLOY_REVISION";

/// Returns whether nothing is left for a person to convert.
pub fn run(root: &Path, write: bool) -> Result<bool> {
    let path = root.join("quality.yml");
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("could not read {}", path.display()))?;
    let report = migrate(&text)?;
    if !report.manual.is_empty() {
        print!("{}", report.render(false));
        println!(
            "No changes written. Resolve the manual steps first. For a platform-managed marker, set `external_revision: true` instead of `revision_file`."
        );
        return Ok(false);
    }
    // Other legacy settings stay as they are; `quality migrate` converts them.
    Config::from_text_with(&report.text, &path, Legacy::Accept)
        .context("cannot migrate an invalid configuration")?;
    if write && report.text != text {
        anyhow::ensure!(
            !path.is_symlink(),
            "refusing to replace a symbolic link to quality.yml"
        );
        crate::atomic::write(&path, report.text.as_bytes())
            .with_context(|| format!("could not write {}", path.display()))?;
    }
    print!("{}", report.render(write));
    Ok(true)
}

/// What the conversion would do, for `quality migrate`, which also applies it with `--write`.
/// Nothing is written here.
pub(crate) struct Preview {
    /// The converted text, or the original when nothing converts.
    pub text: String,
    /// Targets that the conversion edits.
    pub targets: Vec<String>,
    /// Targets left for a person, with guidance.
    pub manual: Vec<String>,
}

pub(crate) fn preview(text: &str) -> Result<Preview> {
    let report = migrate(text)?;
    Ok(Preview {
        text: report.text,
        targets: report
            .changes
            .into_iter()
            .map(|change| change.target)
            .collect(),
        manual: report.manual,
    })
}

#[derive(Debug)]
struct Report {
    text: String,
    changes: Vec<Change>,
    manual: Vec<String>,
}

#[derive(Debug)]
struct Change {
    target: String,
    removed: Vec<String>,
    added: Vec<String>,
}

impl Report {
    fn render(&self, write: bool) -> String {
        let mut out = String::new();
        for change in &self.changes {
            out.push_str(&format!("deploy target `{}`:\n", change.target));
            for line in &change.removed {
                out.push_str(&format!("-{line}\n"));
            }
            for line in &change.added {
                out.push_str(&format!("+{line}\n"));
            }
        }
        for reason in &self.manual {
            out.push_str(&format!("Manual: {reason}\n"));
        }
        if !self.manual.is_empty() {
            return out;
        }
        out.push_str(match (self.changes.is_empty(), write) {
            (true, _) => "No legacy revision steps to convert.\n",
            (false, true) => "Updated quality.yml.\n",
            (false, false) => "Preview only. Run `quality migrate --write` to apply it.\n",
        });
        out
    }
}

/// One legacy step and the file it writes, relative to the repository.
#[derive(Debug, PartialEq)]
struct Plan {
    step: usize,
    steps: usize,
    file: String,
}

impl Plan {
    fn guidance(&self) -> String {
        let mut text = format!(
            "remove step {} and set `revision_file: {}`",
            self.step + 1,
            self.file
        );
        if self.step > 0 {
            text.push_str(&format!(" and `revision_before_step: {}`", self.step + 1));
        }
        text
    }
}

fn migrate(text: &str) -> Result<Report> {
    // Legacy input only: validation would reject what this command exists to convert.
    let config = Config::parse_yaml(text).context("invalid configuration in quality.yml")?;
    let mut report = Report {
        text: text.to_owned(),
        changes: Vec::new(),
        manual: Vec::new(),
    };
    let Some(deploy) = &config.deploy else {
        return Ok(report);
    };
    let mut expected = serde_json::to_value(&config)?;
    for (id, target) in &deploy.targets {
        let plan = match plan(target) {
            Ok(Some(plan)) => plan,
            Ok(None) => continue,
            Err(reason) => {
                report
                    .manual
                    .push(format!("deploy target `{id}`: {reason}"));
                continue;
            }
        };
        let Some((edited, change)) = edit(&report.text, id, &plan) else {
            report.manual.push(format!(
                "deploy target `{id}` uses a layout that cannot be edited safely (comments, flow style, tabs, quoted keys or anchors); {}",
                plan.guidance()
            ));
            continue;
        };
        let mut candidate = expected.clone();
        let equivalent = apply(&mut candidate, id, &plan).is_some()
            && Config::parse_yaml(&edited)
                .ok()
                .and_then(|config| serde_json::to_value(&config).ok())
                .is_some_and(|value| value == candidate);
        if !equivalent {
            report.manual.push(format!(
                "deploy target `{id}` would not keep the same meaning after editing; {}",
                plan.guidance()
            ));
            continue;
        }
        expected = candidate;
        report.text = edited;
        report.changes.push(change);
    }
    Ok(report)
}

/// `Ok(None)` when the target has nothing to convert, `Err` with guidance when it is unclear.
fn plan(target: &Target) -> Result<Option<Plan>, String> {
    if target.external_revision {
        return Ok(None);
    }
    let found: Vec<(usize, Option<String>)> = target
        .steps
        .iter()
        .enumerate()
        .filter_map(|(index, step)| match legacy_file(step) {
            Some(file) => Some((index, Some(file))),
            None => mentions_revision_file(step).then_some((index, None)),
        })
        .collect();
    if target.revision_file.is_some() {
        return match found.iter().find(|(_, file)| file.is_some()) {
            Some((index, _)) => Err(format!(
                "it already has `revision_file`; remove step {} if it writes the same file",
                index + 1
            )),
            None => Ok(None),
        };
    }
    let [(index, file)] = found.as_slice() else {
        if found.is_empty() {
            if target
                .check
                .as_ref()
                .is_some_and(|check| check.revision_url.is_some())
            {
                return Err("set `revision_file` to the file served at `check.revision_url`, or set `external_revision: true` for a custom provider".to_owned());
            }
            return Ok(None);
        }
        let numbers: Vec<String> = found
            .iter()
            .map(|(index, _)| (index + 1).to_string())
            .collect();
        return Err(format!(
            "steps {} each write {VARIABLE}; keep one, then run this again",
            numbers.join(", ")
        ));
    };
    let Some(file) = file else {
        return Err(format!(
            "step {} writes {VARIABLE} in a form that is not converted automatically; reduce it to one `printf` or `echo` of {{\"revision\":\"...\"}} redirected to a JSON file, or set `revision_file` by hand",
            index + 1
        ));
    };
    if target.revision_before_step.is_some() {
        return Err(
            "it sets `revision_before_step` without `revision_file`; set both by hand".to_owned(),
        );
    }
    if index + 1 >= target.steps.len() {
        return Err(format!(
            "step {} is the last step, but `revision_file` is written before a step; move it before the step that publishes, then run this again",
            index + 1
        ));
    }
    Ok(Some(Plan {
        step: *index,
        steps: target.steps.len(),
        file: file.clone(),
    }))
}

/// Whether a step that is not a known writer may still write the revision to a JSON file: it
/// names the variable and redirects output to a JSON path. Reading the file, for example
/// `grep -q "$QUALITY_DEPLOY_REVISION" release.json > /dev/null`, is not writing it. Anything
/// that might write stays listed, so a custom writer is never converted around.
fn mentions_revision_file(step: &DeployStep) -> bool {
    step.args.iter().any(|arg| {
        arg.contains(VARIABLE) && redirect_targets(arg).any(|target| target.contains(".json"))
    })
}

/// The paths that `script` redirects output to, without running the shell.
/// A descriptor copy such as `2>&1` has no file target and is skipped.
fn redirect_targets(script: &str) -> impl Iterator<Item = &str> {
    script.match_indices('>').filter_map(move |(index, _)| {
        let rest = &script[index + 1..];
        // `>>` and `>|` are one operator; the second character is handled here.
        if script[..index].ends_with('>') {
            return None;
        }
        let rest = rest.strip_prefix(['>', '|']).unwrap_or(rest).trim_start();
        if rest.starts_with('&') {
            return None;
        }
        // A quoted or escaped space may be part of the filename.
        let mut quote = None;
        let mut escaped = false;
        let end = rest
            .find(|c: char| {
                if escaped {
                    escaped = false;
                } else if c == '\\' && quote != Some('\'') {
                    escaped = true;
                } else if quote == Some(c) {
                    quote = None;
                } else if quote.is_none() {
                    if matches!(c, '\'' | '"') {
                        quote = Some(c);
                    } else {
                        return c.is_whitespace() || ";|&<>()".contains(c);
                    }
                }
                false
            })
            .unwrap_or(rest.len());
        Some(&rest[..end])
    })
}

/// The repository-relative file that a standalone legacy step writes, when it writes exactly
/// what `revision_file` would.
fn legacy_file(step: &DeployStep) -> Option<String> {
    let [flag, script] = step.args.as_slice() else {
        return None;
    };
    if !matches!(
        step.command.as_str(),
        "sh" | "bash" | "/bin/sh" | "/bin/bash"
    ) || !matches!(flag.as_str(), "-c" | "-ec" | "-euc")
    {
        return None;
    }
    if script.trim_end().contains(['\n', '\r']) {
        return None;
    }
    // Only the known standalone writers are eligible. Never evaluate a shell
    // expression or infer that an arbitrary script is safe from sample output.
    let script = script.trim();
    let (writer, file) = if let Some(rest) = script.strip_prefix('>') {
        let (file, writer) = rest.trim_start().split_once(char::is_whitespace)?;
        (writer.trim_start(), file)
    } else {
        let (writer, file) = script.split_once('>')?;
        (writer.trim_end(), file.trim_start())
    };
    let file = ['"', '\'']
        .into_iter()
        .find_map(|quote| file.strip_prefix(quote)?.strip_suffix(quote))
        .unwrap_or(file);
    if !file.ends_with(".json")
        || !file
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_./-@+".contains(c))
    {
        return None;
    }
    // Accept either spelling of the variable, with no other expansions.
    let writer = writer.replace("${QUALITY_DEPLOY_REVISION}", "$QUALITY_DEPLOY_REVISION");
    if let Some(rest) = writer.strip_prefix("printf ") {
        let format = rest
            .trim_start()
            .strip_suffix(r#""$QUALITY_DEPLOY_REVISION""#)?;
        if !matches!(
            format.trim_end(),
            r#"'{"revision":"%s"}\n'"#
                | r#"'{"revision":"%s"}'"#
                | r#"'{ "revision": "%s" }\n'"#
                | r#""{\"revision\":\"%s\"}\n""#
                | r#""{\"revision\":\"%s\"}""#
        ) {
            return None;
        }
        if !format.ends_with([' ', '\t']) {
            return None;
        }
    } else if !matches!(
        writer.as_str(),
        r#"echo "{\"revision\":\"$QUALITY_DEPLOY_REVISION\"}""#
            | r#"echo '{"revision":"'"$QUALITY_DEPLOY_REVISION"'"}'"#
    ) {
        return None;
    }
    repository_path(step.working_directory.as_deref(), file)
}

fn repository_path(directory: Option<&Path>, file: &str) -> Option<String> {
    let mut parts = Vec::new();
    for component in directory
        .map(Path::components)
        .into_iter()
        .flatten()
        .chain(Path::new(file).components())
    {
        match component {
            Component::Normal(part) => parts.push(part.to_str()?.to_owned()),
            Component::CurDir => {}
            _ => return None,
        }
    }
    let path = parts.join("/");
    (Path::new(&path)
        .extension()
        .is_some_and(|ext| ext == "json")
        && !path.contains(['\\', ':']))
    .then_some(path)
}

/// What the parsed configuration should become.
fn apply(config: &mut Value, id: &str, plan: &Plan) -> Option<()> {
    let target = config
        .get_mut("deploy")?
        .get_mut("targets")?
        .get_mut(id)?
        .as_object_mut()?;
    let steps = target.get_mut("steps")?.as_array_mut()?;
    if steps.len() != plan.steps || plan.step + 1 >= steps.len() {
        return None;
    }
    steps.remove(plan.step);
    target.insert("revision_file".to_owned(), Value::String(plan.file.clone()));
    if plan.step > 0 {
        target.insert(
            "revision_before_step".to_owned(),
            Value::from(plan.step + 1),
        );
    }
    Some(())
}

fn indentation(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

/// Neither blank nor only a comment.
fn is_content(line: &str) -> bool {
    let trimmed = line.trim();
    !trimmed.is_empty() && !trimmed.starts_with('#')
}

fn is_comment(line: &str) -> bool {
    line.trim_start().starts_with('#')
}

fn is_item(line: &str, indent: usize) -> bool {
    let rest = &line[indent..];
    rest == "-" || rest.starts_with("- ")
}

/// The block-style `key:` among the direct children in `range`, when there is exactly one.
fn find_key(lines: &[String], start: usize, end: usize, key: &str) -> Option<usize> {
    let indent = indentation(lines[start..end].iter().find(|line| is_content(line))?);
    let mut found = (start..end).filter(|&index| {
        let line = &lines[index];
        is_content(line)
            && indentation(line) == indent
            && line[indent..]
                .strip_prefix(key)
                .and_then(|rest| rest.strip_prefix(':'))
                .is_some_and(|rest| rest.trim().is_empty() || rest.starts_with(" #"))
    });
    let index = found.next()?;
    found.next().is_none().then_some(index)
}

/// The first line after `header` that is no longer nested under it.
fn block_end(lines: &[String], header: usize) -> usize {
    let indent = indentation(&lines[header]);
    (header + 1..lines.len())
        .find(|&index| is_content(&lines[index]) && indentation(&lines[index]) <= indent)
        .unwrap_or(lines.len())
}

/// Removes the legacy step and adds the native settings above `steps:`.
fn edit(text: &str, id: &str, plan: &Plan) -> Option<(String, Change)> {
    if text.contains(['\t', '\r']) {
        return None;
    }
    let mut lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
    let deploy = find_key(&lines, 0, lines.len(), "deploy")?;
    if indentation(&lines[deploy]) != 0 {
        return None;
    }
    let targets = find_key(&lines, deploy + 1, block_end(&lines, deploy), "targets")?;
    let target = find_key(&lines, targets + 1, block_end(&lines, targets), id)?;
    let target_end = block_end(&lines, target);
    let steps = find_key(&lines, target + 1, target_end, "steps")?;
    let key_indent = indentation(&lines[steps]);

    let first = (steps + 1..target_end).find(|&index| is_content(&lines[index]))?;
    let item_indent = indentation(&lines[first]);
    if item_indent < key_indent || !is_item(&lines[first], item_indent) {
        return None;
    }
    let mut starts = Vec::new();
    let mut end = target_end;
    for (index, line) in lines.iter().enumerate().take(target_end).skip(first) {
        if !is_content(line) {
            continue;
        }
        let indent = indentation(line);
        if indent < item_indent || (indent == item_indent && !is_item(line, indent)) {
            end = index;
            break;
        }
        if indent == item_indent {
            starts.push(index);
        }
    }
    if starts.len() != plan.steps {
        return None;
    }
    let start = starts[plan.step];
    let next = starts.get(plan.step + 1).copied().unwrap_or(end);
    // Comments and blank lines before the next step stay with it.
    let stop = (start..next)
        .rev()
        .find(|&index| is_content(&lines[index]))?
        + 1;
    // Avoid dropping a comment attached to a field we would delete.
    if lines[start..stop].iter().any(|line| line.contains('#')) {
        return None;
    }
    let removed: Vec<String> = lines.drain(start..stop).collect();

    // Comments directly above `steps:` describe the steps, so the new keys go above them.
    let mut at = steps;
    while at > target + 1 && is_comment(&lines[at - 1]) && indentation(&lines[at - 1]) == key_indent
    {
        at -= 1;
    }
    let pad = " ".repeat(key_indent);
    let mut added = vec![format!("{pad}revision_file: {}", scalar(&plan.file)?)];
    if plan.step > 0 {
        added.push(format!("{pad}revision_before_step: {}", plan.step + 1));
    }
    lines.splice(at..at, added.iter().cloned());
    Some((
        lines.join("\n"),
        Change {
            target: id.to_owned(),
            removed,
            added,
        },
    ))
}

/// A YAML scalar for the path: plain when that is unambiguous, otherwise double-quoted.
fn scalar(path: &str) -> Option<String> {
    if path.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        && path
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._/-".contains(c))
    {
        Some(path.to_owned())
    } else {
        serde_json::to_string(path).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(command: &str, args: &[&str], directory: Option<&str>) -> DeployStep {
        DeployStep {
            name: None,
            command: command.to_owned(),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            working_directory: directory.map(Into::into),
        }
    }

    fn file(script: &str) -> Option<String> {
        legacy_file(&step("sh", &["-c", script], None))
    }

    #[test]
    fn recognizes_equivalent_legacy_writers() {
        for script in [
            r#"printf '{"revision":"%s"}\n' "$QUALITY_DEPLOY_REVISION" > dist/release.json"#,
            r#"printf '{"revision":"%s"}' "$QUALITY_DEPLOY_REVISION" >dist/release.json"#,
            r#"printf "{\"revision\":\"%s\"}\n" "${QUALITY_DEPLOY_REVISION}" > ./dist/release.json"#,
            r#"echo "{\"revision\":\"$QUALITY_DEPLOY_REVISION\"}" > dist/release.json"#,
            r#"echo '{"revision":"'"$QUALITY_DEPLOY_REVISION"'"}' > dist/release.json"#,
            r#"> dist/release.json printf '{ "revision": "%s" }\n' "$QUALITY_DEPLOY_REVISION""#,
        ] {
            assert_eq!(
                file(script).as_deref(),
                Some("dist/release.json"),
                "{script}"
            );
        }
        let nested = step(
            "bash",
            &[
                "-ec",
                r#"printf '{"revision":"%s"}\n' "$QUALITY_DEPLOY_REVISION" > dist/release.json"#,
            ],
            Some("apps/site"),
        );
        assert_eq!(
            legacy_file(&nested).as_deref(),
            Some("apps/site/dist/release.json")
        );
    }

    #[test]
    fn rejects_writers_that_differ_or_do_more() {
        for script in [
            r#"mkdir -p dist && printf '{"revision":"%s"}' "$QUALITY_DEPLOY_REVISION" > dist/release.json"#,
            r#"printf '{"revision":"%s"}' "$QUALITY_DEPLOY_REVISION" >> dist/release.json"#,
            r#"printf '{"revision":"%s","time":"now"}' "$QUALITY_DEPLOY_REVISION" > dist/release.json"#,
            r#"printf '{"commit":"%s"}' "$QUALITY_DEPLOY_REVISION" > dist/release.json"#,
            r#"printf '{"revision":"%s"}' "$GITHUB_SHA" > dist/release.json"#,
            r#"printf '{"revision":"%s"}' "$(git rev-parse HEAD)" > dist/release.json"#,
            r#"printf '{"revision":"%s"}' "$QUALITY_DEPLOY_REVISION" > dist/release.txt"#,
            r#"printf '{"revision":"%s"}' "$QUALITY_DEPLOY_REVISION" > ../release.json"#,
            r#"printf '{"revision":"%s"}' "$QUALITY_DEPLOY_REVISION" > /tmp/release.json"#,
            r#"printf '{"revision":"%s"}' "$QUALITY_DEPLOY_REVISION" > "$OUT.json""#,
            r#"printf '{"revision":"%s"}' "$QUALITY_DEPLOY_REVISION" a > dist/release.json"#,
            r#"printf '{"revision":"%s"}' "$QUALITY_DEPLOY_REVISION""#,
            r#"echo -n "{\"revision\":\"$QUALITY_DEPLOY_REVISION\"}" > dist/release.json"#,
            r#"echo '{"revision":"\x41'$QUALITY_DEPLOY_REVISION'"}' > dist/release.json"#,
            r#"printf '{"revision":"%s"}' "$QUALITY_DEPLOY_REVISION" > a.json; deploy"#,
            r#"printf '{"revision":"%s"}' "$QUALITY_DEPLOY_REVISION" 2> dist/release.json"#,
            "printf '{\"revision\":\"%s\"}' \"$QUALITY_DEPLOY_REVISION\" > a.json\nnext",
        ] {
            assert_eq!(file(script), None, "{script}");
        }
        let script = r#"printf '{"revision":"%s"}' "$QUALITY_DEPLOY_REVISION" > dist/release.json"#;
        assert_eq!(legacy_file(&step("node", &["-c", script], None)), None);
        assert_eq!(legacy_file(&step("sh", &["-x", script], None)), None);
    }

    const LEGACY: &str = r#"version: 1
# Deployments
deploy:
  targets:
    site:
      package: "@example/site"
      # Publication steps
      steps:
        # Build output
        - command: pnpm
          args: [run, build]
        - name: Write release.json
          command: sh
          working_directory: apps/site
          args:
            - -c
            - printf '{"revision":"%s"}\n' "$QUALITY_DEPLOY_REVISION" > dist/release.json
        # Publish
        - command: wrangler
          args: [deploy]
      check:
        revision_url: https://example.com/release.json
"#;

    #[test]
    fn converts_the_step_and_keeps_the_rest_of_the_file() {
        let report = migrate(LEGACY).unwrap();
        assert!(report.manual.is_empty(), "{:?}", report.manual);
        assert_eq!(
            report.text,
            r#"version: 1
# Deployments
deploy:
  targets:
    site:
      package: "@example/site"
      revision_file: apps/site/dist/release.json
      revision_before_step: 2
      # Publication steps
      steps:
        # Build output
        - command: pnpm
          args: [run, build]
        # Publish
        - command: wrangler
          args: [deploy]
      check:
        revision_url: https://example.com/release.json
"#
        );
        let deploy = Config::parse_yaml(&report.text).unwrap().deploy.unwrap();
        let target = &deploy.targets["site"];
        assert_eq!(target.steps.len(), 2);
        assert_eq!(target.steps[1].command, "wrangler");
        assert!(report.render(false).contains("Preview only"));
        // A converted file has nothing left to convert.
        let again = migrate(&report.text).unwrap();
        assert!(again.changes.is_empty() && again.manual.is_empty());
        assert_eq!(again.text, report.text);
    }

    #[test]
    fn reading_the_revision_file_is_not_writing_it() {
        let mentions = |script: &str| mentions_revision_file(&step("sh", &["-c", script], None));
        for script in [
            r#"grep -q "$QUALITY_DEPLOY_REVISION" dist/release.json > /dev/null"#,
            r#"grep -q "$QUALITY_DEPLOY_REVISION" dist/release.json >/dev/null 2>&1"#,
            r#"grep "$QUALITY_DEPLOY_REVISION" release.json >> verify.log"#,
        ] {
            assert!(!mentions(script), "{script}");
        }
        for script in [
            r#"mkdir -p d && echo "$QUALITY_DEPLOY_REVISION" > d/a.json"#,
            r#"echo "$QUALITY_DEPLOY_REVISION" >> "$OUT".json"#,
            r#"echo "$QUALITY_DEPLOY_REVISION" > "my dist/release.json""#,
            r#"echo "$QUALITY_DEPLOY_REVISION" > my\ dist/release.json"#,
            r#"echo "$QUALITY_DEPLOY_REVISION" 2>&1 >| out/a.json"#,
            r#"grep -q "$QUALITY_DEPLOY_REVISION" a.json > /dev/null; echo "$QUALITY_DEPLOY_REVISION">b.json"#,
        ] {
            assert!(mentions(script), "{script}");
        }
    }

    #[test]
    fn converts_a_writer_alongside_a_step_that_verifies_it() {
        let verify = "        - command: sh\n          args: [-c, 'grep -q \"$QUALITY_DEPLOY_REVISION\" apps/site/dist/release.json > /dev/null']\n";
        let text = LEGACY.replace(
            "        # Publish\n",
            &format!("{verify}        # Publish\n"),
        );
        let report = migrate(&text).unwrap();
        assert!(report.manual.is_empty(), "{:?}", report.manual);
        assert_eq!(report.changes.len(), 1);
        assert!(
            report.text.contains(
                "revision_file: apps/site/dist/release.json\n      revision_before_step: 2\n"
            ),
            "{}",
            report.text
        );
        let deploy = Config::parse_yaml(&report.text).unwrap().deploy.unwrap();
        let steps = &deploy.targets["site"].steps;
        let commands: Vec<&str> = steps.iter().map(|step| step.command.as_str()).collect();
        assert_eq!(commands, ["pnpm", "sh", "wrangler"]);
        assert!(steps[1].args[1].starts_with("grep -q"));

        // A second writer beside the first still stops the conversion.
        let custom = "        - command: sh\n          args: [-c, 'echo \"$QUALITY_DEPLOY_REVISION\" > apps/site/dist/other.json']\n";
        let text = LEGACY.replace(
            "        # Publish\n",
            &format!("{custom}        # Publish\n"),
        );
        let report = migrate(&text).unwrap();
        assert!(report.changes.is_empty());
        assert_eq!(report.text, text);
        assert!(
            report.manual.join("\n").contains("steps 2, 3"),
            "{:?}",
            report.manual
        );
    }

    #[test]
    fn a_first_step_uses_the_default_position() {
        let text = "version: 1\ndeploy:\n  targets:\n    site:\n      inputs: [site]\n      steps:\n      - command: sh\n        args: [-c, 'echo \"{\\\"revision\\\":\\\"$QUALITY_DEPLOY_REVISION\\\"}\" > out/release.json']\n      - command: wrangler\n";
        let report = migrate(text).unwrap();
        assert!(report.manual.is_empty(), "{:?}", report.manual);
        assert_eq!(
            report.text,
            "version: 1\ndeploy:\n  targets:\n    site:\n      inputs: [site]\n      revision_file: out/release.json\n      steps:\n      - command: wrangler\n"
        );
    }

    #[test]
    fn explains_what_it_leaves_alone() {
        let writer = r#"'printf "{\"revision\":\"%s\"}" "$QUALITY_DEPLOY_REVISION" > a.json'"#;
        let custom = r#"'mkdir -p d && echo "$QUALITY_DEPLOY_REVISION" > d/a.json'"#;
        for (steps, extra, expected) in [
            (
                format!("[{{command: sh, args: [-c, {writer}]}}]"),
                "",
                "last step",
            ),
            (
                format!("[{{command: sh, args: [-c, {custom}]}}, {{command: x}}]"),
                "",
                "not converted automatically",
            ),
            (
                format!(
                    "[{{command: sh, args: [-c, {writer}]}}, {{command: sh, args: [-c, {writer}]}}, {{command: x}}]"
                ),
                "",
                "steps 1, 2",
            ),
            (
                format!("[{{command: sh, args: [-c, {writer}]}}, {{command: x}}]"),
                "revision_file: a.json, ",
                "already has `revision_file`",
            ),
            (
                format!("[{{command: sh, args: [-c, {writer}]}}, {{command: x}}]"),
                "",
                "cannot be edited safely",
            ),
        ] {
            let text = format!(
                "version: 1\ndeploy:\n  targets:\n    a: {{inputs: [a], {extra}steps: {steps}}}\n"
            );
            let report = migrate(&text).unwrap();
            assert_eq!(report.text, text);
            assert!(report.changes.is_empty());
            let manual = report.manual.join("\n");
            assert!(manual.contains(expected), "{expected}: {manual}");
        }
    }

    #[test]
    fn leaves_custom_commands_and_native_targets_unchanged() {
        let text = "version: 1\ndeploy:\n  targets:\n    a:\n      inputs: [a]\n      revision_file: a.json\n      steps:\n        - command: sh\n          args: [-c, 'grep -q \"$QUALITY_DEPLOY_REVISION\" a.json']\n";
        let report = migrate(text).unwrap();
        assert!(report.changes.is_empty() && report.manual.is_empty());
        assert_eq!(report.text, text);
        assert!(
            migrate("version: 1\n")
                .unwrap()
                .render(true)
                .contains("No legacy")
        );
    }

    #[test]
    fn refuses_partial_edits_and_honors_external_markers() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("quality.yml");
        let mixed = format!(
            "{LEGACY}    api:\n      package: api\n      check: {{revision_url: https://example.org/current}}\n"
        );
        std::fs::write(&path, &mixed).unwrap();
        assert!(!run(directory.path(), true).unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), mixed);
        let external = LEGACY.replace(
            "      steps:",
            "      external_revision: true\n      steps:",
        );
        std::fs::write(&path, &external).unwrap();
        assert!(run(directory.path(), true).unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), external);
        let invalid = LEGACY.replace("version: 1", "version: 99");
        std::fs::write(&path, &invalid).unwrap();
        assert!(run(directory.path(), true).is_err());
        assert_eq!(std::fs::read_to_string(path).unwrap(), invalid);
    }

    #[test]
    fn previews_by_default_and_writes_on_request() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("quality.yml");
        std::fs::write(&path, LEGACY).unwrap();
        assert!(run(directory.path(), false).unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), LEGACY);
        run(directory.path(), true).unwrap();
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(written.contains("revision_file: apps/site/dist/release.json"));
        assert!(!written.contains("printf"));
    }
}
