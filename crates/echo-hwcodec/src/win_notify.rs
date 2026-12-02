//! Native Windows desktop toast notifications via Win32 `Shell_NotifyIconW` (`NIF_INFO`).
//!
//! Delivers instant Windows 10/11 Action Center notifications with zero subprocesses,
//! zero console windows, and automatic tray icon cleanup after display.

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use windows::core::PCWSTR;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_TIP, NIIF_INFO, NIIF_NOSOUND, NIM_ADD, NIM_DELETE,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, LoadIconW, HWND_MESSAGE, IDI_APPLICATION, WINDOW_EX_STYLE,
    WINDOW_STYLE,
};

static NEXT_NOTIFY_ID: AtomicU32 = AtomicU32::new(100);

fn encode_utf16_fixed<const N: usize>(src: &str) -> [u16; N] {
    let mut buf = [0_u16; N];
    let mut idx = 0_usize;
    for ch in src.chars() {
        let mut tmp = [0_u16; 2];
        let encoded = ch.encode_utf16(&mut tmp);
        if idx + encoded.len() >= N {
            break;
        }
        for u in &*encoded {
            buf[idx] = *u;
            idx += 1;
        }
    }
    buf
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Shows a native Windows desktop notification on a detached short-lived thread.
pub fn show_desktop_notification(title: &str, body: &str) {
    let title_owned = title.trim().to_owned();
    let body_owned = body.trim().to_owned();
    if title_owned.is_empty() && body_owned.is_empty() {
        return;
    }

    let uid = NEXT_NOTIFY_ID.fetch_add(1, Ordering::Relaxed);
    let _ = std::thread::Builder::new()
        .name("echo-win-notify".to_owned())
        .spawn(move || {
            let class_name = to_wide_null("STATIC");
            let win_name = to_wide_null("EchoNotify");
            // SAFETY: Win32 message-only window (`HWND_MESSAGE`) created and destroyed on the same thread.
            let hwnd = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    PCWSTR(class_name.as_ptr()),
                    PCWSTR(win_name.as_ptr()),
                    WINDOW_STYLE(0),
                    0,
                    0,
                    0,
                    0,
                    HWND_MESSAGE,
                    None,
                    None,
                    None,
                )
            };
            let Ok(hwnd) = hwnd else {
                return;
            };
            if hwnd == HWND::default() {
                return;
            }

            // SAFETY: Standard system icon lookup; handle does not require destruction.
            let icon = unsafe { LoadIconW(None, IDI_APPLICATION) }.unwrap_or_default();

            #[allow(clippy::cast_possible_truncation)]
            let cb_size = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            let mut nid = NOTIFYICONDATAW {
                cbSize: cb_size,
                hWnd: hwnd,
                uID: uid,
                uFlags: NIF_ICON | NIF_TIP | NIF_INFO,
                hIcon: icon,
                szTip: encode_utf16_fixed::<128>("Echo"),
                szInfoTitle: encode_utf16_fixed::<64>(&title_owned),
                szInfo: encode_utf16_fixed::<256>(&body_owned),
                dwInfoFlags: NIIF_INFO | NIIF_NOSOUND,
                ..Default::default()
            };

            // SAFETY: `nid` is properly sized and valid for the duration of the Win32 call.
            let added = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) }.as_bool();
            if added {
                std::thread::sleep(Duration::from_secs(6));
                nid.uFlags = NIF_ICON;
                // SAFETY: Removes the temporary notification icon cleanly.
                let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &nid) };
            }
            // SAFETY: Destroys the temporary hidden message-only window owned by this thread.
            let _ = unsafe { DestroyWindow(hwnd) };
        });
}
