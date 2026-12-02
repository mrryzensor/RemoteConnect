//! Real physical Privacy Screen ("Pantalla de privacidad"):
//! - Creates a topmost fullscreen black Win32 overlay covering all physical monitors
//! - Applies `SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)` so the physical
//!   monitor turns completely dark while DXGI/GDI screen capture continues seeing the
//!   unobstructed desktop for the remote technician!
//! - Locks local physical mouse & keyboard with `BlockInput(TRUE)` while active
//! - Automatically restores monitor & input on toggle-off or when the session drops.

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
                info!("Privacy Screen enabled (WDA_EXCLUDEFROMCAPTURE + BlockInput)");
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
                let _ = windows::Win32::UI::Input::KeyboardAndMouse::BlockInput(false);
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
                info!("Privacy Screen disabled and host input restored");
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
    use windows::Win32::Graphics::Gdi::{GetStockObject, BLACK_BRUSH, HBRUSH};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Input::KeyboardAndMouse::BlockInput;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DispatchMessageW, GetMessageW, GetSystemMetrics, RegisterClassW,
        SetWindowDisplayAffinity, ShowWindow, TranslateMessage, MSG, SM_CXVIRTUALSCREEN,
        SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_SHOWNA,
        WDA_EXCLUDEFROMCAPTURE, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
        WS_POPUP, WS_VISIBLE,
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

        let hwnd_res = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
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

        // Exclude this black overlay from DXGI / GDI capture so the remote viewer sees the desktop!
        if let Err(e) = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) {
            warn!(
                "SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE) failed: {:?}",
                e
            );
        }

        let _ = ShowWindow(hwnd, SW_SHOWNA);
        hwnd_store.store(hwnd.0 as isize, Ordering::SeqCst);

        // Block physical host mouse & keyboard input (best-effort; succeeds when elevated/SYSTEM)
        if let Err(e) = BlockInput(true) {
            warn!("BlockInput(true) unavailable (requires elevation): {:?}", e);
        }

        let mut msg = MSG::default();
        while enabled_flag.load(Ordering::SeqCst) && GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let _ = BlockInput(false);
        hwnd_store.store(0, Ordering::SeqCst);
        enabled_flag.store(false, Ordering::SeqCst);
    }
}
