//! Session lifecycle, cancellable typing and target-bound resume.
mod windows_input;

use std::hash::{BuildHasher, RandomState};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use windows_input::WindowsInput;

pub const DEFAULT_SPEED: f32 = 0.05;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(50);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypingResult {
    Success,
    EmptyClipboard,
    Aborted,
    FocusLost,
    NoTarget,
    PartialInput,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartMode {
    Resume,
    Restart,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartOutcome {
    Started,
    Busy,
}

#[derive(Debug, PartialEq, Eq)]
pub enum EngineEvent {
    Started { ready_at: Instant },
    Typing,
    Log(String),
    Progress { done: usize, total: usize },
    Done(TypingResult),
}

#[derive(Clone)]
pub struct Notifier {
    tx: Sender<EngineEvent>,
    repaint: Arc<dyn Fn() + Send + Sync>,
}

impl Notifier {
    pub fn new(tx: Sender<EngineEvent>, repaint: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self { tx, repaint }
    }

    fn send(&self, event: EngineEvent) {
        let _ = self.tx.send(event);
        (self.repaint)();
    }

    fn log(&self, message: impl Into<String>) {
        self.send(EngineEvent::Log(message.into()));
    }

    fn progress(&self, done: usize, total: usize) {
        self.send(EngineEvent::Progress { done, total });
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Target {
    window: usize,
    process: u32,
}

struct SendFailure {
    sent: usize,
    expected: usize,
    win_error: u32,
}

trait InputDevice {
    fn foreground(&self) -> Option<Target>;
    fn clipboard(&self) -> Result<String, arboard::Error>;
    fn send(&self, ch: char) -> Result<(), SendFailure>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Bookmark {
    digest: [u64; 2],
    target: Target,
    next: usize,
    partial: bool,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
enum Activity {
    #[default]
    Idle,
    Running,
    Stopping,
}

#[derive(Default)]
struct SessionState {
    activity: Activity,
    bookmark: Option<Bookmark>,
}

#[derive(Default)]
struct Engine {
    state: Mutex<SessionState>,
    wake: Condvar,
    hash_keys: [RandomState; 2],
}

static ENGINE: LazyLock<Engine> = LazyLock::new(Engine::default);

impl Engine {
    fn lock(&self) -> MutexGuard<'_, SessionState> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn reserve(&self, ready_at: Instant, notify: &Notifier) -> bool {
        let mut state = self.lock();
        if state.activity != Activity::Idle {
            return false;
        }
        state.activity = Activity::Running;
        let _ = notify.tx.send(EngineEvent::Started { ready_at });
        drop(state);
        (notify.repaint)();
        true
    }

    fn finish(&self, result: TypingResult, notify: &Notifier) {
        let mut state = self.lock();
        // The next reservation can only publish Started after this Done is queued.
        let _ = notify.tx.send(EngineEvent::Done(result));
        state.activity = Activity::Idle;
        drop(state);
        (notify.repaint)();
    }

    fn stop(&self) {
        let mut state = self.lock();
        if state.activity == Activity::Running {
            state.activity = Activity::Stopping;
            self.wake.notify_all();
        }
    }

    fn wait(&self, duration: Duration) -> bool {
        let state = self.lock();
        if duration.is_zero() || state.activity != Activity::Running {
            return state.activity == Activity::Running;
        }
        let (state, _) = self
            .wake
            .wait_timeout_while(state, duration, |s| s.activity == Activity::Running)
            .unwrap_or_else(|error| error.into_inner());
        state.activity == Activity::Running
    }

    fn resume_offset(&self, candidate: &Bookmark, mode: StartMode) -> Result<usize, TypingResult> {
        let mut state = self.lock();
        if mode == StartMode::Resume {
            if let Some(saved) = state
                .bookmark
                .filter(|saved| saved.digest == candidate.digest)
            {
                if saved.partial {
                    return Err(TypingResult::PartialInput);
                }
                if saved.target != candidate.target {
                    return Err(TypingResult::FocusLost);
                }
                return Ok(saved.next);
            }
        }
        state.bookmark = None;
        Ok(0)
    }

    fn run(
        &self,
        device: &impl InputDevice,
        capture: Capture,
        mode: StartMode,
        interval: Duration,
        notify: &Notifier,
    ) -> TypingResult {
        if !self.wait(Duration::ZERO) {
            return TypingResult::Aborted;
        }
        if matches!(capture, Capture::Immediate(None)) {
            return TypingResult::NoTarget;
        }
        // Take one snapshot, including when a button starts a countdown.
        let text = match device.clipboard() {
            Ok(text) if !text.is_empty() => text,
            Ok(_) | Err(arboard::Error::ContentNotAvailable) => {
                notify.log("The clipboard has no text.");
                return TypingResult::EmptyClipboard;
            }
            Err(error) => {
                notify.log(format!("Clipboard unavailable: {error}"));
                return TypingResult::Error;
            }
        };
        let target = match capture {
            Capture::Immediate(target) => target,
            Capture::After(ready_at) => {
                if !self.wait(ready_at.saturating_duration_since(Instant::now())) {
                    return TypingResult::Aborted;
                }
                device.foreground()
            }
        };
        let Some(target) = target else {
            return TypingResult::NoTarget;
        };
        let content = if text.contains('\r') {
            text.replace("\r\n", "\n").replace('\r', "\n")
        } else {
            text
        };
        let total = content.chars().count();
        let mut bookmark = Bookmark {
            digest: self.hash_keys.each_ref().map(|key| key.hash_one(&content)),
            target,
            next: 0,
            partial: false,
        };
        if !self.wait(Duration::ZERO) {
            return TypingResult::Aborted;
        }
        bookmark.next = match self.resume_offset(&bookmark, mode) {
            Ok(next) => next,
            Err(result) => {
                notify.log(match result {
                    TypingResult::PartialInput => {
                        "Clear this run's output or focus a fresh field before starting over."
                    }
                    _ => "Return to the original window to resume, or choose Start over.",
                });
                return result;
            }
        };
        notify.send(EngineEvent::Typing);
        notify.log(if bookmark.next == 0 {
            format!("Starting {total} characters.")
        } else {
            format!("Resuming at character {} of {total}.", bookmark.next + 1)
        });
        notify.progress(bookmark.next, total);

        let mut last_progress = Instant::now();
        for ch in content.chars().skip(bookmark.next) {
            // Serialize the cancellation check and one character dispatch. There
            // is no atomic target-bound SendInput API; recheck just before each call.
            let state = self.lock();
            let result = if state.activity != Activity::Running {
                Err(TypingResult::Aborted)
            } else if device.foreground() != Some(target) {
                Err(TypingResult::FocusLost)
            } else {
                device.send(ch).map_err(|failure| {
                    bookmark.partial = failure.sent != 0;
                    let error = if failure.win_error == 0 {
                        String::new()
                    } else {
                        format!(", WinError {}", failure.win_error)
                    };
                    // Report only counts and system errors. Code points can reveal the text.
                    let _ = notify.tx.send(EngineEvent::Log(format!(
                        "Input stopped at character {}: {}/{} events submitted{error}.",
                        bookmark.next + 1,
                        failure.sent,
                        failure.expected
                    )));
                    if bookmark.partial {
                        TypingResult::PartialInput
                    } else {
                        TypingResult::Error
                    }
                })
            };
            drop(state);

            if let Err(result) = result {
                self.lock().bookmark = Some(bookmark);
                if result == TypingResult::FocusLost {
                    notify.log(format!(
                        "Paused at {}/{total}. The destination window lost focus.",
                        bookmark.next
                    ));
                }
                notify.progress(bookmark.next, total);
                return result;
            }
            bookmark.next += 1;
            if bookmark.next == total {
                break;
            }
            if last_progress.elapsed() >= PROGRESS_INTERVAL {
                notify.progress(bookmark.next, total);
                last_progress = Instant::now();
            }
            if !self.wait(interval) {
                self.lock().bookmark = Some(bookmark);
                notify.progress(bookmark.next, total);
                return TypingResult::Aborted;
            }
        }
        self.lock().bookmark = None;
        notify.progress(total, total);
        notify.log("Typing completed.");
        TypingResult::Success
    }
}

enum Capture {
    Immediate(Option<Target>),
    After(Instant),
}

pub fn abort_typing() {
    ENGINE.stop();
}

/// F8 captures its target on the caller's thread. A button reserves the same
/// session immediately and lets the worker acquire the target after its delay.
pub fn start_typing(
    speed: f32,
    mode: StartMode,
    delay: Duration,
    notify: Notifier,
) -> StartOutcome {
    let ready_at = Instant::now() + delay;
    if !ENGINE.reserve(ready_at, &notify) {
        return StartOutcome::Busy;
    }
    let capture = if delay.is_zero() {
        Capture::Immediate(WindowsInput.foreground())
    } else {
        Capture::After(ready_at)
    };
    let interval = Duration::try_from_secs_f32(speed).unwrap_or(Duration::from_millis(50));
    let worker_notify = notify.clone();
    let spawned = thread::Builder::new()
        .name("typing-worker".into())
        .spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                ENGINE.run(&WindowsInput, capture, mode, interval, &worker_notify)
            }))
            .unwrap_or_else(|_| {
                worker_notify.log("Typing worker exited unexpectedly.");
                TypingResult::Error
            });
            ENGINE.finish(result, &worker_notify);
        });
    if spawned.is_err() {
        notify.log("Could not create the typing worker.");
        ENGINE.finish(TypingResult::Error, &notify);
    }
    StartOutcome::Started
}

#[cfg(test)]
mod tests;
