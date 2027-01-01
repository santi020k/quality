//! Optional "still running" notices for slow deployment phases, from `--warn-after`.
//!
//! A notice names only the phase and the target IDs from `quality.yml`, never a command,
//! its arguments, output, or URLs. It goes to standard error, so a JSON report keeps
//! standard output, and it never stops or fails the phase it watches.

use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Reports a phase every `after` while it runs. Dropping it stops the timer at once and
/// waits for its thread, so no notice follows the end of the phase.
pub struct Watch {
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Watch {
    /// Watches `phase` for `subject`, such as a target ID. Does nothing without `after`.
    pub fn start(after: Option<Duration>, phase: &str, subject: &str) -> Self {
        Self::with_sink(after, phase, subject, |line| eprintln!("{line}"))
    }

    fn with_sink(
        after: Option<Duration>,
        phase: &str,
        subject: &str,
        sink: impl Fn(String) + Send + 'static,
    ) -> Self {
        let Some(after) = after.filter(|after| !after.is_zero()) else {
            return Self {
                stop: None,
                thread: None,
            };
        };
        let (stop, stopped) = mpsc::channel::<()>();
        let (phase, subject) = (phase.to_owned(), subject.to_owned());
        let started = Instant::now();
        let thread = std::thread::Builder::new()
            .name("quality-deploy-watch".to_owned())
            .spawn(move || {
                while let Err(RecvTimeoutError::Timeout) = stopped.recv_timeout(after) {
                    sink(notice(&phase, &subject, started.elapsed()));
                }
            })
            .ok();
        Self {
            stop: Some(stop),
            thread,
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // Closing the channel wakes the timer, which then ends.
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn notice(phase: &str, subject: &str, elapsed: Duration) -> String {
    format!(
        "[{subject}] Still running {phase} after {}s. Publication continues.",
        elapsed.as_secs()
    )
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    fn collect() -> (Arc<Mutex<Vec<String>>>, impl Fn(String) + Send + 'static) {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let sink = {
            let lines = Arc::clone(&lines);
            move |line: String| lines.lock().unwrap().push(line)
        };
        (lines, sink)
    }

    #[test]
    fn reports_a_slow_phase_and_stops_when_it_ends() {
        let (lines, sink) = collect();
        let watch = Watch::with_sink(
            Some(Duration::from_millis(20)),
            "publish step 1",
            "web",
            sink,
        );
        std::thread::sleep(Duration::from_millis(90));
        let stopping = Instant::now();
        drop(watch);
        assert!(stopping.elapsed() < Duration::from_secs(1));
        let count = lines.lock().unwrap().len();
        assert!(count >= 1, "{:?}", lines.lock().unwrap());
        assert!(lines.lock().unwrap()[0].starts_with("[web] Still running publish step 1 after "));
        std::thread::sleep(Duration::from_millis(60));
        assert_eq!(lines.lock().unwrap().len(), count);
    }

    #[test]
    fn stays_quiet_without_a_threshold_or_for_a_fast_phase() {
        let (lines, sink) = collect();
        drop(Watch::with_sink(None, "verify", "web", sink));
        let (fast, sink) = collect();
        drop(Watch::with_sink(
            Some(Duration::from_secs(60)),
            "verify",
            "web",
            sink,
        ));
        assert!(lines.lock().unwrap().is_empty());
        assert!(fast.lock().unwrap().is_empty());
    }

    #[test]
    fn a_notice_names_only_the_phase_target_and_whole_seconds() {
        assert_eq!(
            notice("verify", "docs", Duration::from_millis(61_900)),
            "[docs] Still running verify after 61s. Publication continues."
        );
    }
}
