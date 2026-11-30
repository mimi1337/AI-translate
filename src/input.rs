use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, SetFocus, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, VK_A, VK_C, VK_CONTROL, VK_END,
    VK_HOME, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_RCONTROL, VK_RMENU, VK_RSHIFT,
    VK_RWIN, VK_SHIFT, VK_V,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClassNameW,
    GetForegroundWindow, GetWindowTextW, PeekMessageW, RegisterClassW, SendMessageW,
    SetForegroundWindow, ShowWindow, TranslateMessage, MSG, PM_REMOVE, SW_SHOW,
    WM_GETTEXT, WM_SETTEXT, WNDCLASSW, WS_BORDER, WS_CHILD, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};

#[link(name = "user32")]
extern "system" {
    fn MessageBeep(utype: u32) -> i32;
    fn MessageBoxW(hwnd: *mut std::ffi::c_void, text: *const u16, caption: *const u16, utype: u32) -> i32;
    fn keybd_event(b_vk: u8, b_scan: u8, dw_flags: u32, dw_extra_info: usize);
}

const MB_ICONHAND: u32 = 0x00000010;
const KBDEVENTF_KEYUP: u32 = 0x0002;
const KBDEVENTF_EXTENDEDKEY: u32 = 0x0001;

pub const SCANCODE_LCTRL: u16 = 0x1D;
pub const SCANCODE_A: u16 = 0x1E;
pub const SCANCODE_C: u16 = 0x2E;
pub const SCANCODE_V: u16 = 0x2F;
pub const SCANCODE_LALT: u16 = 0x38;
pub const SCANCODE_LSHIFT: u16 = 0x2A;
pub const SCANCODE_RSHIFT: u16 = 0x36;
pub const SCANCODE_LWIN: u16 = 0x5B;
pub const SCANCODE_RWIN: u16 = 0x5C;
pub const SCANCODE_HOME: u16 = 0x47;
pub const SCANCODE_END: u16 = 0x4F;

static IS_PROCESSING: AtomicBool = AtomicBool::new(false);
static SENT_EVENTS: AtomicU32 = AtomicU32::new(0);

/// Injection timing. 15/25 ms per chord was tuned for the worst-case UIPI
/// target, but every hotkey paid it even on a normal EDIT/browser field.
/// 6/12 ms still leaves the target time to process Ctrl down before C down,
/// and 8 ms polling catches the clipboard change just as reliably.
const KEY_DELAY: Duration = Duration::from_millis(6);
const CHORD_SETTLE: Duration = Duration::from_millis(12);
const COPY_POLL: Duration = Duration::from_millis(8);

pub fn play_error(message: &str) {
    unsafe {
        MessageBeep(MB_ICONHAND);
    }
    let short: String = message.chars().take(900).collect();
    let mut text: Vec<u16> = short.encode_utf16().collect();
    text.push(0);
    let caption: Vec<u16> = "AI Translate - Error\0".encode_utf16().collect();
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            caption.as_ptr(),
            MB_ICONHAND,
        );
    }
}

fn send_input(input: &INPUT) -> u32 {
    let inserted = unsafe { SendInput(1, input, std::mem::size_of::<INPUT>() as i32) };
    if inserted > 0 {
        SENT_EVENTS.fetch_add(inserted, Ordering::SeqCst);
    }
    inserted
}

pub fn send_scan_code(scan_code: u16, key_up: bool) -> u32 {
    send_scan_code_ext(scan_code, key_up, false)
}

pub fn send_scan_code_ext(scan_code: u16, key_up: bool, extended: bool) -> u32 {
    let mut flags = KEYEVENTF_SCANCODE;
    if key_up {
        flags |= KEYEVENTF_KEYUP;
    }
    if extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    let input = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: 0,
                wScan: scan_code,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    send_input(&input)
}

fn send_vk(vk: u16, key_up: bool) -> u32 {
    let mut flags = 0u32;
    if key_up {
        flags |= KEYEVENTF_KEYUP;
    }
    let input = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    send_input(&input)
}

fn key_down(vk: i32) -> bool {
    unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 }
}

fn modifiers_state() -> String {
    format!(
        "la={} ra={} lc={} rc={} ls={} rs={} lw={} rw={}",
        key_down(VK_LMENU as i32) as u8,
        key_down(VK_RMENU as i32) as u8,
        key_down(VK_LCONTROL as i32) as u8,
        key_down(VK_RCONTROL as i32) as u8,
        key_down(VK_LSHIFT as i32) as u8,
        key_down(VK_RSHIFT as i32) as u8,
        key_down(VK_LWIN as i32) as u8,
        key_down(VK_RWIN as i32) as u8,
    )
}

fn modifiers_clear() -> bool {
    !key_down(VK_LMENU as i32)
        && !key_down(VK_RMENU as i32)
        && !key_down(VK_LCONTROL as i32)
        && !key_down(VK_RCONTROL as i32)
}

/// Releases every modifier the user might still be physically holding.
/// Right Alt matters: AltGr on some layouts is Ctrl+Alt, and a held right
/// Alt turns our injected Ctrl+C into Ctrl+Alt+C, which copies nothing.
pub(crate) fn release_modifiers() {
    // Menu mask (the AutoHotkey MenuMaskKey trick): the physical Alt keydown
    // already reached the application, and the physical Alt keyup is swallowed
    // by the hook. Without this injected Ctrl-down pressed across the Alt-ups
    // below, the app sees a bare Alt tap (Alt down ... Alt up, nothing in
    // between) and Chromium highlights the browser menu button with a focus
    // ring. The existing Ctrl-up later in this function releases the mask.
    unsafe {
        keybd_event(VK_LCONTROL as u8, SCANCODE_LCTRL as u8, 0, 0);
    }
    send_scan_code(SCANCODE_LALT, true);
    unsafe {
        keybd_event(VK_LMENU as u8, SCANCODE_LALT as u8, KBDEVENTF_KEYUP, 0);
        keybd_event(
            VK_RMENU as u8,
            SCANCODE_LALT as u8,
            KBDEVENTF_KEYUP | KBDEVENTF_EXTENDEDKEY,
            0,
        );
        keybd_event(VK_MENU as u8, SCANCODE_LALT as u8, KBDEVENTF_KEYUP, 0);
        keybd_event(VK_LCONTROL as u8, SCANCODE_LCTRL as u8, KBDEVENTF_KEYUP, 0);
        keybd_event(
            VK_RCONTROL as u8,
            SCANCODE_LCTRL as u8,
            KBDEVENTF_KEYUP | KBDEVENTF_EXTENDEDKEY,
            0,
        );
        keybd_event(VK_LSHIFT as u8, SCANCODE_LSHIFT as u8, KBDEVENTF_KEYUP, 0);
        keybd_event(VK_RSHIFT as u8, SCANCODE_RSHIFT as u8, KBDEVENTF_KEYUP, 0);
        keybd_event(
            VK_LWIN as u8,
            SCANCODE_LWIN as u8,
            KBDEVENTF_KEYUP | KBDEVENTF_EXTENDEDKEY,
            0,
        );
        keybd_event(
            VK_RWIN as u8,
            SCANCODE_RWIN as u8,
            KBDEVENTF_KEYUP | KBDEVENTF_EXTENDEDKEY,
            0,
        );
    }
}

pub(crate) fn wait_modifiers_clear(timeout_ms: u64) -> bool {
    let mut waited = 0u64;
    loop {
        if modifiers_clear() {
            return true;
        }
        if waited >= timeout_ms {
            return false;
        }
        release_modifiers();
        thread::sleep(Duration::from_millis(60));
        waited += 60;
    }
}

/// Taps Alt (down then up) so the calling process is allowed to take the
/// foreground. Windows refuses SetForegroundWindow for a process without a
/// recent input event; the injected tap counts as one.
pub(crate) fn tap_alt() {
    unsafe {
        keybd_event(VK_MENU as u8, SCANCODE_LALT as u8, 0, 0);
        keybd_event(VK_MENU as u8, SCANCODE_LALT as u8, KBDEVENTF_KEYUP, 0);
    }
}

fn sent_events() -> u32 {
    SENT_EVENTS.load(Ordering::SeqCst)
}

fn debug_enabled() -> bool {
    std::env::var_os("AI_TRANSLATE_DEBUG").is_some()
}

pub(crate) fn debug_log(line: &str) {
    if !debug_enabled() {
        return;
    }
    use std::io::Write;
    let path = std::env::temp_dir().join("ai-translate-debug.log");
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{}", line);
    }
}

fn foreground_info() -> (String, String) {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() {
            return ("?".to_string(), "?".to_string());
        }
        let mut class_buf = [0u16; 256];
        let class_len = GetClassNameW(hwnd, class_buf.as_mut_ptr(), class_buf.len() as i32);
        let class_len = class_len.clamp(0, class_buf.len() as i32) as usize;
        let fg_class = String::from_utf16_lossy(&class_buf[..class_len]);

        let mut title_buf = [0u16; 256];
        let title_len = GetWindowTextW(hwnd, title_buf.as_mut_ptr(), title_buf.len() as i32);
        let title_len = title_len.clamp(0, title_buf.len() as i32) as usize;
        let fg_title = String::from_utf16_lossy(&title_buf[..title_len]);

        (fg_class, fg_title)
    }
}

/// Returns true when this call actually started a translation. The hook uses
/// that to decide whether the modifier keyups must be swallowed.
pub fn execute_translation(api_key: String, system_prompt: String) -> bool {
    if IS_PROCESSING.swap(true, Ordering::SeqCst) {
        return false;
    }

    thread::spawn(move || {
        let result = run_pipeline(&api_key, &system_prompt);
        IS_PROCESSING.store(false, Ordering::SeqCst);
        if let Err(err_msg) = result {
            play_error(&crate::api::friendly_error(&err_msg));
        }
    });
    true
}

fn chord_ctrl(key_scan: u16, key_vk: u16, use_vk: bool) {
    if use_vk {
        send_vk(VK_CONTROL, false);
        thread::sleep(KEY_DELAY);
        send_vk(key_vk, false);
        thread::sleep(KEY_DELAY);
        send_vk(key_vk, true);
        thread::sleep(KEY_DELAY);
        send_vk(VK_CONTROL, true);
    } else {
        send_scan_code(SCANCODE_LCTRL, false);
        thread::sleep(KEY_DELAY);
        send_scan_code(key_scan, false);
        thread::sleep(KEY_DELAY);
        send_scan_code(key_scan, true);
        thread::sleep(KEY_DELAY);
        send_scan_code(SCANCODE_LCTRL, true);
    }
    thread::sleep(CHORD_SETTLE);
}

fn chord_ctrl_home_select(use_vk: bool) {
    let pause = KEY_DELAY;
    // Ctrl+End, then Ctrl+Shift+Home: selects the whole content in controls
    // that do not implement Ctrl+A (for example the classic Win32 EDIT).
    if use_vk {
        send_vk(VK_CONTROL, false);
        thread::sleep(pause);
        send_vk(VK_END, false);
        thread::sleep(pause);
        send_vk(VK_END, true);
        thread::sleep(pause);
        send_vk(VK_CONTROL, true);
        thread::sleep(pause);
        send_vk(VK_CONTROL, false);
        thread::sleep(pause);
        send_vk(VK_SHIFT, false);
        thread::sleep(pause);
        send_vk(VK_HOME, false);
        thread::sleep(pause);
        send_vk(VK_HOME, true);
        thread::sleep(pause);
        send_vk(VK_SHIFT, true);
        thread::sleep(pause);
        send_vk(VK_CONTROL, true);
    } else {
        send_scan_code(SCANCODE_LCTRL, false);
        thread::sleep(pause);
        send_scan_code_ext(SCANCODE_END, false, true);
        thread::sleep(pause);
        send_scan_code_ext(SCANCODE_END, true, true);
        thread::sleep(pause);
        send_scan_code(SCANCODE_LCTRL, true);
        thread::sleep(pause);
        send_scan_code(SCANCODE_LCTRL, false);
        thread::sleep(pause);
        send_scan_code(SCANCODE_LSHIFT, false);
        thread::sleep(pause);
        send_scan_code_ext(SCANCODE_HOME, false, true);
        thread::sleep(pause);
        send_scan_code_ext(SCANCODE_HOME, true, true);
        thread::sleep(pause);
        send_scan_code(SCANCODE_LSHIFT, true);
        thread::sleep(pause);
        send_scan_code(SCANCODE_LCTRL, true);
    }
    thread::sleep(CHORD_SETTLE);
}

fn preview(text: &str) -> String {
    let cleaned: String = text
        .chars()
        .take(120)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    format!("len={} {:?}", text.len(), cleaned)
}

fn describe(copied: &Option<(String, bool)>) -> String {
    match copied {
        Some((text, used_vk)) => format!("ok vk={} {}", *used_vk as u8, preview(text)),
        None => "none".to_string(),
    }
}

/// Copies whatever is selected in the active field. Guesses nothing: first the
/// clipboard is stomped with a unique token, so a successful copy is detected
/// by the clipboard no longer containing the token. No reliance on
/// GetClipboardSequenceNumber, which some applications do not bump.
/// Returns the copied text and whether virtual-key injection was used.
fn copy_attempt(token: &str, use_vk: bool, max_polls: usize) -> Option<(String, bool)> {
    let token_ok = crate::clipboard::set_text(token).is_ok();
    thread::sleep(COPY_POLL);
    let seq_before = crate::clipboard::sequence_number();
    let sent_before = sent_events();
    chord_ctrl(SCANCODE_C, VK_C, use_vk);
    for _ in 0..max_polls {
        thread::sleep(COPY_POLL);
        if let Ok(text) = crate::clipboard::get_text() {
            let valid = if token_ok {
                text != token && !text.trim().is_empty()
            } else {
                crate::clipboard::sequence_number() != seq_before && !text.trim().is_empty()
            };
            if valid {
                debug_log(&format!(
                    "copy_attempt(vk={}) token_ok={} sent_delta={} -> {}",
                    use_vk as u8,
                    token_ok as u8,
                    sent_events().wrapping_sub(sent_before),
                    preview(&text)
                ));
                return Some((text, use_vk));
            }
        }
    }
    debug_log(&format!(
        "copy_attempt(vk={}) token_ok={} sent_delta={} fg={} -> none",
        use_vk as u8,
        token_ok as u8,
        sent_events().wrapping_sub(sent_before),
        foreground_info().0
    ));
    None
}

fn restore_backup(backup: &Option<String>) {
    if let Some(ref prev) = backup {
        let _ = crate::clipboard::set_text(prev);
    }
}

fn run_pipeline(api_key: &str, system_prompt: &str) -> Result<(), String> {
    let started = Instant::now();
    let start_ft = crate::history::filetime_now();
    let mut traces: Vec<String> = Vec::new();
    let result = run_pipeline_inner(api_key, system_prompt, started, &mut traces);
    // The target application's Ctrl+C is the only clipboard update this
    // process does not own; remove its Win+V entry after the pipeline.
    crate::history::cleanup_since(start_ft, &traces);
    result
}

fn run_pipeline_inner(
    api_key: &str,
    system_prompt: &str,
    started: Instant,
    traces: &mut Vec<String>,
) -> Result<(), String> {
    let backup_text = crate::clipboard::get_text().ok();
    if let Some(ref prev) = backup_text {
        traces.push(prev.clone());
    }
    let (fg_class, fg_title) = foreground_info();
    let seq_start = crate::clipboard::sequence_number();

    debug_log(&format!(
        "start fg_class={:?} fg_title={:?} seq={} backup_len={}",
        fg_class,
        fg_title,
        seq_start,
        backup_text.as_ref().map(|s| s.len()).unwrap_or(0)
    ));

    release_modifiers();
    let mods_ok = wait_modifiers_clear(1200);
    thread::sleep(CHORD_SETTLE);
    debug_log(&format!(
        "modifiers clear={} state={}",
        mods_ok,
        modifiers_state()
    ));

    let token = format!("\u{1}AITR-{}-{}\u{1}", std::process::id(), seq_start);
    traces.push(token.clone());

    // 1. Copy the current selection (scan-code injection).
    let mut copied = copy_attempt(&token, false, 30);
    debug_log(&format!("attempt1 selection+scan: {}", describe(&copied)));

    // 2. Nothing selected in controls that do not implement Ctrl+A (classic
    //    Win32 EDIT): Ctrl+End then Ctrl+Shift+Home selects the whole field.
    //    Tried before Ctrl+A because it works everywhere Ctrl+A does, and it
    //    is the fastest path out of the frequent "nothing selected in an
    //    EDIT-like field" case.
    if copied.is_none() {
        chord_ctrl_home_select(false);
        thread::sleep(CHORD_SETTLE);
        copied = copy_attempt(&token, false, 38);
        debug_log(&format!("attempt2 end/home+scan: {}", describe(&copied)));
    }

    // 3. Still nothing: select all with virtual keys, copy with virtual keys.
    if copied.is_none() {
        chord_ctrl(SCANCODE_A, VK_A, true);
        thread::sleep(CHORD_SETTLE);
        copied = copy_attempt(&token, true, 38);
        debug_log(&format!("attempt3 selectall+vk: {}", describe(&copied)));
    }

    // 4. Select all with scan codes, copy with scan codes.
    if copied.is_none() {
        chord_ctrl(SCANCODE_A, VK_A, false);
        thread::sleep(CHORD_SETTLE);
        copied = copy_attempt(&token, false, 38);
        debug_log(&format!("attempt4 selectall+scan: {}", describe(&copied)));
    }

    // 5. Same home-select cascade with virtual keys.
    if copied.is_none() {
        chord_ctrl_home_select(true);
        thread::sleep(CHORD_SETTLE);
        copied = copy_attempt(&token, true, 38);
        debug_log(&format!("attempt5 end/home+vk: {}", describe(&copied)));
    }

    let (selected_text, used_vk) = match copied {
        Some(pair) => pair,
        None => {
            restore_backup(&backup_text);
            let diag = format!(
                "[diag class={} seq={} sent={} mods_ok={} mods={}]",
                fg_class,
                seq_start,
                sent_events(),
                mods_ok as u8,
                modifiers_state()
            );
            debug_log(&format!("copy failed {}", diag));
            return Err(format!(
                "No text was copied from the active field.\n\n{}",
                diag
            ));
        }
    };

    traces.push(selected_text.clone());

    const MAX_SOURCE_CHARS: usize = 12000;
    if selected_text.chars().count() > MAX_SOURCE_CHARS {
        restore_backup(&backup_text);
        return Err(format!(
            "Too much text copied ({} characters). Select a smaller part and try again.",
            selected_text.chars().count()
        ));
    }

    debug_log(&format!("copied source vk={} {}", used_vk as u8, preview(&selected_text)));

    // 4. Translate via Gemini (a repeated message is served from cache).
    let api_t0 = Instant::now();
    let translated = match crate::api::call_gemini(api_key, system_prompt, &selected_text) {
        Ok(text) => text,
        Err(err) => {
            restore_backup(&backup_text);
            return Err(err);
        }
    };
    debug_log(&format!("api ms={}", api_t0.elapsed().as_millis()));
    traces.push(translated.clone());

    if translated.trim().is_empty() {
        restore_backup(&backup_text);
        return Err("Gemini returned an empty result".to_string());
    }

    debug_log(&format!("translated {}", preview(&translated)));

    // 5. Paste the translated text back over the selection with the same
    //    injection method that copied it.
    if crate::clipboard::set_text(&translated).is_err() {
        restore_backup(&backup_text);
        return Err("Failed to place translated text into clipboard".to_string());
    }

    thread::sleep(Duration::from_millis(15));
    chord_ctrl(SCANCODE_V, VK_V, used_vk);

    // 6. Restore original clipboard contents.
    thread::sleep(Duration::from_millis(80));
    restore_backup(&backup_text);
    debug_log(&format!("done total_ms={}", started.elapsed().as_millis()));

    Ok(())
}

// ---------------------------------------------------------------------------
// Self-test (env: AI_TRANSLATE_SELFTEST=1)
// Creates a real EDIT control, loads source text, runs the real pipeline
// against it while pumping messages, and writes a report to %TEMP%.
// ---------------------------------------------------------------------------

const ES_MULTILINE: u32 = 0x0004;
const ES_AUTOVSCROLL: u32 = 0x0040;
const EM_SETSEL: u32 = 0x00B1;
const WM_GETTEXTLENGTH: u32 = 0x000E;

unsafe extern "system" fn selftest_wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    DefWindowProcW(hwnd, msg, w, l)
}

fn pump_messages(ms: u64) {
    unsafe {
        let end = std::time::Instant::now() + Duration::from_millis(ms);
        let mut msg: MSG = std::mem::zeroed();
        while std::time::Instant::now() < end {
            while PeekMessageW(&mut msg, std::ptr::null_mut() as HWND, 0, 0, PM_REMOVE) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}

pub fn run_selftest(api_key: String, system_prompt: String) {
    let out_path = std::env::temp_dir().join("ai-translate-selftest.txt");
    let mut report = String::new();

    unsafe {
        let h_instance = GetModuleHandleW(std::ptr::null());
        let class_name: Vec<u16> = "AITR_SELFTEST_WND\0".encode_utf16().collect();
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(selftest_wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: h_instance,
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class_name.as_ptr(),
        };
        RegisterClassW(&wc);

        let title: Vec<u16> = "AITR_SELFTEST\0".encode_utf16().collect();
        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            80,
            80,
            700,
            340,
            std::ptr::null_mut() as HWND,
            std::ptr::null_mut(),
            h_instance,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            let _ = std::fs::write(&out_path, "FAIL: could not create window");
            return;
        }

        let edit_class: Vec<u16> = "EDIT\0".encode_utf16().collect();
        let edit = CreateWindowExW(
            0,
            edit_class.as_ptr(),
            std::ptr::null(),
            WS_CHILD | WS_VISIBLE | WS_BORDER | ES_MULTILINE | ES_AUTOVSCROLL,
            10,
            10,
            660,
            250,
            hwnd,
            std::ptr::null_mut(),
            h_instance,
            std::ptr::null(),
        );

        let source = "привет как дела мой друг";
        let src_wide: Vec<u16> = source.encode_utf16().chain(std::iter::once(0)).collect();

        // Tap Alt so this process is allowed to take the foreground.
        keybd_event(VK_MENU as u8, SCANCODE_LALT as u8, 0, 0);
        keybd_event(VK_MENU as u8, SCANCODE_LALT as u8, KBDEVENTF_KEYUP, 0);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        SetFocus(edit);
        pump_messages(400);

        let (fg_class, fg_title) = foreground_info();
        report.push_str(&format!("fg_class={}\nfg_title={}\n", fg_class, fg_title));

        for (label, select_all) in [("pass1-selection", true), ("pass2-no-selection", false)] {
            SendMessageW(edit, WM_SETTEXT, 0, src_wide.as_ptr() as isize);
            if select_all {
                SendMessageW(edit, EM_SETSEL, 0, -1);
            } else {
                let len = SendMessageW(edit, WM_GETTEXTLENGTH, 0, 0);
                SendMessageW(edit, EM_SETSEL, len as WPARAM, len as isize);
            }
            SetForegroundWindow(hwnd);
            SetFocus(edit);
            pump_messages(250);

            let started = std::time::Instant::now();
            let worker_key = api_key.clone();
            let worker_prompt = system_prompt.clone();
            let handle = thread::spawn(move || run_pipeline(&worker_key, &worker_prompt));

            let deadline = std::time::Instant::now() + Duration::from_secs(60);
            while !handle.is_finished() && std::time::Instant::now() < deadline {
                pump_messages(100);
            }
            let result = match handle.join() {
                Ok(r) => r,
                Err(_) => Err("pipeline thread panicked".to_string()),
            };
            let pipeline_ms = started.elapsed().as_millis();
            pump_messages(1000);

            let mut buf = [0u16; 8192];
            let n = SendMessageW(
                edit,
                WM_GETTEXT,
                buf.len() as WPARAM,
                buf.as_mut_ptr() as isize,
            );
            let after = String::from_utf16_lossy(&buf[..(n as usize).min(buf.len())]);
            match &result {
                Ok(()) => report.push_str(&format!(
                    "{}: pipeline=ok elapsed_ms={} after={}\n",
                    label, pipeline_ms, after
                )),
                Err(e) => report.push_str(&format!(
                    "{}: pipeline=err elapsed_ms={} {} after={}\n",
                    label, pipeline_ms, e, after
                )),
            }
        }

        report.push_str(&format!("source={}\n", source));

        let _ = std::fs::write(&out_path, &report);
        debug_log(&format!("selftest report: {}", report.replace('\n', " | ")));
        DestroyWindow(hwnd);
    }
}
