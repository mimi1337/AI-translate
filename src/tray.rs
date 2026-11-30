use crate::config;
use windows_sys::Win32::Foundation::{HINSTANCE, HWND, POINT};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, LoadIconW,
    SetForegroundWindow, TrackPopupMenuEx, IDI_APPLICATION,
    MF_CHECKED, MF_DISABLED, MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING,
    TPM_BOTTOMALIGN, TPM_RIGHTBUTTON, WM_USER,
};

pub const WM_TRAYICON: u32 = WM_USER + 100;
/// Timer id used to re-add the icon when Explorer's taskbar was not ready yet.
pub const TRAY_RETRY_TIMER: usize = 7;
pub const TOOLTIP: &str = "AI Translate (Active)";

pub const ID_TRAY_TITLE: usize = 1001;
pub const ID_TRAY_TITLE_2: usize = 1002;
pub const ID_TRAY_EXIT: usize = 1004;
pub const ID_TRAY_AUTOSTART: usize = 1005;
pub const ID_TRAY_STYLE_BASE: usize = 2000;
pub const ID_TRAY_LANG_BASE: usize = 3000;

pub struct TrayIcon {
    nid: NOTIFYICONDATAW,
    present: bool,
}

fn notify_data(hwnd: HWND, tooltip: &str) -> NOTIFYICONDATAW {
    unsafe {
        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_TRAYICON;
        nid.hIcon = LoadIconW(std::ptr::null_mut() as HINSTANCE, IDI_APPLICATION);

        let tip_wide: Vec<u16> = tooltip.encode_utf16().collect();
        let max_len = nid.szTip.len() - 1;
        for (i, &c) in tip_wide.iter().take(max_len).enumerate() {
            nid.szTip[i] = c;
        }
        nid
    }
}

/// Registers the tray icon. Returns false when the shell is not ready — the
/// logon case: Explorer starts Run entries before its notification area
/// exists, so the first NIM_ADD fails silently and the user sees a process
/// with no icon. The caller retries on TaskbarCreated and on a timer.
pub fn add_icon(hwnd: HWND, tooltip: &str) -> bool {
    let nid = notify_data(hwnd, tooltip);
    unsafe { Shell_NotifyIconW(NIM_ADD, &nid) != 0 }
}

pub fn restore(hwnd: HWND) -> bool {
    add_icon(hwnd, TOOLTIP)
}

impl TrayIcon {
    pub fn new(hwnd: HWND, tooltip: &str) -> Self {
        let present = add_icon(hwnd, tooltip);
        TrayIcon {
            nid: notify_data(hwnd, tooltip),
            present,
        }
    }

    /// False when the first NIM_ADD was rejected because the shell was still
    /// starting; the owner then schedules a retry.
    pub fn is_present(&self) -> bool {
        self.present
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, &self.nid);
        }
    }
}

fn append_submenu(
    parent: *mut core::ffi::c_void,
    label: &str,
    entries: &[&str],
    base_id: usize,
    selected: usize,
) {
    unsafe {
        let submenu = CreatePopupMenu();
        if submenu.is_null() {
            return;
        }
        for (i, entry) in entries.iter().enumerate() {
            let flags = MF_STRING | if i == selected { MF_CHECKED } else { 0 };
            let text: Vec<u16> = format!("{}\0", entry).encode_utf16().collect();
            AppendMenuW(submenu, flags, base_id + i, text.as_ptr());
        }
        let label_wide: Vec<u16> = format!("{}\0", label).encode_utf16().collect();
        AppendMenuW(
            parent,
            MF_POPUP,
            submenu as usize,
            label_wide.as_ptr(),
        );
    }
}

pub fn show_tray_menu(hwnd: HWND) {
    unsafe {
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);

        // Required by Windows before TrackPopupMenu
        SetForegroundWindow(hwnd);

        let hmenu = CreatePopupMenu();
        if hmenu.is_null() {
            return;
        }

        let lang_index = config::selected_lang_index();
        let style_index = config::selected_style_index();

        // Title item shows the current selection at a glance.
        let title: Vec<u16> = format!(
            "Alt+E: перевод на {} ({})\0",
            config::LANGUAGES[lang_index].label_ui,
            config::STYLES[style_index].label_ui
        )
        .encode_utf16()
        .collect();
        AppendMenuW(hmenu, MF_STRING | MF_GRAYED | MF_DISABLED, ID_TRAY_TITLE, title.as_ptr());

        let shot_title: Vec<u16> = "Alt+S: скриншот → карточка (в русский)\0".encode_utf16().collect();
        AppendMenuW(
            hmenu,
            MF_STRING | MF_GRAYED | MF_DISABLED,
            ID_TRAY_TITLE_2,
            shot_title.as_ptr(),
        );

        // Separator
        AppendMenuW(hmenu, MF_SEPARATOR, 0, std::ptr::null());

        let lang_labels: Vec<&str> = config::LANGUAGES.iter().map(|l| l.label_ui).collect();
        append_submenu(hmenu, "Язык перевода", &lang_labels, ID_TRAY_LANG_BASE, lang_index);

        let style_labels: Vec<&str> = config::STYLES.iter().map(|s| s.label_ui).collect();
        append_submenu(hmenu, "Стиль перевода", &style_labels, ID_TRAY_STYLE_BASE, style_index);

        // Separator
        AppendMenuW(hmenu, MF_SEPARATOR, 0, std::ptr::null());

        // Autostart toggle; the checkbox mirrors the real Run-key state.
        let autostart_flags = MF_STRING
            | if crate::autostart::is_enabled() {
                MF_CHECKED
            } else {
                0
            };
        let autostart_label: Vec<u16> = "Автозапуск с Windows\0".encode_utf16().collect();
        AppendMenuW(hmenu, autostart_flags, ID_TRAY_AUTOSTART, autostart_label.as_ptr());

        // Separator
        AppendMenuW(hmenu, MF_SEPARATOR, 0, std::ptr::null());

        // Exit
        let exit_app: Vec<u16> = "Выход\0".encode_utf16().collect();
        AppendMenuW(hmenu, MF_STRING, ID_TRAY_EXIT, exit_app.as_ptr());

        TrackPopupMenuEx(
            hmenu,
            TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
            pt.x,
            pt.y,
            hwnd,
            std::ptr::null(),
        );

        DestroyMenu(hmenu);
    }
}
