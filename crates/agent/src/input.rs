#[cfg(not(target_os = "windows"))]
use enigo::{Button, Coordinate};
use enigo::{Axis, Direction, Enigo, Key, Keyboard, Mouse, Settings};
use remoteconnect_protocol::MouseBtn;
use tracing::warn;

use crate::capture::DisplayBounds;

#[cfg(target_os = "windows")]
mod win_mouse {
    use std::mem;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    use remoteconnect_protocol::MouseBtn;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN,
        MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE,
        MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEINPUT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
        SM_YVIRTUALSCREEN,
    };

    use crate::capture::DisplayBounds;

    static CACHED_VDESK: Mutex<Option<((f64, f64, f64, f64), Instant)>> = Mutex::new(None);

    fn virtual_desk_metrics() -> (f64, f64, f64, f64) {
        if let Ok(mut guard) = CACHED_VDESK.lock() {
            if let Some((vals, ts)) = *guard {
                if ts.elapsed() < Duration::from_secs(2) {
                    return vals;
                }
            }
            let vals = unsafe {
                let vx = GetSystemMetrics(SM_XVIRTUALSCREEN) as f64;
                let vy = GetSystemMetrics(SM_YVIRTUALSCREEN) as f64;
                let vw = (GetSystemMetrics(SM_CXVIRTUALSCREEN).max(2) - 1) as f64;
                let vh = (GetSystemMetrics(SM_CYVIRTUALSCREEN).max(2) - 1) as f64;
                (vx, vy, vw, vh)
            };
            *guard = Some((vals, Instant::now()));
            return vals;
        }
        (0.0, 0.0, 1919.0, 1079.0)
    }

    /// Convert normalized `[0.0..1.0]` coordinates on `bounds` into exact Win32
    /// `MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK` `[0..65535]` coordinates.
    /// Pixel-exact at 100%, 125%, 150%, 175%, 200% DPI scaling and multi-monitor setups.
    fn to_virtual_desk_coords(norm_x: f64, norm_y: f64, bounds: DisplayBounds) -> (i32, i32) {
        let px = bounds.x as f64 + norm_x.clamp(0.0, 1.0) * (bounds.width.saturating_sub(1) as f64);
        let py = bounds.y as f64 + norm_y.clamp(0.0, 1.0) * (bounds.height.saturating_sub(1) as f64);
        let (vx, vy, vw, vh) = virtual_desk_metrics();
        let dx = (((px - vx) * 65535.0) / vw).round().clamp(0.0, 65535.0) as i32;
        let dy = (((py - vy) * 65535.0) / vh).round().clamp(0.0, 65535.0) as i32;
        (dx, dy)
    }

    pub fn move_mouse(norm_x: f64, norm_y: f64, bounds: DisplayBounds) {
        let (dx, dy) = to_virtual_desk_coords(norm_x, norm_y, bounds);
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx,
                    dy,
                    mouseData: 0,
                    dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        unsafe {
            let _ = SendInput(&[input], mem::size_of::<INPUT>() as i32);
        }
    }

    pub fn mouse_button(
        button: MouseBtn,
        pressed: bool,
        norm_x: f64,
        norm_y: f64,
        bounds: DisplayBounds,
    ) {
        let (dx, dy) = to_virtual_desk_coords(norm_x, norm_y, bounds);
        let btn_flag = match (button, pressed) {
            (MouseBtn::Left, true) => MOUSEEVENTF_LEFTDOWN,
            (MouseBtn::Left, false) => MOUSEEVENTF_LEFTUP,
            (MouseBtn::Right, true) => MOUSEEVENTF_RIGHTDOWN,
            (MouseBtn::Right, false) => MOUSEEVENTF_RIGHTUP,
            (MouseBtn::Middle, true) => MOUSEEVENTF_MIDDLEDOWN,
            (MouseBtn::Middle, false) => MOUSEEVENTF_MIDDLEUP,
        };
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx,
                    dy,
                    mouseData: 0,
                    dwFlags: MOUSEEVENTF_MOVE
                        | MOUSEEVENTF_ABSOLUTE
                        | MOUSEEVENTF_VIRTUALDESK
                        | btn_flag,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        unsafe {
            let _ = SendInput(&[input], mem::size_of::<INPUT>() as i32);
        }
    }
}

pub struct InputController {
    enigo: Enigo,
    #[cfg(target_os = "windows")]
    last_desktop_sync: std::time::Instant,
}

impl InputController {
    pub fn new() -> anyhow::Result<Self> {
        let enigo = Enigo::new(&Settings::default())
            .map_err(|e| anyhow::anyhow!("Failed to initialize input controller: {:?}", e))?;
        Ok(Self {
            enigo,
            #[cfg(target_os = "windows")]
            last_desktop_sync: std::time::Instant::now() - std::time::Duration::from_secs(5),
        })
    }

    pub fn move_mouse(&mut self, norm_x: f64, norm_y: f64, bounds: DisplayBounds) {
        #[cfg(target_os = "windows")]
        {
            // Only check desktop switch & keep-awake every 500ms instead of 120x/sec!
            // Eliminates ~480 Win32 kernel calls/sec that caused cursor stutter & backlog.
            if self.last_desktop_sync.elapsed() >= std::time::Duration::from_millis(500) {
                self.last_desktop_sync = std::time::Instant::now();
                crate::win_gdi::keep_display_awake();
                let _ = crate::win_gdi::sync_thread_to_input_desktop();
            }
            win_mouse::move_mouse(norm_x, norm_y, bounds);
            return;
        }
        #[cfg(not(target_os = "windows"))]
        {
            let abs_x = bounds.x + (norm_x.clamp(0.0, 1.0) * (bounds.width as f64)).round() as i32;
            let abs_y = bounds.y + (norm_y.clamp(0.0, 1.0) * (bounds.height as f64)).round() as i32;
            if let Err(e) = self.enigo.move_mouse(abs_x, abs_y, Coordinate::Abs) {
                warn!("move_mouse failed: {:?}", e);
            }
        }
    }

    pub fn mouse_button(
        &mut self,
        button: MouseBtn,
        pressed: bool,
        norm_x: f64,
        norm_y: f64,
        bounds: DisplayBounds,
    ) {
        #[cfg(target_os = "windows")]
        {
            crate::win_gdi::keep_display_awake();
            let _ = crate::win_gdi::sync_thread_to_input_desktop();
            win_mouse::mouse_button(button, pressed, norm_x, norm_y, bounds);
            return;
        }
        #[cfg(not(target_os = "windows"))]
        {
            self.move_mouse(norm_x, norm_y, bounds);
            let btn = match button {
                MouseBtn::Left => Button::Left,
                MouseBtn::Right => Button::Right,
                MouseBtn::Middle => Button::Middle,
            };
            let dir = if pressed {
                Direction::Press
            } else {
                Direction::Release
            };
            if let Err(e) = self.enigo.button(btn, dir) {
                warn!("mouse_button failed: {:?}", e);
            }
        }
    }

    pub fn mouse_scroll(&mut self, delta_x: i32, delta_y: i32) {
        if delta_y != 0 {
            let _ = self.enigo.scroll(delta_y, Axis::Vertical);
        }
        if delta_x != 0 {
            let _ = self.enigo.scroll(delta_x, Axis::Horizontal);
        }
    }

    pub fn key_event(&mut self, code: &str, key: &str, pressed: bool) {
        #[cfg(target_os = "windows")]
        {
            crate::win_gdi::keep_display_awake();
            let _ = crate::win_gdi::sync_thread_to_input_desktop();
        }

        // Ignore dead-key / IME composition placeholders so they never emit a stray OEM key (e.g. `'`)
        // before the composed accented character (`á`, `é`, `í`, `ó`, `ú`, `´`).
        if key == "Dead" || key == "Process" {
            return;
        }

        // Mobile / Android soft keyboard AND desktop symbol/punctuation typing send `code == ""`
        // with literal Unicode characters. Using `enigo.text()` injects Win32 `KEYEVENTF_UNICODE`
        // events, which accurately type ALL punctuation (.,;:?¿!¡@#$/()'"-_) and accents (áéíóúñ)
        // regardless of remote keyboard layout!
        if code.is_empty() && !key.is_empty() {
            if pressed {
                #[cfg(target_os = "windows")]
                {
                    // If AltGr (RMenu/Control) was held on the viewer, release it briefly so
                    // Windows apps don't swallow `KEYEVENTF_UNICODE` as an Alt/Ctrl shortcut.
                    let _ = self.enigo.key(Key::RMenu, Direction::Release);
                    let _ = self.enigo.key(Key::Alt, Direction::Release);
                    let _ = self.enigo.key(Key::Control, Direction::Release);
                }
                if let Err(e) = self.enigo.text(key) {
                    warn!("enigo.text failed ({}): {:?}", key, e);
                }
            }
            return;
        }

        let dir = if pressed {
            Direction::Press
        } else {
            Direction::Release
        };

        if let Some(mapped) = map_key(code, key) {
            if let Err(e) = self.enigo.key(mapped, dir) {
                warn!("key_event failed ({}/{}): {:?}", code, key, e);
            }
        }
    }

    /// Release all modifier keys so a disconnected or blurred session NEVER leaves Win/Ctrl/Alt/Shift stuck!
    pub fn release_all_modifiers(&mut self) {
        let _ = self.enigo.key(Key::Meta, Direction::Release);
        let _ = self.enigo.key(Key::Control, Direction::Release);
        let _ = self.enigo.key(Key::Alt, Direction::Release);
        let _ = self.enigo.key(Key::Shift, Direction::Release);
        #[cfg(target_os = "windows")]
        {
            let _ = self.enigo.key(Key::RMenu, Direction::Release);
        }
    }

    /// Synthesize Ctrl+V (or Cmd+V on macOS) so a clipboard-transferred file pastes directly.
    pub fn trigger_paste(&mut self) {
        #[cfg(target_os = "windows")]
        {
            crate::win_gdi::keep_display_awake();
            let _ = crate::win_gdi::sync_thread_to_input_desktop();
            // Ensure no stray Win/Alt/Shift modifier turns Ctrl+V into Win+Ctrl+V (Audio flyout)
            let _ = self.enigo.key(Key::Meta, Direction::Release);
            let _ = self.enigo.key(Key::Alt, Direction::Release);
            let _ = self.enigo.key(Key::Shift, Direction::Release);
            let _ = self.enigo.key(Key::Control, Direction::Press);
            let _ = self.enigo.key(Key::Other(b'V' as u32), Direction::Click);
            let _ = self.enigo.key(Key::Control, Direction::Release);
            return;
        }
        #[cfg(not(target_os = "windows"))]
        {
            #[cfg(target_os = "macos")]
            let modifier = Key::Meta;
            #[cfg(not(target_os = "macos"))]
            let modifier = Key::Control;

            let _ = self.enigo.key(modifier, Direction::Press);
            let _ = self.enigo.key(Key::Unicode('v'), Direction::Click);
            let _ = self.enigo.key(modifier, Direction::Release);
        }
    }
}

fn map_key(code: &str, key: &str) -> Option<Key> {
    match code {
        "Enter" | "NumpadEnter" => Some(Key::Return),
        "Tab" => Some(Key::Tab),
        "Backspace" => Some(Key::Backspace),
        "Delete" => Some(Key::Delete),
        "Insert" => Some(Key::Insert),
        "PrintScreen" => Some(Key::PrintScr),
        "Pause" => Some(Key::Pause),
        "ScrollLock" => {
            #[cfg(target_os = "windows")]
            {
                Some(Key::Scroll)
            }
            #[cfg(not(target_os = "windows"))]
            {
                Some(Key::ScrollLock)
            }
        }
        "Escape" => Some(Key::Escape),
        "Space" => Some(Key::Space),
        "ArrowUp" => Some(Key::UpArrow),
        "ArrowDown" => Some(Key::DownArrow),
        "ArrowLeft" => Some(Key::LeftArrow),
        "ArrowRight" => Some(Key::RightArrow),
        "Home" => Some(Key::Home),
        "End" => Some(Key::End),
        "PageUp" => Some(Key::PageUp),
        "PageDown" => Some(Key::PageDown),
        "ShiftLeft" | "ShiftRight" => Some(Key::Shift),
        "ControlLeft" | "ControlRight" => Some(Key::Control),
        "AltLeft" => Some(Key::Alt),
        "AltRight" => {
            #[cfg(target_os = "windows")]
            {
                Some(Key::RMenu)
            }
            #[cfg(not(target_os = "windows"))]
            {
                Some(Key::Alt)
            }
        }
        "MetaLeft" | "MetaRight" => Some(Key::Meta),
        "CapsLock" => Some(Key::CapsLock),
        "F1" => Some(Key::F1),
        "F2" => Some(Key::F2),
        "F3" => Some(Key::F3),
        "F4" => Some(Key::F4),
        "F5" => Some(Key::F5),
        "F6" => Some(Key::F6),
        "F7" => Some(Key::F7),
        "F8" => Some(Key::F8),
        "F9" => Some(Key::F9),
        "F10" => Some(Key::F10),
        "F11" => Some(Key::F11),
        "F12" => Some(Key::F12),
        _ => {
            // Single non-ASCII printable characters (e.g. áéíóúñ¿¡ on Spanish keyboards)
            // should always be injected via Unicode so dead-key/accented typing works accurately.
            let mut chars = key.chars();
            if let (Some(ch), None) = (chars.next(), chars.next()) {
                if !ch.is_ascii() {
                    return Some(Key::Unicode(ch));
                }
            }
            // Map physical KeyA..KeyZ & Digit0..Digit9 directly to Windows Virtual Keys
            // so Ctrl+C / Ctrl+V / Win+R / Alt+... combos work reliably from Android & Desktop!
            #[cfg(target_os = "windows")]
            {
                if let Some(number) = code.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()) {
                    if (13..=24).contains(&number) {
                        return Some(Key::Other(0x70 + number - 1));
                    }
                }
                if code.len() == 4 && code.starts_with("Key") {
                    let b = code.as_bytes()[3];
                    if b.is_ascii_uppercase() {
                        return Some(Key::Other(b as u32));
                    }
                }
                if code.len() == 6 && code.starts_with("Digit") {
                    let b = code.as_bytes()[5];
                    if b.is_ascii_digit() {
                        return Some(Key::Other(b as u32));
                    }
                }
                let numpad_vk = match code {
                    "Numpad0" => Some(0x60), "Numpad1" => Some(0x61),
                    "Numpad2" => Some(0x62), "Numpad3" => Some(0x63),
                    "Numpad4" => Some(0x64), "Numpad5" => Some(0x65),
                    "Numpad6" => Some(0x66), "Numpad7" => Some(0x67),
                    "Numpad8" => Some(0x68), "Numpad9" => Some(0x69),
                    "NumpadMultiply" => Some(0x6A), "NumpadAdd" => Some(0x6B),
                    "NumpadSubtract" => Some(0x6D), "NumpadDecimal" => Some(0x6E),
                    "NumpadDivide" => Some(0x6F), _ => None,
                };
                if let Some(vk) = numpad_vk {
                    return Some(Key::Other(vk));
                }
                // Map OEM punctuation keys to Windows Virtual Keys for Ctrl/Win shortcuts
                // (e.g. Ctrl+/, Ctrl+-, Ctrl+=, Win+.)
                let oem_vk = match code {
                    "Semicolon" => Some(0xBA),
                    "Equal" => Some(0xBB),
                    "Comma" => Some(0xBC),
                    "Minus" => Some(0xBD),
                    "Period" => Some(0xBE),
                    "Slash" => Some(0xBF),
                    "Backquote" => Some(0xC0),
                    "BracketLeft" => Some(0xDB),
                    "Backslash" => Some(0xDC),
                    "BracketRight" => Some(0xDD),
                    "Quote" => Some(0xDE),
                    "IntlBackslash" => Some(0xE2),
                    _ => None,
                };
                if let Some(vk) = oem_vk {
                    return Some(Key::Other(vk));
                }
            }
            let mut chars2 = key.chars();
            if let (Some(ch), None) = (chars2.next(), chars2.next()) {
                Some(Key::Unicode(ch))
            } else {
                None
            }
        }
    }
}
