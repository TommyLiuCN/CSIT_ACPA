use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use eframe::egui;
use global_hotkey::hotkey::{Code, HotKey};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

use super::start_engine;
use crate::engine::{self, EngineEvent, StartMode};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Preset {
    F8F9,
    F6F7,
    F10F11,
}

impl Preset {
    pub(super) const ALL: [Self; 3] = [Self::F8F9, Self::F6F7, Self::F10F11];

    pub(super) fn names(self) -> (&'static str, &'static str) {
        match self {
            Self::F8F9 => ("F8", "F9"),
            Self::F6F7 => ("F6", "F7"),
            Self::F10F11 => ("F10", "F11"),
        }
    }

    fn keys(self) -> (HotKey, HotKey) {
        let (start, stop) = match self {
            Self::F8F9 => (Code::F8, Code::F9),
            Self::F6F7 => (Code::F6, Code::F7),
            Self::F10F11 => (Code::F10, Code::F11),
        };
        (HotKey::new(None, start), HotKey::new(None, stop))
    }
}

#[derive(Default)]
pub(super) struct Hotkeys {
    pub(super) start_available: bool,
    pub(super) stop_available: bool,
    listener: Option<(crossbeam_channel::Sender<()>, JoinHandle<()>)>,
    // Own the native window on the GUI thread for the lifetime of the registration.
    _manager: Option<GlobalHotKeyManager>,
}

impl Hotkeys {
    pub(super) fn bind(
        preset: Preset,
        speed: Arc<AtomicU32>,
        tx: &Sender<EngineEvent>,
        ctx: &egui::Context,
    ) -> Self {
        let log = |msg: String| {
            let _ = tx.send(EngineEvent::Log(msg));
            ctx.request_repaint();
        };
        let manager = match GlobalHotKeyManager::new() {
            Ok(manager) => manager,
            Err(err) => {
                log(format!(
                    "Global shortcuts unavailable ({err}). Use the session controls."
                ));
                return Self::default();
            }
        };
        let (start, stop) = preset.keys();
        let (start_name, stop_name) = preset.names();
        // Only enable global start when a global stop is available.
        if let Err(err) = manager.register(stop) {
            log(format!(
                "{stop_name} unavailable ({err}). Global start is disabled."
            ));
            return Self::default();
        }
        let start_available = match manager.register(start) {
            Ok(()) => true,
            Err(err) => {
                log(format!(
                    "{start_name} unavailable ({err}). Use the timed start button."
                ));
                false
            }
        };
        let (quit, stop_rx) = crossbeam_channel::bounded::<()>(1);
        let event_tx = tx.clone();
        let event_ctx = ctx.clone();
        let listener = thread::Builder::new().name("global-shortcuts".into()).spawn(move || {
            let events = GlobalHotKeyEvent::receiver();
            loop {
                crossbeam_channel::select_biased! {
                    recv(stop_rx) -> _ => break,
                    recv(events) -> event => {
                        let Ok(event) = event else { break };
                        if event.id != stop.id() && !(start_available && event.id == start.id()) {
                            continue;
                        }
                        #[cfg(debug_assertions)]
                        {
                            let key = if event.id == stop.id() { stop_name } else { start_name };
                            let _ = event_tx.send(EngineEvent::Log(format!("{key} {:?}", event.state)));
                            event_ctx.request_repaint();
                        }
                        if event.state == HotKeyState::Pressed {
                            if event.id == stop.id() {
                                engine::abort_typing();
                            } else {
                                start_engine(f32::from_bits(speed.load(Ordering::Relaxed)), StartMode::Resume, Duration::ZERO, &event_tx, &event_ctx);
                            }
                        }
                    }
                }
            }
        });
        match listener {
            Ok(handle) => Self {
                start_available,
                stop_available: true,
                listener: Some((quit, handle)),
                _manager: Some(manager),
            },
            Err(err) => {
                log(format!(
                    "Global shortcut listener unavailable ({err}). Use the session controls."
                ));
                Self::default()
            }
        }
    }
}

impl Drop for Hotkeys {
    fn drop(&mut self) {
        if let Some((quit, listener)) = self.listener.take() {
            let _ = quit.send(());
            let _ = listener.join();
        }
    }
}
