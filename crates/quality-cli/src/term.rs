//! Who is reading, and what their terminal can show.
//!
//! A person at a terminal gets colors, symbols, live progress and code excerpts.
//! A coding agent gets the compact agent report, with no escapes and no animation.
//! Pipes and logs keep the plain text they always had. Agents are recognized by the
//! variables they set on the commands they run, the same way pawl recognizes them,
//! so the two tools agree on who is reading.

use std::io::IsTerminal;
use std::sync::OnceLock;

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// The cross-agent variables: `AGENT` is the agents.md proposal, `AI_AGENT` the one Vercel reads.
const NAMED: [&str; 2] = ["AGENT", "AI_AGENT"];

/// The variables each agent sets on the commands it runs. Order matters where one agent
/// sets another's variable: Amp sets `CLAUDECODE`, and Qwen Code is a Gemini CLI fork.
/// `CURSOR_TRACE_ID` is left out: Cursor sets it in the terminals people type in too.
const MARKERS: [(&str, &str); 13] = [
    ("AMP_CURRENT_THREAD_ID", "Amp"),
    ("CLAUDECODE", "Claude Code"),
    ("CLAUDE_CODE_ENTRYPOINT", "Claude Code"),
    ("CURSOR_AGENT", "Cursor"),
    ("QWEN_CODE", "Qwen Code"),
    ("GEMINI_CLI", "Gemini CLI"),
    ("CODEX_SANDBOX", "Codex"),
    ("CODEX_THREAD_ID", "Codex"),
    ("CODEX_CI", "Codex"),
    ("AUGMENT_AGENT", "Augment"),
    ("CLINE_ACTIVE", "Cline"),
    ("OPENCODE_CLIENT", "OpenCode"),
    ("ANTIGRAVITY_AGENT", "Antigravity"),
];

fn off(value: Option<&str>) -> bool {
    value.is_none_or(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "" | "0" | "false" | "no"
        )
    })
}

fn named(value: &str) -> String {
    if value == "1" || value == "true" {
        "an agent".to_owned()
    } else {
        value.to_owned()
    }
}

/// The coding agent running Quality, or `None` for a person. `QUALITY_AGENT=0` says a
/// person is running it whatever else is set; `QUALITY_AGENT=1` says an agent is.
pub fn detect_agent(env: impl Fn(&str) -> Option<String>) -> Option<String> {
    if let Some(own) = env("QUALITY_AGENT") {
        return (!off(Some(&own))).then(|| named(&own));
    }
    for variable in NAMED {
        if let Some(value) = env(variable).filter(|value| !off(Some(value))) {
            return Some(named(&value));
        }
    }
    MARKERS
        .iter()
        .find(|(variable, _)| !off(env(variable).as_deref()))
        .map(|(_, agent)| (*agent).to_owned())
}

/// 0: no color, 1: the 16 basic colors, 2: 256 colors, 3: true color.
pub fn color_level(env: &impl Fn(&str) -> Option<String>, tty: bool) -> u8 {
    if env("NO_COLOR").is_some_and(|value| !value.is_empty()) {
        return 0;
    }
    if let Some(force) = env("FORCE_COLOR") {
        match force.as_str() {
            "0" | "false" => return 0,
            "2" => return 2,
            "3" => return 3,
            _ if !tty => return 1,
            _ => {}
        }
    }
    if !tty || env("TERM").as_deref() == Some("dumb") {
        return 0;
    }
    if matches!(env("COLORTERM").as_deref(), Some("truecolor" | "24bit"))
        || matches!(
            env("TERM_PROGRAM").as_deref(),
            Some("iTerm.app" | "WezTerm" | "vscode" | "ghostty" | "zed")
        )
        || env("WT_SESSION").is_some()
    {
        return 3;
    }
    if env("TERM").is_some_and(|term| term.contains("256")) {
        2
    } else {
        1
    }
}

fn unicode_supported(env: &impl Fn(&str) -> Option<String>) -> bool {
    if cfg!(windows) {
        env("WT_SESSION").is_some()
            || env("TERM_PROGRAM").as_deref() == Some("vscode")
            || env("TERMINAL_EMULATOR").as_deref() == Some("JetBrains-JediTerm")
    } else {
        env("TERM").as_deref() != Some("linux")
    }
}

/// The exit status of a run whose reader left early, as in `quality impact plan | head`:
/// what a shell reports for a command that a closed pipe ends.
const READER_LEFT_STATUS: i32 = if cfg!(unix) { 141 } else { 1 };

/// Whether a panic message is the one Rust's print macros raise when the other end of
/// standard output or standard error has closed.
fn reader_left(message: &str) -> bool {
    #[cfg(unix)]
    let codes = [libc::EPIPE];
    // ERROR_BROKEN_PIPE and ERROR_NO_DATA.
    #[cfg(not(unix))]
    let codes = [109, 232];
    message.starts_with("failed printing to std")
        && codes
            .iter()
            .any(|code| message.ends_with(&format!("(os error {code})")))
}

/// Ends the run quietly when its reader closes the pipe, the way other command-line tools
/// do, instead of reporting a panic. Every other panic is reported as before.
pub fn exit_quietly_when_the_reader_leaves() {
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let payload = info.payload();
        let message = payload
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| payload.downcast_ref::<&str>().copied())
            .unwrap_or_default();
        if reader_left(message) {
            std::process::exit(READER_LEFT_STATUS);
        }
        report(info);
    }));
}

/// How Quality talks to whoever runs it, worked out once per run.
#[derive(Clone, Debug)]
pub struct Terminal {
    /// The agent running Quality, or `None` for a person.
    pub agent: Option<String>,
    /// The full view for a person: symbols, colors where allowed, and code excerpts.
    pub rich: bool,
    /// Live progress, redrawn in place: a person watching a terminal, outside CI.
    pub animate: bool,
    pub style: Style,
    pub symbols: &'static Symbols,
    /// The columns to lay the report out in, kept between 40 and 120.
    pub width: usize,
    /// The columns the terminal really has. Live progress fits its lines to these, since
    /// a line that wraps would leave rows behind when the board is redrawn.
    pub columns: usize,
}

/// The most columns a tool's name takes in a list before it is cut with an ellipsis. The
/// live view, the report, and the doctor share it, so a name looks the same in each.
pub const NAME_WIDTH: usize = 28;

/// Below this many columns the live view has no room for its rows, so it stays off.
const LIVE_COLUMNS: usize = 20;

impl Terminal {
    pub fn detect(
        env: impl Fn(&str) -> Option<String>,
        stdout_tty: bool,
        stderr_tty: bool,
    ) -> Self {
        let agent = detect_agent(&env);
        let ci = !off(env("CI").as_deref());
        let level = if agent.is_none() {
            color_level(&env, stdout_tty)
        } else {
            0
        };
        // A person who forces colors into a pipe, as some CI setups do, still gets the full view.
        let rich =
            agent.is_none() && env("TERM").as_deref() != Some("dumb") && (stdout_tty || level > 0);
        let columns = env("COLUMNS")
            .and_then(|value| value.trim().parse::<usize>().ok())
            .filter(|columns| *columns > 0)
            .or_else(terminal_columns)
            .unwrap_or(80);
        Self {
            agent,
            rich,
            animate: rich && stderr_tty && !ci && columns >= LIVE_COLUMNS,
            style: Style { level },
            symbols: if rich && unicode_supported(&env) {
                &UNICODE
            } else {
                &ASCII
            },
            width: columns.clamp(40, 120),
            columns,
        }
    }
}

/// What a line of a short report says about its item.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mark {
    Pass,
    Fail,
    Warn,
    Skip,
}

impl Terminal {
    /// The mark that starts a report line: the full view's symbol in its color for a
    /// person, and the plain mark pipes and logs have always shown.
    pub fn mark(&self, mark: Mark) -> String {
        if !self.rich {
            return match mark {
                Mark::Pass => "✓",
                Mark::Fail => "✗",
                Mark::Warn => "!",
                Mark::Skip => "–",
            }
            .to_owned();
        }
        match mark {
            Mark::Pass => self.style.accent(self.symbols.tick),
            Mark::Fail => self.style.red(self.symbols.cross),
            Mark::Warn => self.style.yellow(self.symbols.warning),
            Mark::Skip => self.style.dim(self.symbols.skip),
        }
    }
}

#[cfg(unix)]
fn terminal_columns() -> Option<usize> {
    // SAFETY: TIOCGWINSZ only writes into the zeroed `winsize` it is given.
    unsafe {
        let mut size: libc::winsize = std::mem::zeroed();
        for descriptor in [libc::STDOUT_FILENO, libc::STDERR_FILENO] {
            if libc::ioctl(descriptor, libc::TIOCGWINSZ, &mut size) == 0 && size.ws_col > 0 {
                return Some(usize::from(size.ws_col));
            }
        }
    }
    None
}

#[cfg(not(unix))]
fn terminal_columns() -> Option<usize> {
    None
}

/// The terminal of this run.
pub fn terminal() -> &'static Terminal {
    static TERMINAL: OnceLock<Terminal> = OnceLock::new();
    TERMINAL.get_or_init(|| {
        Terminal::detect(
            |name| std::env::var(name).ok(),
            std::io::stdout().is_terminal(),
            std::io::stderr().is_terminal(),
        )
    })
}

/// Paints text for a color level. Each paint closes only what it opened, so a dim
/// word inside a red line keeps the rest of the line red. Level 0 paints nothing.
#[derive(Clone, Copy, Debug)]
pub struct Style {
    pub level: u8,
}

impl Style {
    fn sgr(self, open: &str, close: &str, text: &str) -> String {
        if self.level == 0 || text.is_empty() {
            text.to_owned()
        } else {
            format!("\u{1b}[{open}m{text}\u{1b}[{close}m")
        }
    }

    pub fn bold(self, text: &str) -> String {
        self.sgr("1", "22", text)
    }

    pub fn dim(self, text: &str) -> String {
        self.sgr("2", "22", text)
    }

    pub fn red(self, text: &str) -> String {
        self.sgr("31", "39", text)
    }

    pub fn yellow(self, text: &str) -> String {
        self.sgr("33", "39", text)
    }

    pub fn gray(self, text: &str) -> String {
        self.sgr("90", "39", text)
    }

    /// Quality's sky blue, #59c5f7: exact in true color, the nearest of 256, or bright cyan.
    pub fn accent(self, text: &str) -> String {
        let open = match self.level {
            3 => "38;2;89;197;247",
            2 => "38;5;81",
            _ => "96",
        };
        self.sgr(open, "39", text)
    }

    /// Dark text on Quality's blue, for its name and a passing run.
    pub fn accent_badge(self, text: &str) -> String {
        let open = match self.level {
            3 => "1;48;2;89;197;247;38;2;8;17;26",
            2 => "1;48;5;81;38;5;232",
            _ => "1;106;30",
        };
        self.sgr(open, "22;39;49", text)
    }

    pub fn error_badge(self, text: &str) -> String {
        self.sgr("1;41;97", "22;39;49", text)
    }
}

/// The marks of the full view, in Unicode or in ASCII.
#[derive(Debug)]
pub struct Symbols {
    pub tick: &'static str,
    pub cross: &'static str,
    pub warning: &'static str,
    pub info: &'static str,
    pub skip: &'static str,
    pub arrow: &'static str,
    pub bar: &'static str,
    pub waiting: &'static str,
    pub spinner: [&'static str; 4],
}

pub static UNICODE: Symbols = Symbols {
    tick: "✔",
    cross: "✖",
    warning: "▲",
    info: "●",
    skip: "–",
    arrow: "→",
    bar: "│",
    waiting: "○",
    spinner: ["◒", "◐", "◓", "◑"],
};

pub static ASCII: Symbols = Symbols {
    tick: "v",
    cross: "x",
    warning: "!",
    info: "*",
    skip: "-",
    arrow: "->",
    bar: "|",
    waiting: "o",
    spinner: ["-", "\\", "|", "/"],
};

/// A command and its arguments as a person would type them: an argument with spaces,
/// quotes, or other shell characters is single-quoted.
pub fn command_line(command: &str, args: &[String]) -> String {
    let quote = |word: &str| -> String {
        let plain = !word.is_empty()
            && word
                .chars()
                .all(|character| character.is_alphanumeric() || "-_./:=@%+,^".contains(character));
        if plain {
            word.to_owned()
        } else {
            format!("'{}'", word.replace('\'', "'\\''"))
        }
    };
    std::iter::once(command)
        .chain(args.iter().map(String::as_str))
        .map(quote)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Up to `limit` items joined by commas, then how many more there are.
pub fn sample(items: &[&str], limit: usize) -> String {
    let shown = items
        .iter()
        .take(limit)
        .copied()
        .collect::<Vec<_>>()
        .join(", ");
    match items.len().saturating_sub(limit) {
        0 => shown,
        more => format!("{shown}, and {more} more"),
    }
}

/// A count and its noun, with an `s` unless the count is one: `1 file`, `2 files`.
pub fn plural(count: usize, word: &str) -> String {
    format!("{count} {word}{}", if count == 1 { "" } else { "s" })
}

/// Text without its color escapes.
pub fn strip_ansi(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(character) = chars.next() {
        if character == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            for next in chars.by_ref() {
                if ('@'..='~').contains(&next) {
                    break;
                }
            }
        } else {
            plain.push(character);
        }
    }
    plain
}

/// The terminal cells a character takes: two for a wide one such as 漢, none for a
/// combining mark or a control character.
fn cells(character: char) -> usize {
    character.width().unwrap_or(0)
}

/// How many columns the text takes, leaving its escapes out. Columns are terminal
/// cells, so a wide character such as 漢 counts twice.
pub fn visible_width(text: &str) -> usize {
    strip_ansi(text).width()
}

/// Pad text to a width by what shows, so colored text lines up with plain text.
pub fn pad(text: &str, width: usize) -> String {
    let shown = visible_width(text);
    format!("{text}{}", " ".repeat(width.saturating_sub(shown)))
}

/// Keep plain text to a width in columns, ending it with an ellipsis when it is cut.
pub fn truncate(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_owned();
    }
    let room = width.saturating_sub("…".width());
    let mut used = 0;
    let kept: String = text
        .chars()
        .take_while(|character| {
            used += cells(*character);
            used <= room
        })
        .collect();
    format!("{kept}…")
}

/// Break plain text into lines of at most `width` columns at spaces. A word longer than
/// the width gets a line of its own.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        if !line.is_empty() && line.width() + 1 + word.width() > width {
            lines.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// The line a diagnostic points at, with a mark under the token at its column:
///
/// ```text
///     12 │   let value = unused;
///        │       ^^^^^
/// ```
///
/// Empty when the line is not in the source or is blank. Tabs count as two columns, a
/// wide character such as 漢 as the two it takes on screen, and a line wider than the
/// room is cut around the column.
pub fn code_frame(
    source: &str,
    line: u64,
    column: Option<u64>,
    width: usize,
    style: Style,
    symbols: &Symbols,
    paint: impl Fn(&str) -> String,
) -> Vec<String> {
    let Some(raw) = usize::try_from(line)
        .ok()
        .filter(|line| *line >= 1)
        .and_then(|line| source.lines().nth(line - 1))
    else {
        return Vec::new();
    };
    if raw.trim().is_empty() {
        return Vec::new();
    }
    let text: Vec<char> = raw.trim_end().replace('\t', "  ").chars().collect();
    let before: usize = raw
        .chars()
        .take(column.map_or(0, |column| column.saturating_sub(1) as usize))
        .map(|character| if character == '\t' { 2 } else { 1 })
        .sum();
    let indent = text
        .iter()
        .take_while(|character| character.is_whitespace())
        .count();
    let at = before
        .min(text.len())
        .max(if column.is_none() { indent } else { 0 });
    let at = if at < indent && text[..at].iter().all(|character| character.is_whitespace()) {
        indent
    } else {
        at
    };
    let at = at.min(text.len());
    let span = token_length(&text[at..]).max(1);
    // Positions above are characters, for slicing; what lines up on screen is cells.
    let widths: Vec<usize> = text.iter().map(|character| cells(*character)).collect();
    let cells_in = |from: usize, to: usize| -> usize { widths[from..to].iter().sum() };
    let number = line.to_string();
    let room = width.saturating_sub(number.len() + 10).max(20);
    let start = if cells_in(0, text.len()) > room {
        // A third of the room before the token, unless the end of the line fills the room.
        let mut start = at;
        let mut before_token = 0;
        while start > 0 && before_token + widths[start - 1] <= room / 3 {
            start -= 1;
            before_token += widths[start];
        }
        let mut tail_start = text.len();
        let mut tail = 0;
        while tail_start > 0 && tail < room {
            tail_start -= 1;
            tail += widths[tail_start];
        }
        start.min(tail_start)
    } else {
        0
    };
    let lead = if start > 0 { "…" } else { "" };
    let shown: String = text[start..].iter().collect();
    let shown = format!("{lead}{}", truncate(&shown, room - lead.width()));
    let offset = cells_in(start, at) + lead.width();
    let token = cells_in(at, (at + span).min(text.len()));
    let marks = token.min(room.saturating_sub(offset)).max(1);
    let bar = style.gray(symbols.bar);
    vec![
        format!("      {} {bar} {shown}", style.dim(&number)),
        format!(
            "      {} {bar} {}{}",
            " ".repeat(number.len()),
            " ".repeat(offset),
            paint(&"^".repeat(marks))
        ),
    ]
}

/// The token at the start of the text: a word, a quoted string, or a run of operators.
fn token_length(text: &[char]) -> usize {
    let Some(first) = text.first() else {
        return 0;
    };
    let word = |character: &char| {
        character.is_alphanumeric() || matches!(character, '_' | '$' | '#' | '@')
    };
    if word(first) {
        return text.iter().take_while(|character| word(character)).count();
    }
    if matches!(first, '\'' | '"' | '`') {
        return text[1..]
            .iter()
            .position(|character| character == first)
            .map_or(1, |end| end + 2);
    }
    let operator = |character: &char| "-+*/%=!<>&|^?:".contains(*character);
    text.iter()
        .take_while(|character| operator(character))
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: BTreeMap<String, String> = pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect();
        move |name| map.get(name).cloned()
    }

    #[test]
    fn knows_coding_agents_by_the_variables_they_set() {
        assert_eq!(detect_agent(env(&[])), None);
        assert_eq!(
            detect_agent(env(&[("CLAUDECODE", "1")])).as_deref(),
            Some("Claude Code")
        );
        assert_eq!(
            detect_agent(env(&[("CURSOR_AGENT", "1")])).as_deref(),
            Some("Cursor")
        );
        assert_eq!(
            detect_agent(env(&[("CODEX_THREAD_ID", "t")])).as_deref(),
            Some("Codex")
        );
        assert_eq!(
            detect_agent(env(&[("AMP_CURRENT_THREAD_ID", "t"), ("CLAUDECODE", "1")])).as_deref(),
            Some("Amp")
        );
        assert_eq!(
            detect_agent(env(&[("AGENT", "goose")])).as_deref(),
            Some("goose")
        );
        assert_eq!(
            detect_agent(env(&[("AI_AGENT", "1")])).as_deref(),
            Some("an agent")
        );
        assert_eq!(detect_agent(env(&[("AGENT", "0")])), None);
        assert_eq!(detect_agent(env(&[("CURSOR_TRACE_ID", "t")])), None);
        assert_eq!(
            detect_agent(env(&[("CLAUDECODE", "1"), ("QUALITY_AGENT", "0")])),
            None
        );
        assert_eq!(
            detect_agent(env(&[("QUALITY_AGENT", "1")])).as_deref(),
            Some("an agent")
        );
    }

    #[test]
    fn follows_no_color_force_color_and_the_terminal() {
        assert_eq!(color_level(&env(&[]), true), 1);
        assert_eq!(color_level(&env(&[("TERM", "xterm-256color")]), true), 2);
        assert_eq!(color_level(&env(&[("COLORTERM", "truecolor")]), true), 3);
        assert_eq!(color_level(&env(&[("NO_COLOR", "1")]), true), 0);
        assert_eq!(color_level(&env(&[("NO_COLOR", "")]), true), 1);
        assert_eq!(color_level(&env(&[]), false), 0);
        assert_eq!(color_level(&env(&[("FORCE_COLOR", "1")]), false), 1);
        assert_eq!(color_level(&env(&[("TERM", "dumb")]), true), 0);
    }

    #[test]
    fn gives_people_the_full_view_and_agents_and_pipes_plain_text() {
        let person = Terminal::detect(env(&[("TERM", "xterm-256color")]), true, true);
        assert!(person.rich && person.animate && person.agent.is_none());
        let agent = Terminal::detect(env(&[("CLAUDECODE", "1")]), true, true);
        assert!(!agent.rich && !agent.animate && agent.style.level == 0);
        let pipe = Terminal::detect(env(&[]), false, false);
        assert!(!pipe.rich);
        let ci = Terminal::detect(env(&[("CI", "true")]), true, true);
        assert!(ci.rich && !ci.animate);
        let forced = Terminal::detect(env(&[("FORCE_COLOR", "1")]), false, false);
        assert!(forced.rich && !forced.animate);
    }

    #[test]
    fn keeps_the_real_column_count_for_live_progress() {
        let narrow = Terminal::detect(env(&[("COLUMNS", "30")]), true, true);
        assert_eq!((narrow.width, narrow.columns), (40, 30));
        assert!(narrow.animate);
        let wide = Terminal::detect(env(&[("COLUMNS", "200")]), true, true);
        assert_eq!((wide.width, wide.columns), (120, 200));
        let tiny = Terminal::detect(env(&[("COLUMNS", "12")]), true, true);
        assert_eq!(tiny.columns, 12);
        assert!(tiny.rich && !tiny.animate, "no room for the live rows");
    }

    #[test]
    fn measures_wide_characters_by_the_cells_they_take() {
        assert_eq!(visible_width("漢字"), 4);
        assert_eq!(visible_width(&Style { level: 1 }.red("名前 ok")), 7);
        assert_eq!(pad("漢字", 6), "漢字  ");
        assert_eq!(truncate("漢字漢字漢字", 5), "漢字…");
        assert_eq!(truncate("漢字漢字漢字", 6), "漢字…");
        assert_eq!(truncate("漢字", 4), "漢字");
        assert!(visible_width(&truncate("a漢字漢字漢字", 6)) <= 6);
        assert_eq!(wrap("漢字 漢字 漢字", 9), ["漢字 漢字", "漢字"]);
    }

    #[test]
    fn puts_the_caret_under_a_token_after_wide_characters() {
        let style = Style { level: 0 };
        let frame = |source: &str, line, column, width| {
            code_frame(source, line, column, width, style, &UNICODE, |text| {
                text.to_owned()
            })
        };
        assert_eq!(
            frame("let 名前 = 1;", 1, Some(5), 80),
            vec!["      1 │ let 名前 = 1;", "        │     ^^^^"]
        );
        assert_eq!(
            frame("名前 = unused;", 1, Some(6), 80)[1],
            "        │        ^^^^^^"
        );
        // A long line of wide characters is cut by the cells it takes, around the token.
        let source = format!("{} target {}", "漢".repeat(40), "字".repeat(40));
        let lines = frame(&source, 1, Some(42), 40);
        let room = 40 - 11;
        let shown = lines[0].split("│ ").nth(1).unwrap_or_default();
        assert!(visible_width(shown) <= room, "{shown}");
        let caret = lines[1].split("│ ").nth(1).unwrap_or_default();
        let offset = caret.len() - caret.trim_start().len();
        let before: String = shown
            .chars()
            .take_while(|character| *character != 't')
            .collect();
        assert_eq!(offset, visible_width(&before), "{lines:?}");
        assert_eq!(caret.trim_start(), "^^^^^^");
    }

    #[test]
    fn paints_and_measures_text() {
        let style = Style { level: 1 };
        assert_eq!(style.red("a"), "\u{1b}[31ma\u{1b}[39m");
        assert_eq!(Style { level: 0 }.accent_badge(" quality "), " quality ");
        assert_eq!(strip_ansi(&style.bold(&style.red("x"))), "x");
        assert_eq!(visible_width(&format!("{} two", style.red("✖"))), 5);
        assert_eq!(pad(&style.red("ab"), 4), format!("{}  ", style.red("ab")));
        assert_eq!(truncate("abcdefgh", 5), "abcd…");
    }

    #[test]
    fn command_lines_quote_only_what_a_shell_would_split() {
        let args = |words: &[&str]| {
            words
                .iter()
                .map(|word| (*word).to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            command_line("pnpm", &args(&["run", "check", "--filter=@quality/cli"])),
            "pnpm run check --filter=@quality/cli"
        );
        assert_eq!(
            command_line("sh", &args(&["-c", "echo it's done", ""])),
            "sh -c 'echo it'\\''s done' ''"
        );
    }

    #[test]
    fn recognizes_a_closed_reader_only() {
        let closed = std::io::Error::from(std::io::ErrorKind::BrokenPipe);
        assert!(!reader_left(&format!(
            "failed printing to stdout: {closed}"
        )));
        #[cfg(unix)]
        {
            let closed = std::io::Error::from_raw_os_error(libc::EPIPE);
            assert!(reader_left(&format!("failed printing to stdout: {closed}")));
            assert!(reader_left(&format!("failed printing to stderr: {closed}")));
        }
        assert!(!reader_left(
            "index out of bounds: the len is 0 but the index is 0"
        ));
        let full = std::io::Error::from_raw_os_error(28);
        assert!(!reader_left(&format!("failed printing to stdout: {full}")));
    }

    #[test]
    fn marks_follow_the_view() {
        let plain = Terminal::detect(env(&[]), false, false);
        assert_eq!(plain.mark(Mark::Pass), "✓");
        assert_eq!(plain.mark(Mark::Skip), "–");
        let person = Terminal::detect(env(&[("TERM", "xterm-256color")]), true, true);
        assert_eq!(strip_ansi(&person.mark(Mark::Fail)), "✖");
        assert_ne!(
            person.mark(Mark::Fail),
            "✖",
            "a person sees the mark in color"
        );
        let console = Terminal::detect(env(&[("TERM", "linux")]), true, true);
        assert_eq!(strip_ansi(&console.mark(Mark::Pass)), "v");
    }

    #[test]
    fn samples_and_plurals_read_as_text() {
        assert_eq!(sample(&["a", "b"], 3), "a, b");
        assert_eq!(sample(&["a", "b", "c", "d", "e"], 3), "a, b, c, and 2 more");
        assert_eq!(plural(1, "file"), "1 file");
        assert_eq!(plural(0, "file"), "0 files");
        assert_eq!(plural(2, "tool"), "2 tools");
    }

    #[test]
    fn marks_the_token_a_diagnostic_points_at() {
        let style = Style { level: 0 };
        let frame = |source: &str, line, column| {
            code_frame(source, line, column, 80, style, &UNICODE, |text| {
                text.to_owned()
            })
        };
        assert_eq!(
            frame("let unused = 1;\n", 1, Some(5)),
            vec!["      1 │ let unused = 1;", "        │     ^^^^^^"]
        );
        assert_eq!(
            frame("\tif a == b {}", 1, Some(7))[1],
            "        │        ^^"
        );
        assert_eq!(frame("  // TODO", 1, Some(1))[1], "        │   ^^");
        assert!(frame("a\n", 3, Some(1)).is_empty());
        assert_eq!(frame("say \"hi\" now", 1, Some(5))[1], "        │     ^^^^");
    }

    #[test]
    fn wrap_breaks_at_spaces_and_keeps_long_words_whole() {
        assert_eq!(
            wrap("Not used here: SwiftLint, SwiftFormat, Android Lint", 20),
            [
                "Not used here:",
                "SwiftLint,",
                "SwiftFormat, Android",
                "Lint"
            ]
        );
        assert_eq!(wrap("a lengthiest b", 4), ["a", "lengthiest", "b"]);
        assert!(wrap("  ", 10).is_empty());
    }
}
