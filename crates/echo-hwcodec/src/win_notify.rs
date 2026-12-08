//! Native Windows 10/11 WinRT Interactive Toast Notifications (`ToastNotificationManager`)
//! with circular user/group profile avatars (`appLogoOverride`) and interactive Accept/Reject
//! incoming-call action buttons, plus automatic fallback to Win32 `Shell_NotifyIconW`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use windows::core::{IInspectable, Interface, GUID, HSTRING, PCWSTR, PROPVARIANT};
use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::{
    ToastActivatedEventArgs, ToastNotification, ToastNotificationManager,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, IPersistFile, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, PROPERTYKEY};
use windows::Win32::UI::Shell::{
    IShellLinkW, SetCurrentProcessExplicitAppUserModelID, ShellLink, Shell_NotifyIconW, NIF_ICON,
    NIF_INFO, NIF_TIP, NIIF_INFO, NIIF_NOSOUND, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, LoadIconW, HWND_MESSAGE, IDI_APPLICATION, WINDOW_EX_STYLE,
    WINDOW_STYLE,
};

use crate::DesktopNotificationAction;

const ECHO_AUMID: &str = "Echo.Chat.Desktop";
const INCOMING_CALL_TOAST_TAG: &str = "echo_incoming_call";
const INCOMING_CALL_TOAST_GROUP: &str = "echo_calls";

/// `System.AppUserModel.ID` (`{9F4C2855-9F79-4B39-A8D0-E1D42DE1D5F3}`, pid `5`).
const PKEY_APP_USER_MODEL_ID: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x9f4c_2855_9f79_4b39_a8d0_e1d4_2de1_d5f3),
    pid: 5,
};

static NEXT_NOTIFY_ID: AtomicU32 = AtomicU32::new(100);
static AUMID_READY: AtomicBool = AtomicBool::new(false);
static PENDING_ACTIONS: Mutex<Vec<DesktopNotificationAction>> = Mutex::new(Vec::new());

/// Drains all pending interactive Windows notification actions (`AcceptCall`, `RejectCall`,
/// `OpenConversation`) triggered by the user clicking a Windows toast or button.
#[must_use]
pub fn drain_desktop_notification_actions() -> Vec<DesktopNotificationAction> {
    let Ok(mut guard) = PENDING_ACTIONS.lock() else {
        return Vec::new();
    };
    std::mem::take(&mut *guard)
}

fn push_action(action: DesktopNotificationAction) {
    if let Ok(mut guard) = PENDING_ACTIONS.lock() {
        if guard.len() < 32 {
            guard.push(action);
        }
    }
}

fn xml_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if c.is_control() && c != '\n' && c != '\t' => {}
            c => out.push(c),
        }
    }
    out
}

fn path_to_file_uri(path: &Path) -> String {
    let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut raw = abs.to_string_lossy().into_owned();
    if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        raw = stripped.to_owned();
    }
    let slashed = raw.replace('\\', "/");
    let mut encoded = String::with_capacity(slashed.len() + 16);
    encoded.push_str("file:///");
    for ch in slashed.chars() {
        match ch {
            ' ' => encoded.push_str("%20"),
            '#' => encoded.push_str("%23"),
            '%' => encoded.push_str("%25"),
            '?' => encoded.push_str("%3F"),
            c => encoded.push(c),
        }
    }
    encoded
}

fn parse_toast_args(args: &str) -> Option<DesktopNotificationAction> {
    let mut action = "";
    let mut call_id = "";
    let mut conv_id = "";
    for pair in args.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            match k {
                "action" => action = v,
                "call_id" => call_id = v,
                "conv_id" => conv_id = v,
                _ => {}
            }
        }
    }
    match action {
        "accept" if !call_id.is_empty() => Some(DesktopNotificationAction::AcceptCall {
            call_id: call_id.to_owned(),
            conv_id: conv_id.to_owned(),
        }),
        "reject" if !call_id.is_empty() => Some(DesktopNotificationAction::RejectCall {
            call_id: call_id.to_owned(),
            conv_id: conv_id.to_owned(),
        }),
        "open" if !conv_id.is_empty() => Some(DesktopNotificationAction::OpenConversation {
            conv_id: conv_id.to_owned(),
        }),
        _ => None,
    }
}

fn ensure_aumid_registered() {
    if AUMID_READY.swap(true, Ordering::SeqCst) {
        return;
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let wide_id = to_wide_null(ECHO_AUMID);
        let _ = SetCurrentProcessExplicitAppUserModelID(PCWSTR(wide_id.as_ptr()));

        // Create/refresh Start Menu shortcut with `System.AppUserModel.ID = Echo.Chat.Desktop`
        // (required by Windows 10/11 for unpackaged Win32 desktop apps to show WinRT toasts
        // with custom app name, profile avatars, and interactive buttons!).
        let Some(appdata) = std::env::var_os("APPDATA") else {
            return;
        };
        let Ok(exe_path) = std::env::current_exe() else {
            return;
        };
        let programs_dir = PathBuf::from(appdata)
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs");
        let _ = std::fs::create_dir_all(&programs_dir);
        let lnk_path = programs_dir.join("Echo.lnk");

        let Ok(shell_link): Result<IShellLinkW, _> =
            CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
        else {
            return;
        };
        let exe_wide = to_wide_null(&exe_path.to_string_lossy());
        let _ = shell_link.SetPath(PCWSTR(exe_wide.as_ptr()));
        if let Some(parent) = exe_path.parent() {
            let dir_wide = to_wide_null(&parent.to_string_lossy());
            let _ = shell_link.SetWorkingDirectory(PCWSTR(dir_wide.as_ptr()));
        }
        let desc_wide = to_wide_null("Echo Chat");
        let _ = shell_link.SetDescription(PCWSTR(desc_wide.as_ptr()));

        if let Ok(prop_store) = shell_link.cast::<IPropertyStore>() {
            let pv_str = PROPVARIANT::from(ECHO_AUMID);
            let _ = prop_store.SetValue(&PKEY_APP_USER_MODEL_ID, &pv_str);
            let _ = prop_store.Commit();
        }
        if let Ok(persist_file) = shell_link.cast::<IPersistFile>() {
            let lnk_wide = to_wide_null(&lnk_path.to_string_lossy());
            let _ = persist_file.Save(PCWSTR(lnk_wide.as_ptr()), true);
        }
    }
}

fn show_winrt_toast_xml(xml_str: &str, tag: Option<&str>, group: Option<&str>) -> Result<(), String> {
    ensure_aumid_registered();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }

    let doc = XmlDocument::new().map_err(|e| format!("XmlDocument::new failed: {e}"))?;
    doc.LoadXml(&HSTRING::from(xml_str))
        .map_err(|e| format!("XmlDocument::LoadXml failed: {e}"))?;

    let toast = ToastNotification::CreateToastNotification(&doc)
        .map_err(|e| format!("CreateToastNotification failed: {e}"))?;

    if let Some(t) = tag {
        let _ = toast.SetTag(&HSTRING::from(t));
    }
    if let Some(g) = group {
        let _ = toast.SetGroup(&HSTRING::from(g));
    }

    let handler = TypedEventHandler::<ToastNotification, IInspectable>::new(
        move |_sender, args_opt| {
            if let Some(insp) = args_opt {
                if let Ok(ev_args) = insp.cast::<ToastActivatedEventArgs>() {
                    if let Ok(arg_str) = ev_args.Arguments() {
                        if let Some(act) = parse_toast_args(&arg_str.to_string_lossy()) {
                            push_action(act);
                        }
                    }
                }
            }
            Ok(())
        },
    );
    let _ = toast.Activated(&handler);

    let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(ECHO_AUMID))
        .map_err(|e| format!("CreateToastNotifierWithId failed: {e}"))?;
    notifier
        .Show(&toast)
        .map_err(|e| format!("ToastNotifier::Show failed: {e}"))?;

    Ok(())
}

/// Shows a native Windows 10/11 toast notification with the sender/group's circular profile avatar.
pub fn show_desktop_notification_rich(
    title: &str,
    body: &str,
    avatar_path: Option<&Path>,
    conv_id: Option<&str>,
) {
    let title_owned = title.trim().to_owned();
    let body_owned = body.trim().to_owned();
    if title_owned.is_empty() && body_owned.is_empty() {
        return;
    }
    let avatar_owned = avatar_path.map(Path::to_path_buf);
    let conv_owned = conv_id.map(str::to_owned);

    let _ = std::thread::Builder::new()
        .name("echo-win-toast".to_owned())
        .spawn(move || {
            let launch_attr = conv_owned
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(|cid| format!(r#" launch="action=open&amp;conv_id={}""#, xml_escape(cid)))
                .unwrap_or_default();
            let image_xml = avatar_owned
                .as_deref()
                .filter(|p| p.exists())
                .map(|p| {
                    format!(
                        r#"<image placement="appLogoOverride" hint-crop="circle" src="{}"/>"#,
                        xml_escape(&path_to_file_uri(p))
                    )
                })
                .unwrap_or_default();

            let xml = format!(
                r#"<toast{launch_attr}>
  <visual>
    <binding template="ToastGeneric">
      {image_xml}
      <text>{}</text>
      <text>{}</text>
    </binding>
  </visual>
  <audio silent="true"/>
</toast>"#,
                xml_escape(&title_owned),
                xml_escape(&body_owned),
            );

            if show_winrt_toast_xml(&xml, None, None).is_err() {
                show_legacy_balloon_sync(&title_owned, &body_owned);
            }
        });
}

/// Shows a native Windows 10/11 incoming-call toast notification with circular caller/group avatar
/// and interactive **Aceptar** / **Rechazar** buttons.
pub fn show_incoming_call_notification(
    title: &str,
    body: &str,
    avatar_path: Option<&Path>,
    call_id: &str,
    conv_id: &str,
) {
    let title_owned = title.trim().to_owned();
    let body_owned = body.trim().to_owned();
    let avatar_owned = avatar_path.map(Path::to_path_buf);
    let call_owned = call_id.to_owned();
    let conv_owned = conv_id.to_owned();

    let _ = std::thread::Builder::new()
        .name("echo-win-call-toast".to_owned())
        .spawn(move || {
            let image_xml = avatar_owned
                .as_deref()
                .filter(|p| p.exists())
                .map(|p| {
                    format!(
                        r#"<image placement="appLogoOverride" hint-crop="circle" src="{}"/>"#,
                        xml_escape(&path_to_file_uri(p))
                    )
                })
                .unwrap_or_default();

            let esc_call = xml_escape(&call_owned);
            let esc_conv = xml_escape(&conv_owned);
            let xml = format!(
                r#"<toast scenario="incomingCall" launch="action=open&amp;conv_id={esc_conv}">
  <visual>
    <binding template="ToastGeneric">
      {image_xml}
      <text>{}</text>
      <text>{}</text>
    </binding>
  </visual>
  <actions>
    <action content="Aceptar" arguments="action=accept&amp;call_id={esc_call}&amp;conv_id={esc_conv}" activationType="foreground"/>
    <action content="Rechazar" arguments="action=reject&amp;call_id={esc_call}&amp;conv_id={esc_conv}" activationType="foreground"/>
  </actions>
  <audio silent="true"/>
</toast>"#,
                xml_escape(&title_owned),
                xml_escape(&body_owned),
            );

            if show_winrt_toast_xml(
                &xml,
                Some(INCOMING_CALL_TOAST_TAG),
                Some(INCOMING_CALL_TOAST_GROUP),
            )
            .is_err()
            {
                show_legacy_balloon_sync(&title_owned, &body_owned);
            }
        });
}

/// Dismisses any active Windows incoming-call toast from Action Center cleanly.
pub fn dismiss_incoming_call_notification() {
    let _ = std::thread::Builder::new()
        .name("echo-win-dismiss-toast".to_owned())
        .spawn(|| {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            if let Ok(history) = ToastNotificationManager::History() {
                let _ = history.RemoveGroupedTagWithId(
                    &HSTRING::from(INCOMING_CALL_TOAST_TAG),
                    &HSTRING::from(INCOMING_CALL_TOAST_GROUP),
                    &HSTRING::from(ECHO_AUMID),
                );
            }
        });
}

/// Shows a simple native Windows desktop notification (backward-compatible wrapper).
pub fn show_desktop_notification(title: &str, body: &str) {
    show_desktop_notification_rich(title, body, None, None);
}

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

fn show_legacy_balloon_sync(title: &str, body: &str) {
    let uid = NEXT_NOTIFY_ID.fetch_add(1, Ordering::Relaxed);
    let class_name = to_wide_null("STATIC");
    let win_name = to_wide_null("EchoNotify");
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
        szInfoTitle: encode_utf16_fixed::<64>(title),
        szInfo: encode_utf16_fixed::<256>(body),
        dwInfoFlags: NIIF_INFO | NIIF_NOSOUND,
        ..Default::default()
    };

    let added = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) }.as_bool();
    if added {
        std::thread::sleep(Duration::from_secs(6));
        nid.uFlags = NIF_ICON;
        let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &nid) };
    }
    let _ = unsafe { DestroyWindow(hwnd) };
}
