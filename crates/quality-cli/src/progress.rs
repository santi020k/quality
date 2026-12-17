//! Live progress for a person watching a run: one line per tool, redrawn in place on
//! standard error while the tools run, and cleared before the report is printed.
//!
//! ```text
//! ◐ Checking  3 of 5 done
//!   ✔ Cargo fmt      0.31s
//!   ✔ Clippy         2.40s
//!   ◓ Astro Check    1.2s
//!   ○ CSpell
//! ```
//!
//! The runner reports what happens through `plan`, `started` and `finished`. Nothing is
//! drawn unless `start` was called, which the CLI does only for a person at a terminal.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crate::term::Terminal;

#[derive(Clone, Copy, PartialEq)]
enum State {
    Waiting,
    Running(Instant),
    Passed(u128),
    Cached,
    Failed(u128),
    Skipped,
}

struct Board {
    verb: &'static str,
    tools: Vec<(String, String, State)>,
    frame: usize,
    drawn: usize,
}

static BOARD: Mutex<Option<Board>> = Mutex::new(None);

/// The live view; dropping it stops the redraws and erases what was drawn.
pub struct Live {
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

/// Start the live view when the terminal is a person's, outside CI.
pub fn start(term: &'static Terminal, verb: &'static str) -> Option<Live> {
    if !term.animate {
        return None;
    }
    *BOARD.lock().unwrap_or_else(PoisonError::into_inner) = Some(Board {
        verb,
        tools: Vec::new(),
        frame: 0,
        drawn: 0,
    });
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    let thread = thread::Builder::new()
        .name("quality-progress".to_owned())
        .spawn(move || {
            while !flag.load(Ordering::Relaxed) {
                draw(term);
                thread::sleep(Duration::from_millis(80));
            }
        })
        .ok()?;
    Some(Live {
        stop,
        thread: Some(thread),
    })
}

impl Drop for Live {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let mut board = BOARD.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(board) = board.take() {
            erase(board.drawn);
        }
    }
}

fn with_board(change: impl FnOnce(&mut Board)) {
    if let Some(board) = BOARD
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_mut()
    {
        change(board);
    }
}

/// The tools the run will start, by id and name.
pub fn plan<'a>(tools: impl Iterator<Item = (&'a str, &'a str)>) {
    with_board(|board| {
        board.tools = tools
            .map(|(id, name)| (id.to_owned(), name.to_owned(), State::Waiting))
            .collect();
    });
}

fn set(id: &str, state: State) {
    with_board(|board| {
        if let Some(entry) = board.tools.iter_mut().find(|entry| entry.0 == id) {
            entry.2 = state;
        }
    });
}

pub fn started(id: &str) {
    set(id, State::Running(Instant::now()));
}

pub fn finished(id: &str, passed: bool, duration_ms: u128, cached: bool) {
    set(
        id,
        match (passed, cached) {
            (true, true) => State::Cached,
            (true, false) => State::Passed(duration_ms),
            (false, _) => State::Failed(duration_ms),
        },
    );
}

pub fn skipped(id: &str) {
    set(id, State::Skipped);
}

/// Writes a line to standard error without corrupting the live view: the board
/// is erased, the line printed in its place, and the next frame draws below it.
pub fn note(message: &str) {
    let mut guard = BOARD.lock().unwrap_or_else(PoisonError::into_inner);
    let mut stderr = std::io::stderr().lock();
    if let Some(board) = guard.as_mut() {
        if board.drawn > 0 {
            let _ = write!(stderr, "\u{1b}[{}A\r\u{1b}[0J", board.drawn);
            board.drawn = 0;
        }
    }
    let _ = writeln!(stderr, "{message}");
    let _ = stderr.flush();
}

fn erase(lines: usize) {
    if lines > 0 {
        let mut stderr = std::io::stderr().lock();
        let _ = write!(stderr, "\u{1b}[{lines}A\r\u{1b}[0J");
        let _ = stderr.flush();
    }
}

/// At most this many tools are listed while running; the rest are counted.
const SHOWN: usize = 12;

fn draw(term: &Terminal) {
    let mut guard = BOARD.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(board) = guard.as_mut() else {
        return;
    };
    if board.tools.is_empty() {
        return;
    }
    let lines = render(board, term);
    let mut stderr = std::io::stderr().lock();
    if board.drawn > 0 {
        let _ = write!(stderr, "\u{1b}[{}A\r\u{1b}[0J", board.drawn);
    }
    let _ = writeln!(stderr, "{}", lines.join("\n"));
    let _ = stderr.flush();
    board.drawn = lines.len();
}

/// The lines of the next frame, each short enough for the terminal not to wrap it:
/// erasing counts lines, so a wrapped one would leave a row behind on every redraw.
fn render(board: &mut Board, term: &Terminal) -> Vec<String> {
    let (style, symbols) = (term.style, term.symbols);
    let spin = symbols.spinner[board.frame % symbols.spinner.len()];
    board.frame += 1;
    let done = board
        .tools
        .iter()
        .filter(|entry| !matches!(entry.2, State::Waiting | State::Running(_)))
        .count();
    let width = board
        .tools
        .iter()
        .map(|entry| crate::term::visible_width(&entry.1))
        .max()
        .unwrap_or(0)
        .min(crate::term::NAME_WIDTH);
    let mut lines = vec![format!(
        "{} {}  {}",
        style.accent(spin),
        style.bold(board.verb),
        style.dim(&format!("{done} of {} done", board.tools.len()))
    )];
    // Running and failed tools first, so what matters stays in view in a long list.
    let mut order: Vec<&(String, String, State)> = board.tools.iter().collect();
    order.sort_by_key(|entry| match entry.2 {
        State::Failed(_) => 0,
        State::Running(_) => 1,
        State::Waiting => 2,
        _ => 3,
    });
    for entry in order.iter().take(SHOWN) {
        let name = crate::term::truncate(&entry.1, width);
        let (mark, detail) = match entry.2 {
            State::Waiting => (style.dim(symbols.waiting), String::new()),
            State::Running(since) => (
                style.accent(spin),
                style.dim(&format!("{:.1}s", since.elapsed().as_secs_f64())),
            ),
            State::Passed(ms) => (style.accent(symbols.tick), style.dim(&seconds(ms))),
            State::Cached => (style.accent(symbols.tick), style.dim("cached")),
            State::Failed(ms) => (style.red(symbols.cross), style.dim(&seconds(ms))),
            State::Skipped => (style.dim(symbols.skip), style.dim("skipped")),
        };
        lines.push(format!(
            "  {mark} {}  {detail}",
            crate::term::pad(&name, width)
        ));
    }
    if board.tools.len() > SHOWN {
        lines.push(style.dim(&format!("  and {} more", board.tools.len() - SHOWN)));
    }
    lines
        .into_iter()
        .map(|line| fit(&line, term.columns.saturating_sub(1)))
        .collect()
}

/// Keep a painted line within the terminal, so the count of lines to redraw stays right.
fn fit(line: &str, width: usize) -> String {
    if crate::term::visible_width(line) <= width {
        line.to_owned()
    } else {
        crate::term::truncate(&crate::term::strip_ansi(line), width)
    }
}

fn seconds(ms: u128) -> String {
    format!("{:.2}s", ms as f64 / 1000.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_clears_the_board_so_the_next_frame_draws_below_it() {
        *BOARD.lock().unwrap_or_else(PoisonError::into_inner) = Some(Board {
            verb: "Checking",
            tools: Vec::new(),
            frame: 0,
            drawn: 3,
        });
        note("Warning: example");
        let drawn = BOARD
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .map(|board| board.drawn);
        assert_eq!(drawn, Some(0));
    }

    #[test]
    fn rows_fit_a_terminal_narrower_than_the_report_layout() {
        let term = Terminal {
            agent: None,
            rich: true,
            animate: true,
            style: crate::term::Style { level: 1 },
            symbols: &crate::term::UNICODE,
            width: 40,
            columns: 30,
        };
        let mut board = Board {
            verb: "Checking",
            tools: [
                (
                    "lint",
                    "A lint task with a rather long name",
                    State::Waiting,
                ),
                (
                    "format",
                    "整形チェックと静的解析のタスク",
                    State::Passed(1_250),
                ),
                ("types", "Types", State::Failed(310)),
            ]
            .into_iter()
            .map(|(id, name, state)| (id.to_owned(), name.to_owned(), state))
            .collect(),
            frame: 0,
            drawn: 0,
        };
        let lines = render(&mut board, &term);
        assert_eq!(lines.len(), 4);
        for line in &lines {
            assert!(
                crate::term::visible_width(line) < term.columns,
                "{line:?} would wrap in {} columns",
                term.columns
            );
        }
    }
}
