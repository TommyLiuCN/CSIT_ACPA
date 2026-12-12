# CSIT_ACPA-RS

A Windows clipboard auto-typer built with Rust and egui. Start with **F8** and stop with **F9**. It sends Unicode keystrokes to the foreground window and can resume interrupted input. The native window keeps its original title, `CSIT_ACPA-RS V7 - by 楼sing`.

## Using the workbench

1. Copy the text and focus its destination. Press **F8** to begin immediately with the current speed.
2. To start from the **Typing** page, click **Start / resume** and focus the destination during the **three-second countdown**. **Cancel** or the registered stop shortcut cancels the countdown.
3. Press **F9** to pause. Return to the same window with the same clipboard text and press **F8** to continue. To type the whole text again or use a different destination for a saved breakpoint, choose **Start over**.
4. Open **Settings** to change the typing interval, shortcut pair, color theme, or always-on-top setting. The default interval is 50 ms per character. Settings apply to the current app instance.

The shortcut controls show whether registration succeeded. If another application has reserved a key, release it and retry, or choose F6/F7 or F10/F11. When the stop key is unavailable, the workbench disables global start. The session buttons remain available.

## Desktop interface

The **Typing** page shows session feedback, available shortcuts, and an expandable activity log. The **Settings** page groups typing speed, global shortcuts, and appearance. Both pages share the Fluent-inspired theme and follow the Windows animation preference at launch. [View the running Windows app](design/fluent-workbench.jpg).

### Earlier concepts

The three ImageGen briefs share a near-square Windows desktop layout for CSIT ACPA with English labels, F8/F9 actions, a typing interval, progress, appearance controls and an activity log.

| Concept | ImageGen brief |
|---|---|
| [Teal workbench](design/ui-concepts/01-teal-workbench.png) | Warm ivory desktop window with a wide deep-teal status card, a horizontal progress bar and prominent keyboard controls |
| [Night console](design/ui-concepts/02-night-console.png) | Charcoal console with lime accents, an oversized paused state, segmented progress and a dedicated shortcut column |
| [Lilac studio](design/ui-concepts/03-lilac-studio.png) | Light lilac split layout with a circular progress dial, a compact control panel and a timeline for activity |

## Input and recovery

- A session captures one external foreground window and checks its window handle and process before each character. Switching to another window pauses the session. The check is at window level. Moving the caret, switching browser tabs or changing controls in the same window can still redirect text. Windows can also change focus between a check and a call to `SendInput`.
- The worker reads the clipboard once, normalizes CRLF and CR line endings, sends supplementary Unicode characters as UTF-16 surrogate pairs, and sends newlines and tabs as actual **Enter** and **Tab** keys. In terminals, newlines can execute commands.
- Progress counts characters whose entire keyboard-event batch Windows accepted. The receiving application controls what appears in its document.
- The first failed send stops the session. If Windows accepted only part of a character's event batch, clear this run's output or focus a fresh field before choosing **Start over**. Windows integrity restrictions can block injection into an elevated application.
- Breakpoints are kept in process memory and matched using a text fingerprint and the target window. Failure logs record diagnostic information without recording the failed character or its Unicode code point. Local software that monitors the keyboard can still observe injected input.

## Build and check

Use stable Rust with the Windows MSVC toolchain and Visual Studio C++ Build Tools.

```powershell
cargo build --locked --release
.\target\release\csit-acpa.exe
```

```powershell
cargo fmt --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

The Windows CI workflow runs these checks and builds the release executable. Unit tests use simulated input for typing scenarios.

## Source

| Location | Purpose |
|---|---|
| [src/main.rs](src/main.rs) | Native application entry point, window and icon |
| [src/engine.rs](src/engine.rs) | Input sessions, target checks, cancellation, resume and progress |
| [src/engine/windows_input.rs](src/engine/windows_input.rs) | Windows clipboard, foreground-window queries and keyboard-event encoding |
| [src/gui.rs](src/gui.rs) | Typing and Settings views, session controls and feedback |
| [src/gui/theme.rs](src/gui/theme.rs) | Light and dark palettes, typography, spacing, focus and reusable widgets |
| [src/gui/hotkeys.rs](src/gui/hotkeys.rs) | Global shortcut presets, registration and listener lifetime |
| [Cargo.toml](Cargo.toml) | Dependencies and release build settings |
| [SECURITY_AUDIT.md](SECURITY_AUDIT.md) | Historical review of the original v7 implementation |
