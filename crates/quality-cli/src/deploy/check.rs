//! Requests to a target's public URLs after its steps, to see that it responds and that
//! it serves the deployed commit.

use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::Value;

use super::settings::Check;

/// How long a new version may take to reach every URL.
const WAIT: Duration = Duration::from_secs(60);
const WAIT_VARIABLE: &str = "QUALITY_DEPLOY_WAIT_SECONDS";
const PAUSE: Duration = Duration::from_secs(5);

struct Response {
    status: u16,
    /// The address after redirects.
    url: String,
    body: String,
}

/// Repeats the failing requests until they all pass or the time is over.
pub fn run(check: &Check, revision: &str, log: impl Fn(&str)) -> Result<()> {
    let limit = match std::env::var(WAIT_VARIABLE) {
        Ok(seconds) => Duration::from_secs(
            seconds
                .parse()
                .with_context(|| format!("{WAIT_VARIABLE} must be a number of seconds"))?,
        ),
        Err(_) => WAIT,
    };
    let mut pending: Vec<(&str, Option<&str>)> =
        check.urls.iter().map(|url| (url.as_str(), None)).collect();
    if let Some(url) = &check.revision_url {
        pending.push((url, Some(revision)));
    }
    let started = Instant::now();
    loop {
        let mut failures = Vec::new();
        pending.retain(|(url, expected)| {
            match request(url).and_then(|response| verify(url, *expected, &response)) {
                Ok(()) => {
                    log(&format!("{url} passed"));
                    false
                }
                Err(error) => {
                    failures.push(format!("{url} {error:#}"));
                    true
                }
            }
        });
        if pending.is_empty() {
            return Ok(());
        }
        let left = limit.saturating_sub(started.elapsed());
        if left.is_zero() {
            bail!("{}", failures.join("; "));
        }
        std::thread::sleep(PAUSE.min(left));
    }
}

fn request(url: &str) -> Result<Response> {
    let program = which::which("curl").context("needs `curl`, which is not installed")?;
    let output = Command::new(program)
        // `-q` ignores a personal .curlrc and has to come first.
        .args(["-q", "--silent", "--show-error", "--location"])
        .args(["--proto", "=https", "--proto-redir", "=https"])
        .args(["--max-time", "20", "--max-filesize", "10485760"])
        .args(["--header", "Cache-Control: no-cache"])
        .args(["--write-out", "\n%{http_code} %{url_effective}", url])
        .output()
        .context("could not be requested with `curl`")?;
    if !output.status.success() {
        bail!(
            "could not be read: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    parse(&String::from_utf8_lossy(&output.stdout)).context("gave an answer `curl` did not explain")
}

fn parse(output: &str) -> Option<Response> {
    let (body, summary) = output.rsplit_once('\n')?;
    let (status, url) = summary.split_once(' ')?;
    Some(Response {
        status: status.parse().ok()?,
        url: url.to_owned(),
        body: body.to_owned(),
    })
}

fn verify(url: &str, expected: Option<&str>, response: &Response) -> Result<()> {
    if !(200..300).contains(&response.status) {
        bail!("answered HTTP {}", response.status);
    }
    // A login page on another host also answers 200.
    if origin(url) != origin(&response.url) {
        bail!("redirected to {}", origin(&response.url));
    }
    let Some(expected) = expected else {
        return Ok(());
    };
    let live: Value = serde_json::from_str(&response.body)
        .ok()
        .context("is not JSON")?;
    match live["revision"].as_str() {
        Some(live) if live == expected => Ok(()),
        Some(live) => bail!("still serves {live:?}"),
        None => bail!("has no `revision`"),
    }
}

fn origin(url: &str) -> String {
    let host = url.strip_prefix("https://").unwrap_or(url);
    let host = host.split(['/', '?', '#']).next().unwrap_or(host);
    host.strip_suffix(":443")
        .unwrap_or(host)
        .to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    const URL: &str = "https://example.com/release.json";

    fn check(expected: Option<&str>, output: &str) -> String {
        match verify(URL, expected, &parse(output).unwrap()) {
            Ok(()) => "passed".to_owned(),
            Err(error) => error.to_string(),
        }
    }

    #[test]
    fn reads_the_status_the_final_address_and_the_body() {
        assert_eq!(
            check(None, "<html>\n</html>\n200 https://Example.com:443/en/"),
            "passed"
        );
        assert_eq!(
            check(None, "\n503 https://example.com/"),
            "answered HTTP 503"
        );
        assert_eq!(
            check(None, "login\n200 https://example.com.evil.test/"),
            "redirected to example.com.evil.test"
        );
        assert!(parse("no summary").is_none());
    }

    #[test]
    fn compares_the_live_revision() {
        let live = |body: &str| check(Some("new"), &format!("{body}\n200 {URL}"));
        assert_eq!(live(r#"{"revision":"new"}"#), "passed");
        assert_eq!(live(r#"{"revision":"old"}"#), "still serves \"old\"");
        assert_eq!(live("{}"), "has no `revision`");
        assert_eq!(live("<html>"), "is not JSON");
    }
}
