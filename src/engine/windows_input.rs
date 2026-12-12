//! Win32 foreground-window checks and keyboard event construction.
use super::{InputDevice, SendFailure, Target};
use arboard::Clipboard;
use windows::Win32::Foundation::{GetLastError, SetLastError, WIN32_ERROR};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, VIRTUAL_KEY, VK_RETURN, VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

pub(super) struct WindowsInput;

impl InputDevice for WindowsInput {
    fn foreground(&self) -> Option<Target> {
        // SAFETY: The HWND is never dereferenced or owned by this process.
        let window = unsafe { GetForegroundWindow() };
        if window.0.is_null() {
            return None;
        }
        let mut process = 0;
        let thread = unsafe { GetWindowThreadProcessId(window, Some(&mut process)) };
        if thread == 0 || process == 0 || process == std::process::id() {
            return None;
        }
        Some(Target {
            window: window.0 as usize,
            process,
        })
    }

    fn clipboard(&self) -> Result<String, arboard::Error> {
        Clipboard::new()?.get_text()
    }

    fn send(&self, ch: char) -> Result<(), SendFailure> {
        let (events, count) = encode_char(ch);
        // SAFETY: The slice contains initialized keyboard INPUT records. Capture
        // last-error on this thread and leave unreported system errors unspecified.
        let sent = unsafe {
            SetLastError(WIN32_ERROR(0));
            SendInput(&events[..count], std::mem::size_of::<INPUT>() as i32)
        } as usize;
        if sent != count {
            return Err(SendFailure {
                sent,
                expected: count,
                win_error: unsafe { GetLastError() }.0,
            });
        }
        Ok(())
    }
}

fn keyboard_event(key: VIRTUAL_KEY, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: key,
                wScan: scan,
                dwFlags: flags,
                ..Default::default()
            },
        },
    }
}

fn encode_char(ch: char) -> ([INPUT; 4], usize) {
    let mut events = [INPUT::default(); 4];
    let key = match ch {
        '\n' => Some(VK_RETURN),
        '\t' => Some(VK_TAB),
        _ => None,
    };
    if let Some(key) = key {
        events[0] = keyboard_event(key, 0, KEYBD_EVENT_FLAGS(0));
        events[1] = keyboard_event(key, 0, KEYEVENTF_KEYUP);
        return (events, 2);
    }
    let mut units = [0; 2];
    let units = ch.encode_utf16(&mut units);
    for (index, &unit) in units.iter().enumerate() {
        events[index * 2] = keyboard_event(VIRTUAL_KEY(0), unit, KEYEVENTF_UNICODE);
        events[index * 2 + 1] =
            keyboard_event(VIRTUAL_KEY(0), unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP);
    }
    (events, units.len() * 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supplementary_characters_are_two_key_pairs_and_controls_use_virtual_keys() {
        let (events, count) = encode_char('🦀');
        assert_eq!(count, 4);
        let keys = events.map(|event| unsafe { event.Anonymous.ki });
        assert_eq!(keys.map(|key| key.wScan), [0xd83e, 0xd83e, 0xdd80, 0xdd80]);
        assert_eq!(keys[0].dwFlags, KEYEVENTF_UNICODE);
        assert_eq!(keys[3].dwFlags, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP);
        for (ch, key) in [('\n', VK_RETURN), ('\t', VK_TAB)] {
            let (events, count) = encode_char(ch);
            assert_eq!(count, 2);
            assert_eq!(unsafe { events[0].Anonymous.ki.wVk }, key);
            assert_eq!(unsafe { events[1].Anonymous.ki.dwFlags }, KEYEVENTF_KEYUP);
        }
    }
}
