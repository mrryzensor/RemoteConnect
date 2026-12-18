//! Persistent, zero-allocation Windows GDI screen capturer (`CreateDIBSection` + `BitBlt`).
//!
//! Advantages over both `xcap` and DXGI Desktop Duplication for remote desktop:
//! - **No remote cursor**: `BitBlt(SRCCOPY)` never bakes the host mouse pointer into the
//!   captured frame, so the viewer sees only their own zero-latency local cursor.
//! - **Zero per-frame allocations**: Reuses a single `HDC` + `HBITMAP` DIB section (no 8 MB
//!   heap alloc/free or `GetDIBits` copy per frame, and no `BGRA -> RGBA` swizzle pass).
//! - **Rock-solid**: Never fails with `DXGI_ERROR_ACCESS_LOST` on UAC/resolution/GPU switches.

use std::ffi::c_void;
use std::mem;

use anyhow::{anyhow, Result};
use windows::core::PCWSTR;
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, GetObjectW,
    ReleaseDC, SelectObject, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    HBITMAP, HDC, HGDIOBJ, SRCCOPY,
};
use windows::Win32::System::Power::{
    SetThreadExecutionState, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER,
    HKEY_USERS, KEY_READ,
};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, GetThreadDesktop, GetUserObjectInformationW, OpenInputDesktop, SetThreadDesktop,
    DESKTOP_ACCESS_FLAGS, HDESK, UOI_NAME,
};

/// Wake the Windows display and keep it awake while a remote session is active.
pub(crate) fn keep_display_awake() {
    unsafe {
        let _ = SetThreadExecutionState(ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED);
    }
}
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DrawIconEx, GetCursorInfo, GetIconInfo, LoadCursorW, CURSORINFO, CURSOR_SHOWING, DI_NORMAL,
    ICONINFO, IDC_APPSTARTING, IDC_ARROW, IDC_CROSS, IDC_HAND, IDC_HELP, IDC_IBEAM, IDC_NO,
    IDC_SIZEALL, IDC_SIZENESW, IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE, IDC_UPARROW, IDC_WAIT,
};

/// Read the live Windows `CursorBaseSize` (32..256 px) from `Control Panel\Cursors`.
/// Works both in normal user mode (`HKCU`) and when running as `LocalSystem` (`HKEY_USERS\<SID>`).
/// Throttled to every 40ms so shake-to-enlarge cursor animations update smoothly at ~25Hz.
fn read_live_cursor_base_size() -> i32 {
    thread_local! {
        static CACHE: std::cell::Cell<(Option<std::time::Instant>, i32)> = const { std::cell::Cell::new((None, 32)) };
    }
    if let Some(cached) = CACHE.with(|c| {
        let (ts, val) = c.get();
        if let Some(t) = ts {
            if t.elapsed() < std::time::Duration::from_millis(40) {
                return Some(val);
            }
        }
        None
    }) {
        return cached;
    }

    fn query_dword(root: HKEY, subkey: &str) -> Option<i32> {
        let sub_w: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
        let val_w: Vec<u16> = "CursorBaseSize"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            let mut hkey = HKEY::default();
            if RegOpenKeyExW(root, PCWSTR(sub_w.as_ptr()), Some(0), KEY_READ, &mut hkey).is_err() {
                return None;
            }
            let mut data: u32 = 0;
            let mut size = mem::size_of::<u32>() as u32;
            let ok = RegQueryValueExW(
                hkey,
                PCWSTR(val_w.as_ptr()),
                None,
                None,
                Some(&mut data as *mut u32 as *mut u8),
                Some(&mut size),
            )
            .is_ok();
            let _ = RegCloseKey(hkey);
            if ok && (16..=512).contains(&data) {
                Some(data as i32)
            } else {
                None
            }
        }
    }

    let mut size = query_dword(HKEY_CURRENT_USER, "Control Panel\\Cursors").unwrap_or(32);

    // When running under LocalSystem (RemoteConnectSvc), HKCU is SYSTEM; scan logged-in user SIDs
    unsafe {
        let mut idx = 0u32;
        loop {
            let mut name_buf = [0u16; 128];
            let mut name_len = name_buf.len() as u32;
            if RegEnumKeyExW(
                HKEY_USERS,
                idx,
                Some(windows::core::PWSTR(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                None,
                None,
                None,
            )
            .is_err()
            {
                break;
            }
            idx += 1;
            let sid = String::from_utf16_lossy(&name_buf[..name_len as usize]);
            if sid.starts_with("S-1-5-21-") && !sid.ends_with("_Classes") {
                if let Some(v) = query_dword(HKEY_USERS, &format!("{}\\Control Panel\\Cursors", sid))
                {
                    size = size.max(v);
                }
            }
        }
    }

    CACHE.with(|c| c.set((Some(std::time::Instant::now()), size)));
    size
}

/// Returns the canonical shape name of the live Windows cursor (e.g. `"default"`, `"text"`,
/// `"pointer"`, `"ew-resize"`, etc.), or `"hidden"` when Windows hides the cursor.
pub fn get_current_cursor_shape() -> Option<&'static str> {
    let switched = sync_thread_to_input_desktop();

    thread_local! {
        static HANDLES: std::cell::RefCell<Vec<(usize, &'static str)>> =
            const { std::cell::RefCell::new(Vec::new()) };
    }

    let load_handles = |out: &mut Vec<(usize, &'static str)>| unsafe {
        out.clear();
        let specs = [
            (IDC_ARROW, "default"),
            (IDC_IBEAM, "text"),
            (IDC_HAND, "pointer"),
            (IDC_WAIT, "wait"),
            (IDC_APPSTARTING, "progress"),
            (IDC_CROSS, "crosshair"),
            (IDC_SIZEALL, "move"),
            (IDC_SIZEWE, "ew-resize"),
            (IDC_SIZENS, "ns-resize"),
            (IDC_SIZENWSE, "nwse-resize"),
            (IDC_SIZENESW, "nesw-resize"),
            (IDC_NO, "not-allowed"),
            (IDC_HELP, "help"),
            (IDC_UPARROW, "default"),
        ];
        for (idc, name) in specs {
            if let Ok(h) = LoadCursorW(None, idc) {
                if !h.is_invalid() {
                    out.push((h.0 as usize, name));
                }
            }
        }
    };

    HANDLES.with(|cell| {
        let mut list = cell.borrow_mut();
        if switched || list.is_empty() {
            load_handles(&mut list);
        }
    });

    unsafe {
        let mut ci = CURSORINFO {
            cbSize: mem::size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        if GetCursorInfo(&mut ci).is_err() {
            return None;
        }
        if (ci.flags.0 & CURSOR_SHOWING.0) == 0 || ci.hCursor.is_invalid() {
            return Some("hidden");
        }
        let hval = ci.hCursor.0 as usize;
        let matched = HANDLES.with(|cell| {
            cell.borrow()
                .iter()
                .find(|(h, _)| *h == hval)
                .map(|(_, name)| *name)
        });
        Some(matched.unwrap_or("default"))
    }
}

/// Enable Per-Monitor DPI Awareness v2 so `BitBlt`, `GetCursorInfo`, `GetSystemMetrics`,
/// and `SendInput` all operate in true 1:1 physical pixels on 125%/150%/200% displays.
pub fn enable_per_monitor_dpi_awareness() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

use crate::capture::{get_display_bounds, DisplayBounds};

fn desktop_name(hdesk: HDESK) -> Option<String> {
    if hdesk.is_invalid() {
        return None;
    }
    let mut buf = [0u16; 128];
    let mut needed = 0u32;
    let ok = unsafe {
        GetUserObjectInformationW(
            windows::Win32::Foundation::HANDLE(hdesk.0),
            UOI_NAME,
            Some(buf.as_mut_ptr() as *mut c_void),
            (buf.len() * mem::size_of::<u16>()) as u32,
            Some(&mut needed),
        )
        .is_ok()
    };
    if !ok {
        return None;
    }
    let len = (needed as usize / 2).min(buf.len());
    Some(
        String::from_utf16_lossy(&buf[..len])
            .trim_matches('\0')
            .to_string(),
    )
}

/// Attach the current OS thread to Windows' active input desktop (`Default`, `Winlogon` lock/login
/// screen, or UAC secure desktop). Throttled per-thread to every 300ms to avoid kernel overhead
/// on every 60Hz frame/mouse event while still reacting swiftly to desktop switches.
pub(crate) fn sync_thread_to_input_desktop() -> bool {
    thread_local! {
        static LAST_CHECK: std::cell::Cell<Option<std::time::Instant>> = const { std::cell::Cell::new(None) };
    }
    let should_check = LAST_CHECK.with(|c| match c.get() {
        Some(t) if t.elapsed() < std::time::Duration::from_millis(300) => false,
        _ => {
            c.set(Some(std::time::Instant::now()));
            true
        }
    });
    if !should_check {
        return false;
    }
    sync_thread_to_input_desktop_now()
}

pub(crate) fn sync_thread_to_input_desktop_now() -> bool {
    unsafe {
        let Ok(input_desk) = OpenInputDesktop(
            windows::Win32::System::StationsAndDesktops::DESKTOP_CONTROL_FLAGS(0),
            false,
            DESKTOP_ACCESS_FLAGS(0x01FF),
        ) else {
            return false;
        };
        if input_desk.is_invalid() {
            return false;
        }
        let cur_name = GetThreadDesktop(GetCurrentThreadId())
            .ok()
            .and_then(desktop_name);
        let same = match (cur_name, desktop_name(input_desk)) {
            (Some(a), Some(b)) => a.eq_ignore_ascii_case(&b),
            _ => false,
        };
        if same {
            let _ = CloseDesktop(input_desk);
            return false;
        }
        let switched = SetThreadDesktop(input_desk).is_ok();
        let _ = CloseDesktop(input_desk);
        switched
    }
}

pub struct WinGdiCapturer {
    bounds: DisplayBounds,
    screen_dc: HDC,
    mem_dc: HDC,
    bitmap: HBITMAP,
    old_obj: HGDIOBJ,
    bits_ptr: *const u8,
    byte_len: usize,
}

// SAFETY: `WinGdiCapturer` is only ever owned and used by the single capture OS thread.
unsafe impl Send for WinGdiCapturer {}

impl WinGdiCapturer {
    pub fn new(display_index: usize) -> Result<Self> {
        let bounds = get_display_bounds(display_index)?;
        if bounds.width == 0 || bounds.height == 0 {
            return Err(anyhow!("Display {} has zero dimensions", display_index));
        }

        unsafe {
            let screen_dc = GetDC(None);
            if screen_dc.is_invalid() {
                return Err(anyhow!("GetDC(NULL) failed"));
            }

            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            if mem_dc.is_invalid() {
                let _ = ReleaseDC(None, screen_dc);
                return Err(anyhow!("CreateCompatibleDC failed"));
            }

            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: bounds.width as i32,
                    biHeight: -(bounds.height as i32), // top-down DIB
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    biSizeImage: 0,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut bits: *mut c_void = std::ptr::null_mut();
            let bitmap = match CreateDIBSection(
                Some(mem_dc),
                &bmi,
                DIB_RGB_COLORS,
                &mut bits,
                None,
                0,
            ) {
                Ok(bmp) if !bmp.is_invalid() && !bits.is_null() => bmp,
                Ok(_) => {
                    let _ = DeleteDC(mem_dc);
                    let _ = ReleaseDC(None, screen_dc);
                    return Err(anyhow!("CreateDIBSection returned null bitmap/bits"));
                }
                Err(e) => {
                    let _ = DeleteDC(mem_dc);
                    let _ = ReleaseDC(None, screen_dc);
                    return Err(anyhow!("CreateDIBSection failed: {:?}", e));
                }
            };

            let old_obj = SelectObject(mem_dc, HGDIOBJ(bitmap.0));
            let byte_len = (bounds.width as usize) * (bounds.height as usize) * 4;

            Ok(Self {
                bounds,
                screen_dc,
                mem_dc,
                bitmap,
                old_obj,
                bits_ptr: bits as *const u8,
                byte_len,
            })
        }
    }

    /// Capture the monitor directly into the persistent BGRA DIB buffer.
    /// Returns `(bgra_slice, width, height, cursor_sig)` where `cursor_sig` hashes the cursor
    /// position & icon handle so even a 1px cursor move or shape change never gets hash-skipped.
    pub fn capture_bgra(&mut self, draw_cursor: bool) -> Result<(&[u8], usize, usize, u64)> {
        keep_display_awake();
        unsafe {
            // Switch capture thread to active input desktop (Winlogon lock screen / UAC / Default)
            if sync_thread_to_input_desktop() {
                let _ = ReleaseDC(None, self.screen_dc);
                let new_dc = GetDC(None);
                if !new_dc.is_invalid() {
                    self.screen_dc = new_dc;
                }
            }

            if BitBlt(
                self.mem_dc,
                0,
                0,
                self.bounds.width as i32,
                self.bounds.height as i32,
                Some(self.screen_dc),
                self.bounds.x,
                self.bounds.y,
                SRCCOPY,
            )
            .is_err()
            {
                let _ = sync_thread_to_input_desktop_now();
                // Re-acquire desktop DC once on transient desktop switch / lock screen transition
                let _ = ReleaseDC(None, self.screen_dc);
                let new_dc = GetDC(None);
                if !new_dc.is_invalid() {
                    self.screen_dc = new_dc;
                }
                BitBlt(
                    self.mem_dc,
                    0,
                    0,
                    self.bounds.width as i32,
                    self.bounds.height as i32,
                    Some(self.screen_dc),
                    self.bounds.x,
                    self.bounds.y,
                    SRCCOPY,
                )
                .map_err(|e| anyhow!("BitBlt failed: {:?}", e))?;
            }

            let mut cursor_sig: u64 = 0;
            if draw_cursor {
                let mut ci = CURSORINFO {
                    cbSize: mem::size_of::<CURSORINFO>() as u32,
                    ..Default::default()
                };
                if GetCursorInfo(&mut ci).is_ok()
                    && (ci.flags.0 & CURSOR_SHOWING.0) != 0
                    && !ci.hCursor.is_invalid()
                {
                    let mut icon_w: i32 = 32;
                    let mut icon_h: i32 = 32;
                    let mut hot_x: i32 = 0;
                    let mut hot_y: i32 = 0;
                    let mut ii = ICONINFO::default();
                    if GetIconInfo(ci.hCursor.into(), &mut ii).is_ok() {
                        hot_x = ii.xHotspot as i32;
                        hot_y = ii.yHotspot as i32;
                        let mut bm = BITMAP::default();
                        if !ii.hbmColor.is_invalid() {
                            if GetObjectW(
                                HGDIOBJ(ii.hbmColor.0),
                                mem::size_of::<BITMAP>() as i32,
                                Some(&mut bm as *mut BITMAP as *mut c_void),
                            ) > 0
                                && bm.bmWidth > 0
                                && bm.bmHeight > 0
                            {
                                icon_w = bm.bmWidth;
                                icon_h = bm.bmHeight;
                            }
                            let _ = DeleteObject(HGDIOBJ(ii.hbmColor.0));
                        } else if !ii.hbmMask.is_invalid() {
                            if GetObjectW(
                                HGDIOBJ(ii.hbmMask.0),
                                mem::size_of::<BITMAP>() as i32,
                                Some(&mut bm as *mut BITMAP as *mut c_void),
                            ) > 0
                                && bm.bmWidth > 0
                                && bm.bmHeight > 0
                            {
                                icon_w = bm.bmWidth;
                                icon_h = (bm.bmHeight / 2).max(1);
                            }
                        }
                        if !ii.hbmMask.is_invalid() {
                            let _ = DeleteObject(HGDIOBJ(ii.hbmMask.0));
                        }
                    }

                    // Respect BOTH custom oversized HCURSOR bitmaps AND Windows live CursorBaseSize
                    // (e.g., shake-to-enlarge cursor apps & Windows Accessibility pointer size).
                    let base_size = read_live_cursor_base_size();
                    let draw_w = icon_w.max(base_size);
                    let draw_h = icon_h.max(base_size);
                    let scaled_hot_x = (hot_x * draw_w) / icon_w.max(1);
                    let scaled_hot_y = (hot_y * draw_h) / icon_h.max(1);
                    let x = ci.ptScreenPos.x - self.bounds.x - scaled_hot_x;
                    let y = ci.ptScreenPos.y - self.bounds.y - scaled_hot_y;

                    cursor_sig = ((ci.ptScreenPos.x as u64) << 32)
                        ^ (ci.ptScreenPos.y as u64)
                        ^ ((ci.hCursor.0 as usize as u64).rotate_left(17))
                        ^ ((draw_w as u64) << 48)
                        ^ ((draw_h as u64) << 8);

                    let _ = DrawIconEx(
                        self.mem_dc,
                        x,
                        y,
                        ci.hCursor.into(),
                        draw_w,
                        draw_h,
                        0,
                        None,
                        DI_NORMAL,
                    );
                }
            }

            let slice = std::slice::from_raw_parts(self.bits_ptr, self.byte_len);
            Ok((
                slice,
                self.bounds.width as usize,
                self.bounds.height as usize,
                cursor_sig,
            ))
        }
    }
}

impl Drop for WinGdiCapturer {
    fn drop(&mut self) {
        unsafe {
            if !self.mem_dc.is_invalid() {
                if !self.old_obj.is_invalid() {
                    let _ = SelectObject(self.mem_dc, self.old_obj);
                }
                if !self.bitmap.is_invalid() {
                    let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
                }
                let _ = DeleteDC(self.mem_dc);
            }
            if !self.screen_dc.is_invalid() {
                let _ = ReleaseDC(None, self.screen_dc);
            }
        }
    }
}
