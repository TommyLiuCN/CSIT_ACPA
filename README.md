# CSIT_ACPA-RS

A Rust rewrite of the original Python V7 clipboard auto-typer. Press **F8** to type the clipboard into the currently focused field, character by character; press **F9** to stop immediately. If the clipboard has not changed, pressing F8 again resumes from the saved breakpoint.

The window title is intentionally preserved as `CSIT_ACPA-RS V7 - by 楼sing`. All other interface and runtime log text is English.

## Features

| Feature | Status | Notes |
|---|---|---|
| F8 start or resume | Done | Global hotkey; starts the typing worker directly |
| F9 immediate abort | Done | Generation token plus Condvar wakes the worker immediately |
| Background hotkeys | Done | F8/F9 remain active when the window is unfocused, occluded, or not on top |
| Clickable UI controls | Done | Start/Resume and Stop buttons mirror F8/F9 |
| Breakpoint resume | Done | The unmodified clipboard resumes from the saved character index |
| Mixed-language and Emoji input | Done | `SendInput` with `KEYEVENTF_UNICODE`; supplementary-plane characters use UTF-16 surrogate pairs |
| IME-independent | Done | Injection bypasses keyboard layouts and IME state |
| Adjustable speed | Done | 0.01–0.30 seconds per character; default 0.05 |
| Live progress | Done | Character count, percentage, and progress bar |
| Activity log | Done | Timestamped, capped at 1,000 entries, with automatic scrolling |
| Always-on-top toggle | Done | Enabled by default and independently of background hotkeys |
| Light/dark themes | Done | Light is the default theme |
| Result states | Done | Ready, Typing, Completed, Empty clipboard, Stopped, Error |
| Safe failed-character logging | Done | Logs the Unicode code point instead of the original character |
| Hotkey initialization fallback | Done | If global hotkeys cannot be initialized, the UI buttons still work |

## Build and run

```bash
cargo build --release
# Output: target/release/csit-acpa.exe
```

Debug builds include hotkey-event messages in the activity log:

```bash
cargo build
target/debug/csit-acpa.exe
```

Quality checks used for handoff:

```bash
cargo fmt --check
cargo test
cargo clippy --all-targets -- -D warnings
cargo build --release
```

## Usage

1. Copy the text to type.
2. Focus the destination input field, such as a browser text area or editor.
3. Press **F8**, or choose **Start / Resume**.
4. Press **F9**, or choose **Stop Typing**, to stop immediately.
5. If the clipboard is unchanged, press F8 again to resume from the breakpoint.

The target application must have focus. Typing is injected through the Windows keyboard-event stream and does not depend on paste support.

## Project layout

```text
Cargo.toml          # eframe/egui, global-hotkey, arboard, windows, image, chrono
src/main.rs         # Window title, icon, initial size, native application entry
src/engine.rs       # SendInput Unicode injection, interruption, resume, and events
src/gui.rs          # English workbench UI, hotkey listener, theme, and controls
assets/app_icon.ico # Embedded application icon
SECURITY_AUDIT.md   # Historical security audit and remediation record
```

## Architecture

### Input engine

`engine.rs` contains the pure input logic:

- `BUSY` is an `AtomicBool` acquired with `swap`, so duplicate F8 presses are rejected synchronously without a status flicker.
- Every typing session receives a monotonically increasing generation token. F9 increments the generation under the sleep mutex, making abort and session acquisition mutually exclusive.
- An abort wakes a sleeping worker immediately through a `Condvar`; a changed generation means the current worker must stop.
- The worker snapshots the clipboard once per session, normalizes line endings, and stores `(text, next_index)` when interrupted.
- Unicode characters are injected with `KEYEVENTF_UNICODE`. Supplementary-plane characters are encoded as UTF-16 surrogate pairs.
- Newlines and tabs are sent as real Return and Tab key events.
- A `catch_unwind` guard guarantees that a worker panic cannot leave the application permanently busy.
- Lock poisoning is tolerated because the protected values contain no invariant that must be rolled back.
- `EngineEvent::Started` is queued before the worker is spawned so very short sessions cannot reverse the status order.

### GUI and hotkeys

`gui.rs` owns the interface:

- The `global-hotkey` listener receives F8/F9 and directly starts or aborts the engine.
- This is the important behavior fix: hotkey execution no longer waits for an egui frame when the window is in the background or not on top.
- The engine reports `Started`, `Log`, `Progress`, and `Done` through an `mpsc` channel; the egui update loop only reflects those events in the interface.
- The current speed is shared atomically with the hotkey thread, so an adjusted slider is used immediately by the next F8 press.
- Idle drawing is event-driven. During typing, a 50 ms repaint drives the status pulse.
- The title preserves the original attribution. The header and all labels, messages, and logs are English.

### Fonts

Segoe UI is loaded as the primary proportional font. A Windows system Chinese font is added as fallback so mixed Chinese and English clipboard text remains legible even though the UI itself is English.

## Known limitations

- Windows only: the core path depends on `user32.SendInput`.
- F8 and F9 are system-wide hotkeys and are consumed by this application.
- Long text takes `characters × speed` seconds.
- Applications with administrator privileges can reject injected input through UIPI; those failures are reported as errors without silently injecting partial text.
- Global hotkeys cannot be received by every restricted or virtualized environment; the UI buttons are the fallback.

## Security notes

- **Do not press F8 while a terminal has focus.** Lines in the clipboard become real Enter events and may execute immediately as commands.
- **Sensitive text behaves like manually typed text.** Anything injected into the keyboard-event stream can be observed by local keyboard-logging software.
- **The clipboard is trusted unconditionally.** Any local process able to modify the clipboard can change what this application types.
- Failed-character logging records Unicode code points rather than original glyphs, reducing accidental disclosure of copied secrets.
- For administrator windows, UIPI normally rejects all injected characters, so the result is reported as an error rather than partially typed content.

See [SECURITY_AUDIT.md](SECURITY_AUDIT.md) for the detailed audit and prior remediation history.
