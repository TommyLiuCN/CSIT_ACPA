use super::*;
use std::cell::{Cell, RefCell};
use std::sync::mpsc::{channel, Receiver};

const EDITOR: Target = Target {
    window: 4,
    process: 10,
};
const OTHER: Target = Target {
    window: 7,
    process: 11,
};

struct TestDevice {
    text: String,
    target: Cell<Option<Target>>,
    sent: RefCell<String>,
    attempts: RefCell<String>,
    switch_after: Cell<Option<usize>>,
    fail_at: Cell<Option<(usize, usize)>>,
    snapshot_taken: Option<Sender<()>>,
    first_character_sent: Option<Sender<()>>,
}

impl TestDevice {
    fn new(text: &str) -> Self {
        Self {
            text: text.into(),
            target: Cell::new(Some(EDITOR)),
            sent: RefCell::new(String::new()),
            attempts: RefCell::new(String::new()),
            switch_after: Cell::new(None),
            fail_at: Cell::new(None),
            snapshot_taken: None,
            first_character_sent: None,
        }
    }
}

impl InputDevice for TestDevice {
    fn clipboard(&self) -> Result<String, arboard::Error> {
        if let Some(signal) = &self.snapshot_taken {
            signal.send(()).unwrap();
        }
        Ok(self.text.clone())
    }

    fn foreground(&self) -> Option<Target> {
        self.target.get()
    }

    fn send(&self, ch: char) -> Result<(), SendFailure> {
        self.attempts.borrow_mut().push(ch);
        let mut sent = self.sent.borrow_mut();
        let index = sent.chars().count();
        if let Some((position, count)) = self.fail_at.get() {
            if position == index {
                return Err(SendFailure {
                    sent: count,
                    expected: ch.len_utf16() * 2,
                    win_error: 0,
                });
            }
        }
        sent.push(ch);
        if index == 0 {
            if let Some(signal) = &self.first_character_sent {
                signal.send(()).unwrap();
            }
        }
        if self.switch_after.get() == Some(index + 1) {
            self.target.set(Some(OTHER));
        }
        Ok(())
    }
}

fn notifier() -> (Notifier, Receiver<EngineEvent>) {
    let (tx, rx) = channel();
    (Notifier::new(tx, Arc::new(|| {})), rx)
}

fn execute(
    engine: &Engine,
    device: &TestDevice,
    mode: StartMode,
) -> (TypingResult, Vec<EngineEvent>) {
    let (notify, events) = notifier();
    assert!(engine.reserve(Instant::now(), &notify));
    let result = engine.run(
        device,
        Capture::Immediate(device.foreground()),
        mode,
        Duration::ZERO,
        &notify,
    );
    engine.finish(result, &notify);
    (result, events.try_iter().collect())
}

#[test]
fn focus_loss_preserves_progress_and_only_original_window_can_resume() {
    let engine = Engine::default();
    let device = TestDevice::new("a\r\n😀\tb");
    device.switch_after.set(Some(1));
    let (result, events) = execute(&engine, &device, StartMode::Resume);
    assert_eq!(result, TypingResult::FocusLost);
    assert!(events.contains(&EngineEvent::Progress { done: 1, total: 5 }));
    assert_eq!(device.sent.borrow().as_str(), "a");
    assert_eq!(
        execute(&engine, &device, StartMode::Resume).0,
        TypingResult::FocusLost
    );
    assert_eq!(device.attempts.borrow().as_str(), "a");
    device.target.set(Some(EDITOR));
    assert_eq!(
        execute(&engine, &device, StartMode::Resume).0,
        TypingResult::Success
    );
    assert_eq!(device.sent.borrow().as_str(), "a\n😀\tb");
    assert!(engine.lock().bookmark.is_none());
}

#[test]
fn zero_events_stop_immediately_and_resume_retries_the_failed_character() {
    let engine = Engine::default();
    let device = TestDevice::new("a密\n");
    device.fail_at.set(Some((1, 0)));
    let (result, events) = execute(&engine, &device, StartMode::Resume);
    assert_eq!(result, TypingResult::Error);
    assert_eq!(device.attempts.borrow().as_str(), "a密");
    assert!(events.contains(&EngineEvent::Progress { done: 1, total: 3 }));
    assert!(!events.contains(&EngineEvent::Progress { done: 2, total: 3 }));
    assert!(events.iter().all(|event| match event {
        EngineEvent::Log(line) => !line.contains('密') && !line.contains("5BC6"),
        _ => true,
    }));
    device.fail_at.set(None);
    assert_eq!(
        execute(&engine, &device, StartMode::Resume).0,
        TypingResult::Success
    );
    assert_eq!(device.sent.borrow().as_str(), "a密\n");
}

#[test]
fn partial_event_batches_block_automatic_replay_until_restart() {
    let engine = Engine::default();
    let device = TestDevice::new("😀x");
    device.fail_at.set(Some((0, 1)));
    assert_eq!(
        execute(&engine, &device, StartMode::Resume).0,
        TypingResult::PartialInput
    );
    device.fail_at.set(None);
    assert_eq!(
        execute(&engine, &device, StartMode::Resume).0,
        TypingResult::PartialInput
    );
    assert_eq!(device.attempts.borrow().as_str(), "😀");
    device.target.set(Some(OTHER));
    assert_eq!(
        execute(&engine, &device, StartMode::Restart).0,
        TypingResult::Success
    );
    assert_eq!(device.sent.borrow().as_str(), "😀x");
}

#[test]
fn new_text_invalidates_the_breakpoint_even_at_another_target() {
    let engine = Engine::default();
    let mut device = TestDevice::new("one");
    device.switch_after.set(Some(1));
    assert_eq!(
        execute(&engine, &device, StartMode::Resume).0,
        TypingResult::FocusLost
    );
    device.text = "two".into();
    assert_eq!(
        execute(&engine, &device, StartMode::Resume).0,
        TypingResult::Success
    );
    assert_eq!(device.sent.borrow().as_str(), "otwo");
}

#[test]
fn empty_clipboard_or_missing_target_never_sends_input() {
    let engine = Engine::default();
    let device = TestDevice::new("");
    assert_eq!(
        execute(&engine, &device, StartMode::Resume).0,
        TypingResult::EmptyClipboard
    );
    device.target.set(None);
    assert_eq!(
        execute(&engine, &device, StartMode::Resume).0,
        TypingResult::NoTarget
    );
    assert!(device.attempts.borrow().is_empty());
}

#[test]
fn stopping_between_characters_saves_the_next_unsent_character() {
    let engine = Engine::default();
    let (notify, events) = notifier();
    let (first_tx, first_rx) = channel();
    assert!(engine.reserve(Instant::now(), &notify));
    std::thread::scope(|scope| {
        let engine = &engine;
        let notify = &notify;
        let worker = scope.spawn(move || {
            let mut device = TestDevice::new("ab");
            device.first_character_sent = Some(first_tx);
            let result = engine.run(
                &device,
                Capture::Immediate(Some(EDITOR)),
                StartMode::Resume,
                Duration::from_secs(30),
                notify,
            );
            engine.finish(result, notify);
            assert_eq!(device.attempts.borrow().as_str(), "a");
            result
        });
        first_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        engine.stop();
        assert_eq!(worker.join().unwrap(), TypingResult::Aborted);
    });
    assert!(events
        .try_iter()
        .any(|event| event == EngineEvent::Progress { done: 1, total: 2 }));

    let destination = TestDevice::new("ab");
    assert_eq!(
        execute(&engine, &destination, StartMode::Resume).0,
        TypingResult::Success
    );
    assert_eq!(destination.attempts.borrow().as_str(), "b");
}

#[test]
fn countdown_cancels_promptly_and_done_is_queued_before_the_next_start() {
    let engine = Engine::default();
    let (notify, events) = notifier();
    let ready_at = Instant::now() + Duration::from_secs(30);
    assert!(engine.reserve(ready_at, &notify));
    let (tx, snapshot) = channel();
    let next_ready_at = std::thread::scope(|scope| {
        let engine = &engine;
        let notify = &notify;
        let handle = scope.spawn(move || {
            let mut device = TestDevice::new("x");
            device.snapshot_taken = Some(tx);
            let result = engine.run(
                &device,
                Capture::After(ready_at),
                StartMode::Resume,
                Duration::ZERO,
                notify,
            );
            assert!(device.attempts.borrow().is_empty());
            result
        });
        snapshot.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(!engine.reserve(Instant::now(), notify));
        engine.stop();
        assert_eq!(handle.join().unwrap(), TypingResult::Aborted);
        assert!(!engine.reserve(Instant::now(), notify));
        engine.finish(TypingResult::Aborted, notify);
        let next_ready_at = Instant::now();
        assert!(engine.reserve(next_ready_at, notify));
        next_ready_at
    });
    assert_eq!(
        events.try_iter().collect::<Vec<_>>(),
        [
            EngineEvent::Started { ready_at },
            EngineEvent::Done(TypingResult::Aborted),
            EngineEvent::Started {
                ready_at: next_ready_at
            },
        ]
    );
}

#[test]
fn poisoned_session_mutex_still_allows_abort_and_a_fresh_session() {
    let engine = Engine::default();
    let _ = std::panic::catch_unwind(|| {
        let _guard = engine.lock();
        panic!("poison the session lock");
    });
    let (notify, _) = notifier();
    assert!(engine.reserve(Instant::now(), &notify));
    engine.stop();
    assert!(!engine.wait(Duration::from_secs(30)));
    engine.finish(TypingResult::Aborted, &notify);
    assert_eq!(
        execute(&engine, &TestDevice::new("x"), StartMode::Resume).0,
        TypingResult::Success
    );
}
