//! Real physical Privacy Screen ("Pantalla de privacidad"):
//! - Creates a topmost fullscreen black Win32 overlay covering all physical monitors
//! - Applies `SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)` so the physical
//!   monitor turns completely dark while DXGI/GDI screen capture continues seeing the
//!   unobstructed desktop for the remote technician!
//! - Uses `WS_EX_TRANSPARENT | WS_EX_LAYERED` (alpha 255) so remote mouse clicks pass
//!   cleanly through the curtain to the desktop underneath.
//! - Installs `WH_MOUSE_LL` + `WH_KEYBOARD_LL` hooks that swallow ONLY physical hardware
//!   input (`INJECTED == 0`) while allowing 100% of RemoteConnect's `SendInput` events
//!   (`LLMHF_INJECTED` / `LLKHF_INJECTED`)!
//! - Automatically restores monitor & physical input on toggle-off or session disconnect.

use std::sync::{
    atomic::{AtomicBool, AtomicIsize, Ordering},
    Arc,
};
use tracing::{info, warn};

#[derive(Clone, Default)]
pub struct PrivacyScreenController {
    enabled: Arc<AtomicBool>,
    hwnd_raw: Arc<AtomicIsize>,
}

impl PrivacyScreenController {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::SeqCst)
    }

    pub fn set_enabled(&self, enable: bool) -> bool {
        #[cfg(windows)]
        {
            if enable {
                if self.enabled.swap(true, Ordering::SeqCst) {
                    return true;
                }
                let enabled_flag = self.enabled.clone();
                let hwnd_store = self.hwnd_raw.clone();
                std::thread::spawn(move || {
                    run_privacy_window(enabled_flag, hwnd_store);
                });
                info!("Privacy Screen enabled (WDA_EXCLUDEFROMCAPTURE + LL hardware input block)");
                true
            } else {
                self.disable_now();
                false
            }
        }
        #[cfg(not(windows))]
        {
            let _ = enable;
            false
        }
    }

    pub fn disable_now(&self) {
        #[cfg(windows)]
        {
            let was = self.enabled.swap(false, Ordering::SeqCst);
            let raw = self.hwnd_raw.swap(0, Ordering::SeqCst);
            unsafe {
                if raw != 0 {
                    let hwnd = windows::Win32::Foundation::HWND(raw as *mut std::ffi::c_void);
                    let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                        Some(hwnd),
                        windows::Win32::UI::WindowsAndMessaging::WM_CLOSE,
                        windows::Win32::Foundation::WPARAM(0),
                        windows::Win32::Foundation::LPARAM(0),
                    );
                }
            }
            if was {
                info!("Privacy Screen disabled and host physical input restored");
            }
        }
    }
}

impl Drop for PrivacyScreenController {
    fn drop(&mut self) {
        if Arc::strong_count(&self.enabled) <= 1 {
            self.disable_now();
        }
    }
}

#[cfg(windows)]
unsafe extern "system" fn privacy_mouse_hook(
    code: i32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::UI::WindowsAndMessaging::{CallNextHookEx, MSLLHOOKSTRUCT};
    const LLMHF_INJECTED: u32 = 0x0000_0001;
    const LLMHF_LOWER_IL_INJECTED: u32 = 0x0000_0002;
    if code >= 0 && lparam.0 != 0 {
        let info = &*(lparam.0 as *const MSLLHOOKSTRUCT);
        // Allow RemoteConnect's injected SendInput mouse events; block physical host mouse!
        if (info.flags & (LLMHF_INJECTED | LLMHF_LOWER_IL_INJECTED)) == 0 {
            return windows::Win32::Foundation::LRESULT(1);
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

#[cfg(windows)]
unsafe extern "system" fn privacy_keyboard_hook(
    code: i32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::UI::WindowsAndMessaging::{CallNextHookEx, KBDLLHOOKSTRUCT};
    const LLKHF_INJECTED: u32 = 0x0000_0010;
    const LLKHF_LOWER_IL_INJECTED: u32 = 0x0000_0002;
    if code >= 0 && lparam.0 != 0 {
        let info = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        // Allow RemoteConnect's injected SendInput keyboard events; block physical host keyboard!
        if (info.flags.0 & (LLKHF_INJECTED | LLKHF_LOWER_IL_INJECTED)) == 0 {
            return windows::Win32::Foundation::LRESULT(1);
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

#[cfg(windows)]
unsafe extern "system" fn privacy_wnd_proc(
    hwnd: windows::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::UI::WindowsAndMessaging::{
        DefWindowProcW, DestroyWindow, PostQuitMessage, WM_CLOSE, WM_DESTROY,
    };
    match msg {
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            windows::Win32::Foundation::LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            windows::Win32::Foundation::LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[cfg(windows)]
fn run_privacy_window(enabled_flag: Arc<AtomicBool>, hwnd_store: Arc<AtomicIsize>) {
    use windows::core::w;
    use windows::Win32::Foundation::COLORREF;
    use windows::Win32::Graphics::Gdi::{GetStockObject, BLACK_BRUSH, HBRUSH};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DispatchMessageW, GetMessageW, GetSystemMetrics, RegisterClassW,
        SetLayeredWindowAttributes, SetWindowDisplayAffinity, SetWindowsHookExW, ShowWindow,
        TranslateMessage, UnhookWindowsHookEx, LWA_ALPHA, MSG, SM_CXVIRTUALSCREEN,
        SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_SHOWNA,
        WDA_EXCLUDEFROMCAPTURE, WH_KEYBOARD_LL, WH_MOUSE_LL, WNDCLASSW, WS_EX_LAYERED,
        WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
        WS_VISIBLE,
    };

    unsafe {
        let hinstance = GetModuleHandleW(None).unwrap_or_default();
        let class_name = w!("RemoteConnectPrivacyCurtain");
        let black_brush = HBRUSH(GetStockObject(BLACK_BRUSH).0);
        let wc = WNDCLASSW {
            lpfnWndProc: Some(privacy_wnd_proc),
            hInstance: hinstance.into(),
            hbrBackground: black_brush,
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1920);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1080);

        // WS_EX_LAYERED + WS_EX_TRANSPARENT makes the black curtain 100% click-through
        // for RemoteConnect's remote mouse clicks while staying 100% opaque black physically!
        let hwnd_res = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT,
            class_name,
            w!("RemoteConnect Privacy Screen"),
            WS_POPUP | WS_VISIBLE,
            vx,
            vy,
            vw,
            vh,
            None,
            None,
            Some(hinstance.into()),
            None,
        );

        let Ok(hwnd) = hwnd_res else {
            warn!("Failed to create Privacy Screen Win32 overlay window");
            enabled_flag.store(false, Ordering::SeqCst);
            return;
        };

        // 100% opaque solid black (alpha = 255)
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);

        // Exclude this black overlay from DXGI / GDI capture so the remote viewer sees the desktop!
        if let Err(e) = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) {
            warn!(
                "SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE) failed: {:?}",
                e
            );
        }

        let _ = ShowWindow(hwnd, SW_SHOWNA);
        hwnd_store.store(hwnd.0 as isize, Ordering::SeqCst);

        // Install LL hooks to block ONLY physical host mouse/keyboard while allowing remote SendInput
        let mouse_hook = SetWindowsHookExW(WH_MOUSE_LL, Some(privacy_mouse_hook), None, 0).ok();
        let kbd_hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(privacy_keyboard_hook), None, 0).ok();

        let mut msg = MSG::default();
        while enabled_flag.load(Ordering::SeqCst) && GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        if let Some(h) = mouse_hook {
            let _ = UnhookWindowsHookEx(h);
        }
        if let Some(h) = kbd_hook {
            let _ = UnhookWindowsHookEx(h);
        }
        hwnd_store.store(0, Ordering::SeqCst);
        enabled_flag.store(false, Ordering::SeqCst);
    }
}
