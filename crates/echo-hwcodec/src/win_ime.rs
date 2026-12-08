//! Native Windows IMM32 / TSF (`Win + .` Emoji Panel) enabler and HWND subclass hook.
//!
//! `winit 0.30` disables IMM32 (`ImmAssociateContextEx(hwnd, 0, IACE_CHILDREN)`) at window creation
//! and `iced_winit 0.13` never enables IME or forwards `WindowEvent::Ime(Ime::Commit)`.
//! As a result, Windows `TextInputHost.exe` (`Win + .`) cannot attach arrow-key navigation or
//! commit selected emojis to Echo's window.
//!
//! This module restores `IACE_DEFAULT` on Echo's HWND, maintains an invisible Win32 caret position
//! near the chat composer, and captures committed Unicode emoji strings via `WM_IME_COMPOSITION`,
//! `WM_UNICHAR`, and UTF-16 surrogate-pair `WM_CHAR` messages without interfering with normal typing.

use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, AtomicU16, AtomicU64, Ordering};
use std::sync::Mutex;

use tracing::info;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::InvalidateRect;
use windows::Win32::UI::Input::Ime::{
    ImmAssociateContextEx, ImmGetCompositionStringW, ImmGetContext, ImmReleaseContext,
    ImmSetCompositionWindow, CFS_POINT, COMPOSITIONFORM, GCS_RESULTSTR, HIMC, IACE_DEFAULT,
};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateCaret, KillTimer, SetCaretPos, SetTimer, UNICODE_NOCHAR, WM_CHAR, WM_ENTERSIZEMOVE,
    WM_EXITSIZEMOVE, WM_IME_COMPOSITION, WM_IME_STARTCOMPOSITION, WM_NCDESTROY, WM_SETFOCUS,
    WM_TIMER, WM_UNICHAR,
};

const ECHO_IME_SUBCLASS_ID: usize = 0xEC40_1337;
const ECHO_RESIZE_TIMER_ID: usize = 0xEC40_7143;

static SUBCLASSED_HWND: AtomicU64 = AtomicU64::new(0);
static CARET_X: AtomicI32 = AtomicI32::new(420);
static CARET_Y: AtomicI32 = AtomicI32::new(820);
static PENDING_HIGH_SURROGATE: AtomicU16 = AtomicU16::new(0);
static COMMITTED_TEXT_QUEUE: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Enables Windows IMM32 / TSF (`Win + .` Emoji Panel arrow navigation + Enter + click insertion)
/// on Echo's native `HWND`. Safe to call multiple times (idempotent per HWND).
pub fn enable_windows_emoji_ime(raw_hwnd: u64) {
    if raw_hwnd == 0 {
        return;
    }
    let hwnd = HWND(raw_hwnd as *mut c_void);

    // Always restore default IMM32/TSF association so `TextInputHost.exe` (`Win + .`) attaches!
    unsafe {
        let _ = ImmAssociateContextEx(hwnd, HIMC::default(), IACE_DEFAULT);
    }

    let prev = SUBCLASSED_HWND.swap(raw_hwnd, Ordering::SeqCst);
    if prev != raw_hwnd {
        let installed = unsafe {
            SetWindowSubclass(hwnd, Some(echo_ime_subclass_proc), ECHO_IME_SUBCLASS_ID, 0)
        };
        info!(
            hwnd = raw_hwnd,
            subclass_ok = installed.as_bool(),
            "Enabled Windows IMM32/TSF support for Win+. emoji panel"
        );
    }

    apply_ime_caret_hint(hwnd);
}

/// Updates the invisible Win32 caret and IMM composition anchor near the bottom chat composer bar
/// so the Windows `Win + .` Emoji Panel opens cleanly right above the input field.
pub fn update_windows_ime_caret_position(raw_hwnd: u64, x_px: i32, y_px: i32) {
    if raw_hwnd == 0 {
        return;
    }
    CARET_X.store(x_px.max(32), Ordering::Relaxed);
    CARET_Y.store(y_px.max(32), Ordering::Relaxed);
    let hwnd = HWND(raw_hwnd as *mut c_void);
    apply_ime_caret_hint(hwnd);
}

/// Drains any Unicode emoji / IME strings committed from the Windows `Win + .` panel since last call.
#[must_use]
pub fn drain_windows_ime_commits() -> Vec<String> {
    let Ok(mut guard) = COMMITTED_TEXT_QUEUE.lock() else {
        return Vec::new();
    };
    std::mem::take(&mut *guard)
}

fn push_committed_text(s: String) {
    if s.is_empty() {
        return;
    }
    if let Ok(mut guard) = COMMITTED_TEXT_QUEUE.lock() {
        if guard.len() < 64 {
            guard.push(s);
        }
    }
}

fn apply_ime_caret_hint(hwnd: HWND) {
    let x = CARET_X.load(Ordering::Relaxed);
    let y = CARET_Y.load(Ordering::Relaxed);
    unsafe {
        // Invisible Win32 caret (CreateCaret without ShowCaret) lets Windows TSF/TextInputHost
        // recognize an active editable region and anchor the `Win + .` popup above the composer.
        let _ = CreateCaret(hwnd, None, 1, 18);
        let _ = SetCaretPos(x, y);

        let himc = ImmGetContext(hwnd);
        if !himc.is_invalid() {
            let comp = COMPOSITIONFORM {
                dwStyle: CFS_POINT,
                ptCurrentPos: POINT { x, y },
                rcArea: Default::default(),
            };
            let _ = ImmSetCompositionWindow(himc, &comp);
            let _ = ImmReleaseContext(hwnd, himc);
        }
    }
}

const fn is_bmp_emoji_or_joiner(code_unit: u16) -> bool {
    matches!(
        code_unit,
        0x200D
            | 0x203C
            | 0x2049
            | 0x20E3
            | 0x2122
            | 0x2139
            | 0x2190..=0x21FF
            | 0x2300..=0x23FF
            | 0x25A0..=0x25FF
            | 0x2600..=0x27BF
            | 0x2934..=0x2935
            | 0x2B00..=0x2BFF
            | 0x3030
            | 0x303D
            | 0x3297
            | 0x3299
            | 0xFE0F
    )
}

unsafe extern "system" fn echo_ime_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    uid_subclass: usize,
    _dw_ref_data: usize,
) -> LRESULT {
    match msg {
        WM_SETFOCUS => {
            let _ = ImmAssociateContextEx(hwnd, HIMC::default(), IACE_DEFAULT);
            apply_ime_caret_hint(hwnd);
            DefSubclassProc(hwnd, msg, wparam, lparam)
        }
        WM_IME_STARTCOMPOSITION => {
            apply_ime_caret_hint(hwnd);
            LRESULT(0)
        }
        WM_IME_COMPOSITION => {
            if (lparam.0 as u32 & GCS_RESULTSTR.0) != 0 {
                let himc = ImmGetContext(hwnd);
                if !himc.is_invalid() {
                    let byte_len = ImmGetCompositionStringW(himc, GCS_RESULTSTR, None, 0);
                    if byte_len > 0 {
                        let u16_count = (byte_len as usize) / 2;
                        let mut buf = vec![0_u16; u16_count];
                        let copied = ImmGetCompositionStringW(
                            himc,
                            GCS_RESULTSTR,
                            Some(buf.as_mut_ptr().cast::<c_void>()),
                            byte_len as u32,
                        );
                        if copied > 0 {
                            let valid_u16 = (copied as usize / 2).min(buf.len());
                            let text = String::from_utf16_lossy(&buf[..valid_u16]);
                            if !text.is_empty() {
                                push_committed_text(text);
                            }
                        }
                    }
                    let _ = ImmReleaseContext(hwnd, himc);
                }
            }
            LRESULT(0)
        }
        WM_UNICHAR => {
            let cp = wparam.0 as u32;
            if cp == UNICODE_NOCHAR {
                return LRESULT(1);
            }
            if let Some(ch) = char::from_u32(cp) {
                if !ch.is_control() {
                    push_committed_text(ch.to_string());
                    return LRESULT(0);
                }
            }
            DefSubclassProc(hwnd, msg, wparam, lparam)
        }
        WM_CHAR => {
            let unit = (wparam.0 & 0xFFFF) as u16;
            if (0xD800..=0xDBFF).contains(&unit) {
                // High UTF-16 surrogate from Windows `Win + .` / `SendInput(KEYEVENTF_UNICODE)`
                PENDING_HIGH_SURROGATE.store(unit, Ordering::SeqCst);
                return LRESULT(0);
            }
            if (0xDC00..=0xDFFF).contains(&unit) {
                // Low UTF-16 surrogate completing a full emoji scalar (0x10000..=0x10FFFF)
                let hi = PENDING_HIGH_SURROGATE.swap(0, Ordering::SeqCst);
                if (0xD800..=0xDBFF).contains(&hi) {
                    let scalar =
                        0x10000 + ((u32::from(hi - 0xD800) << 10) | u32::from(unit - 0xDC00));
                    if let Some(ch) = char::from_u32(scalar) {
                        push_committed_text(ch.to_string());
                    }
                }
                return LRESULT(0);
            }

            PENDING_HIGH_SURROGATE.store(0, Ordering::SeqCst);

            if is_bmp_emoji_or_joiner(unit) {
                if let Some(ch) = char::from_u32(u32::from(unit)) {
                    push_committed_text(ch.to_string());
                    return LRESULT(0);
                }
            }

            DefSubclassProc(hwnd, msg, wparam, lparam)
        }
        WM_ENTERSIZEMOVE => {
            // Keep winit/iced redrawing at ~60 Hz throughout Windows' blocking modal drag-resize
            // loop so live video streams & mosaic spring animations NEVER freeze when pausing the mouse!
            let _ = SetTimer(hwnd, ECHO_RESIZE_TIMER_ID, 16, None);
            DefSubclassProc(hwnd, msg, wparam, lparam)
        }
        WM_EXITSIZEMOVE => {
            let _ = KillTimer(hwnd, ECHO_RESIZE_TIMER_ID);
            let _ = InvalidateRect(hwnd, None, false);
            DefSubclassProc(hwnd, msg, wparam, lparam)
        }
        WM_TIMER if wparam.0 == ECHO_RESIZE_TIMER_ID => {
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_NCDESTROY => {
            let _ = KillTimer(hwnd, ECHO_RESIZE_TIMER_ID);
            let _ = RemoveWindowSubclass(hwnd, Some(echo_ime_subclass_proc), uid_subclass);
            SUBCLASSED_HWND.store(0, Ordering::SeqCst);
            DefSubclassProc(hwnd, msg, wparam, lparam)
        }
        _ => DefSubclassProc(hwnd, msg, wparam, lparam),
    }
}
