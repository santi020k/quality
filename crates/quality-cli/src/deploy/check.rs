//! Requests to a target's public URLs after its steps, to see that it responds and that
//! it serves the deployed commit.
//!
//! Failures that can clear up on their own, such as a 5xx answer, a timeout or an older
//! revision that is still propagating, are retried with backoff until the deadline.
//! Failures that cannot, such as 401 or 403 (the URL is not public) or a redirect to
//! another host (a login page), stop the check at once.
//!
//! Diagnostics never repeat a response body, a query string or a fragment, because they
//! can carry tokens.

use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::Value;

use super::settings::Check;

/// How long a new version may take to reach every URL.
const WAIT: Duration = Duration::from_secs(60);
const WAIT_VARIABLE: &str = "QUALITY_DEPLOY_WAIT_SECONDS";
/// The first pause between rounds. It doubles up to `MAX_PAUSE`.
const PAUSE: Duration = Duration::from_secs(2);
const MAX_PAUSE: Duration = Duration::from_secs(15);
/// The longest single request. Shorter when less time is left.
const MAX_REQUEST: Duration = Duration::from_secs(20);
const MIN_REQUEST: Duration = Duration::from_secs(1);
/// How much of curl's own message a diagnostic keeps.
const MAX_REASON: usize = 200;

#[derive(Debug, PartialEq, Eq)]
struct Response {
    status: u16,
    /// The address after redirects.
    url: String,
    body: String,
}

/// Why a request did not pass.
#[derive(Debug, PartialEq, Eq)]
enum Failure {
    /// Can pass on a later attempt.
    Transient(String),
    /// Repeating the request cannot help.
    Fatal(String),
}

impl Failure {
    fn message(&self) -> &str {
        match self {
            Self::Transient(message) | Self::Fatal(message) => message,
        }
    }
}

/// Repeats the failing requests until they all pass, one fails for good, or the time is
/// over.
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
    poll(
        pending,
        limit,
        || started.elapsed(),
        request,
        std::thread::sleep,
        log,
    )
}

/// The polling loop, with the clock, the requests and the pauses passed in so tests run
/// offline and instantly.
fn poll(
    mut pending: Vec<(&str, Option<&str>)>,
    limit: Duration,
    elapsed: impl Fn() -> Duration,
    mut request: impl FnMut(&str, Duration) -> Result<Response, Failure>,
    mut sleep: impl FnMut(Duration),
    log: impl Fn(&str),
) -> Result<()> {
    let mut pause = PAUSE;
    let mut attempt = 0_u32;
    loop {
        attempt += 1;
        let mut failures = Vec::new();
        let mut fatal = None;
        let mut index = 0;
        while index < pending.len() {
            let (url, expected) = pending[index];
            let timeout = limit
                .saturating_sub(elapsed())
                .clamp(MIN_REQUEST, MAX_REQUEST);
            let result =
                request(url, timeout).and_then(|response| verify(url, expected, &response));
            match result {
                Ok(()) => {
                    log(&format!("{} passed", safe_url(url)));
                    pending.remove(index);
                }
                Err(failure) => {
                    let line = format!("{} {}", safe_url(url), failure.message());
                    if matches!(failure, Failure::Fatal(_)) {
                        fatal = Some(line);
                        break;
                    }
                    failures.push(line);
                    index += 1;
                }
            }
        }
        if let Some(line) = fatal {
            bail!("{line}; not retried, because another attempt cannot pass");
        }
        if pending.is_empty() {
            return Ok(());
        }
        let left = limit.saturating_sub(elapsed());
        if left.is_zero() {
            bail!(
                "{} (after {attempt} attempts in {}s)",
                failures.join("; "),
                elapsed().as_secs()
            );
        }
        let wait = pause.min(left);
        log(&format!(
            "Retrying in {}s: {}",
            wait.as_secs(),
            failures.join("; ")
        ));
        sleep(wait);
        pause = (pause * 2).min(MAX_PAUSE);
    }
}

fn request(url: &str, timeout: Duration) -> Result<Response, Failure> {
    let program = which::which("curl")
        .map_err(|_| Failure::Fatal("needs `curl`, which is not installed".to_owned()))?;
    let output = Command::new(program)
        // `-q` ignores a personal .curlrc and has to come first.
        .args(["-q", "--silent", "--show-error", "--location"])
        .args(["--proto", "=https", "--proto-redir", "=https"])
        .args(["--max-time", &timeout.as_secs().max(1).to_string()])
        .args(["--max-filesize", "10485760"])
        .args(["--header", "Cache-Control: no-cache"])
        .args(["--write-out", "\n%{http_code} %{url_effective}", url])
        .output()
        .map_err(|_| Failure::Fatal("could not be requested with `curl`".to_owned()))?;
    if !output.status.success() {
        let reason = String::from_utf8_lossy(&output.stderr);
        return Err(curl_failure(output.status.code(), &reason));
    }
    parse(&String::from_utf8_lossy(&output.stdout))
        .ok_or_else(|| Failure::Transient("gave an answer `curl` did not explain".to_owned()))
}

/// curl's exit codes for problems that come and go: resolving, connecting, TLS
/// handshakes, timeouts, and replies that were cut off.
/// <https://curl.se/docs/manpage.html#EXIT>
const TRANSIENT_CURL: [i32; 9] = [5, 6, 7, 28, 35, 52, 55, 56, 92];

fn curl_failure(code: Option<i32>, stderr: &str) -> Failure {
    let mut reason: String = scrub(stderr.trim()).chars().take(MAX_REASON).collect();
    if reason.is_empty() {
        reason = "no message".to_owned();
    }
    let message = match code {
        Some(code) => format!("could not be read (curl exit {code}: {reason})"),
        None => format!("could not be read ({reason})"),
    };
    if code.is_some_and(|code| TRANSIENT_CURL.contains(&code)) {
        Failure::Transient(message)
    } else {
        Failure::Fatal(message)
    }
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

fn verify(url: &str, expected: Option<&str>, response: &Response) -> Result<(), Failure> {
    match response.status {
        200..=299 => {}
        401 | 403 => {
            return Err(Failure::Fatal(format!(
                "answered HTTP {}; check URLs must be public, so it needs no credentials",
                response.status
            )));
        }
        // Not found yet, rate limited, timed out at a proxy, or an origin error can all
        // pass once the new version has spread.
        404 | 408 | 425 | 429 | 500..=599 => {
            return Err(Failure::Transient(format!(
                "answered HTTP {}",
                response.status
            )));
        }
        status => return Err(Failure::Fatal(format!("answered HTTP {status}"))),
    }
    // A login page on another host also answers 200.
    if origin(url) != origin(&response.url) {
        return Err(Failure::Fatal(format!(
            "redirected to {}",
            origin(&response.url)
        )));
    }
    let Some(expected) = expected else {
        return Ok(());
    };
    // A cache can still serve an older page for a moment.
    let live: Value = serde_json::from_str(&response.body)
        .map_err(|_| Failure::Transient("is not JSON".to_owned()))?;
    match live["revision"].as_str() {
        Some(live) if live == expected => Ok(()),
        Some(live) => Err(Failure::Transient(format!(
            "still serves {:?}",
            live.chars().take(64).collect::<String>()
        ))),
        None => Err(Failure::Transient("has no `revision`".to_owned())),
    }
}

fn origin(url: &str) -> String {
    let host = url.strip_prefix("https://").unwrap_or(url);
    let host = host.split(['/', '?', '#']).next().unwrap_or(host);
    // Credentials in the authority never belong in a diagnostic.
    let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
    host.strip_suffix(":443")
        .unwrap_or(host)
        .to_ascii_lowercase()
}

/// The URL without credentials, a query or a fragment.
fn safe_url(url: &str) -> String {
    let (scheme, rest) = url.split_once("://").unwrap_or(("", url));
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    let authority = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let path = if path.is_empty() {
        String::new()
    } else {
        format!("/{path}")
    };
    if scheme.is_empty() {
        format!("{authority}{path}")
    } else {
        format!("{scheme}://{authority}{path}")
    }
}

/// Removes anything URL-shaped from curl's message except its origin and path.
fn scrub(text: &str) -> String {
    text.split(' ')
        .map(|word| {
            if word.contains("://") {
                safe_url(word)
            } else {
                word.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use super::*;

    const URL: &str = "https://example.com/release.json";

    fn check(expected: Option<&str>, output: &str) -> String {
        match verify(URL, expected, &parse(output).unwrap()) {
            Ok(()) => "passed".to_owned(),
            Err(failure) => failure.message().to_owned(),
        }
    }

    fn response(status: u16, body: &str) -> Response {
        Response {
            status,
            url: URL.to_owned(),
            body: body.to_owned(),
        }
    }

    /// Runs `poll` with a fake clock that advances by each pause and each request.
    fn simulate(
        limit: u64,
        answers: Vec<Result<Response, Failure>>,
    ) -> (Result<()>, usize, Vec<Duration>) {
        let now = Cell::new(Duration::ZERO);
        let answers = RefCell::new(answers.into_iter());
        let calls = Cell::new(0);
        let mut pauses = Vec::new();
        let result = poll(
            vec![(URL, Some("new"))],
            Duration::from_secs(limit),
            || now.get(),
            |_, timeout| {
                assert!((MIN_REQUEST..=MAX_REQUEST).contains(&timeout));
                calls.set(calls.get() + 1);
                now.set(now.get() + Duration::from_millis(100));
                answers
                    .borrow_mut()
                    .next()
                    .unwrap_or_else(|| Err(Failure::Transient("answered HTTP 503".to_owned())))
            },
            |pause| {
                pauses.push(pause);
                now.set(now.get() + pause);
            },
            |_| {},
        );
        (result, calls.get(), pauses)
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

    #[test]
    fn separates_transient_from_permanent_answers() {
        for status in [404, 429, 500, 502, 503] {
            assert!(matches!(
                verify(URL, None, &response(status, "")),
                Err(Failure::Transient(_))
            ));
        }
        for status in [301, 400, 401, 403, 410] {
            assert!(matches!(
                verify(URL, None, &response(status, "")),
                Err(Failure::Fatal(_))
            ));
        }
        assert!(matches!(
            verify(URL, Some("new"), &response(200, r#"{"revision":"old"}"#)),
            Err(Failure::Transient(_))
        ));
    }

    #[test]
    fn retries_transient_failures_until_the_revision_arrives() {
        let (result, calls, pauses) = simulate(
            60,
            vec![
                Err(Failure::Transient(
                    "could not be read (curl exit 28: timeout)".to_owned(),
                )),
                Ok(response(502, "")),
                Ok(response(200, r#"{"revision":"old"}"#)),
                Ok(response(200, r#"{"revision":"new"}"#)),
            ],
        );
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(calls, 4);
        assert_eq!(
            pauses,
            [2, 4, 8].map(Duration::from_secs).to_vec(),
            "pauses back off"
        );
    }

    #[test]
    fn stops_at_once_on_401_and_403() {
        for status in [401, 403] {
            let (result, calls, pauses) = simulate(60, vec![Ok(response(status, "secret body"))]);
            let error = result.unwrap_err().to_string();
            assert_eq!(calls, 1);
            assert!(pauses.is_empty());
            assert!(error.contains(&format!("HTTP {status}")), "{error}");
            assert!(error.contains("not retried"), "{error}");
            assert!(!error.contains("secret body"), "{error}");
        }
    }

    #[test]
    fn never_waits_past_the_deadline() {
        let (result, _, pauses) = simulate(10, Vec::new());
        let error = result.unwrap_err().to_string();
        assert!(error.contains("HTTP 503"), "{error}");
        assert!(error.contains("attempts"), "{error}");
        let waited: Duration = pauses.iter().sum();
        assert!(waited <= Duration::from_secs(10), "{waited:?}");
        assert!(pauses.iter().all(|pause| *pause <= MAX_PAUSE));
    }

    #[test]
    fn classifies_curl_exits() {
        assert!(matches!(
            curl_failure(Some(28), "timed out"),
            Failure::Transient(_)
        ));
        assert!(matches!(
            curl_failure(Some(6), "resolve"),
            Failure::Transient(_)
        ));
        assert!(matches!(
            curl_failure(Some(60), "bad certificate"),
            Failure::Fatal(_)
        ));
        assert!(matches!(curl_failure(None, ""), Failure::Fatal(_)));
    }

    #[test]
    fn diagnostics_drop_credentials_queries_and_fragments() {
        assert_eq!(
            safe_url("https://user:pass@example.com/a/b?token=x#frag"),
            "https://example.com/a/b"
        );
        assert_eq!(safe_url("https://example.com"), "https://example.com");
        let Failure::Fatal(message) = curl_failure(
            Some(60),
            "SSL problem with https://example.com/x?token=secret",
        ) else {
            panic!("expected a fatal failure");
        };
        assert!(!message.contains("secret"), "{message}");
        assert_eq!(origin("https://user:pw@Example.com:443/x"), "example.com");
    }
}
