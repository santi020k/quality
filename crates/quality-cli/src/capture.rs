//! Bounded capture of a child's output without blocking on its pipes.

use std::io::{self, Read};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

/// How long to wait for the end of a stream after its process ended.
const GRACE: Duration = Duration::from_millis(250);

/// Which bytes of a stream stay in memory.
pub trait Retain: Clone + Default + Send + 'static {
    fn push(&mut self, bytes: &[u8], limit: usize);
    /// Later output may be missing, because reading failed or the stream stayed open.
    fn mark_unfinished(&mut self);
}

/// Captures a child's stdout or stderr on a background thread without ever blocking the
/// collector on that thread's `read`. A killed or exited process can leave its pipe open
/// if an inherited-fd descendant (e.g. a background `sleep &` under `sh -c`) keeps writing
/// to or simply holding the same pipe, so the reader thread may never see EOF. `state` lets
/// the collector take whatever has been read so far instead of joining the thread.
pub struct OutputReader<R> {
    state: Arc<Mutex<R>>,
    completed: mpsc::Receiver<()>,
}

impl<R: Retain> OutputReader<R> {
    pub fn spawn(mut reader: impl Read + Send + 'static, limit: usize) -> io::Result<Self> {
        let state = Arc::new(Mutex::new(R::default()));
        let thread_state = Arc::clone(&state);
        let (completed_tx, completed) = mpsc::channel();
        thread::Builder::new().spawn(move || {
            read_limited(&mut reader, limit, &thread_state);
            let _ = completed_tx.send(());
        })?;
        Ok(Self { state, completed })
    }

    /// Everything read so far. A stream that does not end within the grace period is marked
    /// unfinished, since there is no way to know whether more output was coming.
    pub fn collect(self) -> R {
        let completed = self.completed.recv_timeout(GRACE).is_ok();
        let Ok(mut state) = self.state.lock() else {
            let mut lost = R::default();
            lost.mark_unfinished();
            return lost;
        };
        // A finished reader no longer touches its state; an unfinished one may.
        if completed {
            std::mem::take(&mut *state)
        } else {
            let mut captured = state.clone();
            captured.mark_unfinished();
            captured
        }
    }
}

fn read_limited<R: Retain>(reader: &mut impl Read, limit: usize, state: &Mutex<R>) {
    let mut buffer = [0_u8; 8192];
    loop {
        let read = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => {
                if let Ok(mut captured) = state.lock() {
                    captured.mark_unfinished();
                }
                break;
            }
        };
        if let Ok(mut captured) = state.lock() {
            captured.push(&buffer[..read], limit);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Default)]
    struct All {
        bytes: Vec<u8>,
        unfinished: bool,
    }

    impl Retain for All {
        fn push(&mut self, bytes: &[u8], _limit: usize) {
            self.bytes.extend_from_slice(bytes);
        }

        fn mark_unfinished(&mut self) {
            self.unfinished = true;
        }
    }

    /// Returns each result once, then ends the stream.
    struct Scripted(Vec<io::Result<&'static [u8]>>);

    impl Read for Scripted {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            if self.0.is_empty() {
                return Ok(0);
            }
            let bytes = self.0.remove(0)?;
            buffer[..bytes.len()].copy_from_slice(bytes);
            Ok(bytes.len())
        }
    }

    fn capture(results: Vec<io::Result<&'static [u8]>>) -> All {
        OutputReader::<All>::spawn(Scripted(results), 64)
            .unwrap()
            .collect()
    }

    #[test]
    fn an_interrupted_read_continues() {
        let captured = capture(vec![
            Ok(b"one "),
            Err(io::ErrorKind::Interrupted.into()),
            Ok(b"two"),
        ]);
        assert_eq!(captured.bytes, b"one two");
        assert!(!captured.unfinished);
    }

    #[test]
    fn a_failed_read_keeps_what_came_before_it() {
        let captured = capture(vec![
            Ok(b"one"),
            Err(io::ErrorKind::BrokenPipe.into()),
            Ok(b"two"),
        ]);
        assert_eq!(captured.bytes, b"one");
        assert!(captured.unfinished);
    }
}
