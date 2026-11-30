#![windows_subsystem = "windows"]

mod api;
mod autostart;
mod clipboard;
mod config;
mod history;
mod input;
mod screenshot;
mod tray;

use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering};
use std::sync::RwLock;
use windows_sys::Win32::Foundation::{GetLastError, SetLastError, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_CONTROL, VK_ESCAPE, VK_LCONTROL, VK_LMENU, VK_LWIN, VK_MENU, VK_RCONTROL,
    VK_RMENU, VK_RWIN, VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    KillTimer, PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SetProcessDPIAware,
    SetTimer, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, KBDLLHOOKSTRUCT,
    WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER,
};

static GLOBAL_HOOK: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());
static INSTANCE_MUTEX: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());

static CONSUME_ALT_KEYUP: AtomicBool = AtomicBool::new(false);
static CONSUME_CTRL_KEYUP: AtomicBool = AtomicBool::new(false);
static CONSUME_SHIFT_KEYUP: AtomicBool = AtomicBool::new(false);
static CONSUME_WIN_KEYUP: AtomicBool = AtomicBool::new(false);
static ALLOW_INJECTED_HOTKEY: AtomicBool = AtomicBool::new(false);
/// Physical Alt state, tracked from the hook's own event stream (injected
/// events only count in test mode). GetAsyncKeyState alone lies: it stays
/// "down" while a swallowed keyup never cleared the OS state, and our own
/// injected Alt taps from `tap_alt()` briefly flip it. Either case used to
/// turn any typed "s" into a phantom Alt+S. The trigger needs BOTH this
/// tracked state and the OS state to agree on Alt.
static ALT_PHYSICAL: AtomicBool = AtomicBool::new(false);

struct AppState {
    api_key: String,
    trigger: config::ParsedHotkey,
    shot_trigger: config::ParsedHotkey,
}

static APP_STATE: RwLock<Option<AppState>> = RwLock::new(None);

unsafe extern "system" fn low_level_keyboard_proc(
    n_code: i32,
    w_param: WPARAM,
    l_param: LPARAM,
) -> LRESULT {
    if n_code >= 0 {
        let kbd = *(l_param as *const KBDLLHOOKSTRUCT);
        let vk_code = kbd.vkCode as u16;
        let injected = (kbd.flags & 0x10) != 0; // LLKHF_INJECTED
        let is_keydown = w_param == WM_KEYDOWN as WPARAM || w_param == WM_SYSKEYDOWN as WPARAM;
        let is_keyup = w_param == WM_KEYUP as WPARAM || w_param == WM_SYSKEYUP as WPARAM;

        // Track the physical Alt state before anything can swallow the event:
        // a swallowed physical Alt keyup must still clear this flag, or every
        // later plain "s" would look like Alt+S.
        let is_alt = vk_code == VK_MENU || vk_code == VK_LMENU || vk_code == VK_RMENU;
        if is_alt
            && (is_keydown || is_keyup)
            && (!injected || ALLOW_INJECTED_HOTKEY.load(Ordering::SeqCst))
        {
            ALT_PHYSICAL.store(is_keydown, Ordering::SeqCst);
        }

        if is_keyup && !injected {
            // Swallow the physical modifier keyups so Alt-up never reaches the
            // application. Injected keyups (ours) must pass through: they are
            // what actually clears the OS modifier state before Ctrl+C.
            if CONSUME_ALT_KEYUP.load(Ordering::SeqCst)
                && (vk_code == VK_MENU || vk_code == VK_LMENU || vk_code == VK_RMENU)
            {
                CONSUME_ALT_KEYUP.store(false, Ordering::SeqCst);
                return 1;
            }
            if CONSUME_CTRL_KEYUP.load(Ordering::SeqCst)
                && (vk_code == VK_CONTROL || vk_code == VK_LCONTROL || vk_code == VK_RCONTROL)
            {
                CONSUME_CTRL_KEYUP.store(false, Ordering::SeqCst);
                return 1;
            }
            if CONSUME_SHIFT_KEYUP.load(Ordering::SeqCst) && vk_code == VK_SHIFT {
                CONSUME_SHIFT_KEYUP.store(false, Ordering::SeqCst);
                return 1;
            }
            if CONSUME_WIN_KEYUP.load(Ordering::SeqCst)
                && (vk_code == VK_LWIN || vk_code == VK_RWIN)
            {
                CONSUME_WIN_KEYUP.store(false, Ordering::SeqCst);
                return 1;
            }
        }

        let os_alt_down = (GetAsyncKeyState(VK_MENU as i32) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(VK_LMENU as i32) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(VK_RMENU as i32) as u16 & 0x8000) != 0
            || (kbd.flags & 0x20) != 0; // LLKHF_ALTDOWN
        // Alt counts only when the tracked physical state AND the OS agree;
        // a disagreement means one of them is stuck, and a stuck reader is
        // exactly how a bare "s" used to fire the screenshot hotkey.
        let alt_down = ALT_PHYSICAL.load(Ordering::SeqCst) && os_alt_down;
        let ctrl_down = (GetAsyncKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(VK_LCONTROL as i32) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(VK_RCONTROL as i32) as u16 & 0x8000) != 0;
        let shift_down = (GetAsyncKeyState(VK_SHIFT as i32) as u16 & 0x8000) != 0;
        let win_down = (GetAsyncKeyState(VK_LWIN as i32) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(VK_RWIN as i32) as u16 & 0x8000) != 0;

        // Esc dismisses a translation card that is on screen. Injected keys
        // count only when the test valve is open, same as the hotkeys.
        if is_keydown
            && vk_code == VK_ESCAPE
            && (!injected || ALLOW_INJECTED_HOTKEY.load(Ordering::SeqCst))
            && screenshot::popup_visible()
        {
            screenshot::close_popup();
            return 1;
        }

        if let Ok(guard) = APP_STATE.read() {
            if let Some(ref state) = *guard {
                let shot_hit =
                    state.shot_trigger.matches(alt_down, ctrl_down, shift_down, win_down, vk_code);
                let trans_hit =
                    state.trigger.matches(alt_down, ctrl_down, shift_down, win_down, vk_code);
                if shot_hit || trans_hit {
                    if is_keydown && (!injected || ALLOW_INJECTED_HOTKEY.load(Ordering::SeqCst)) {
                        let api_key = state.api_key.clone();
                        let started = if shot_hit {
                            screenshot::start(api_key, config::current_screenshot_prompt())
                        } else {
                            input::execute_translation(api_key, config::current_prompt())
                        };

                        // Steal the modifier keyups only when a flow actually
                        // started: otherwise Alt-up can activate the browser
                        // menu and steal focus. When nothing started (the key
                        // repeat of an Alt+S whose flow is still running), the
                        // physical Alt keyup must pass through, or the OS
                        // keeps Alt logically down and the next plain "s"
                        // typed anywhere re-fires the hotkey.
                        if started {
                            CONSUME_ALT_KEYUP
                                .store(state.trigger.alt || state.shot_trigger.alt, Ordering::SeqCst);
                            CONSUME_CTRL_KEYUP.store(
                                state.trigger.ctrl || state.shot_trigger.ctrl,
                                Ordering::SeqCst,
                            );
                            CONSUME_SHIFT_KEYUP.store(
                                state.trigger.shift || state.shot_trigger.shift,
                                Ordering::SeqCst,
                            );
                            CONSUME_WIN_KEYUP.store(
                                state.trigger.win || state.shot_trigger.win,
                                Ordering::SeqCst,
                            );
                        }
                    }
                    if is_keydown || is_keyup {
                        return 1;
                    }
                }
            }
        }
    }

    let hook = GLOBAL_HOOK.load(Ordering::SeqCst);
    CallNextHookEx(hook as windows_sys::Win32::UI::WindowsAndMessaging::HHOOK, n_code, w_param, l_param)
}

// ---------------------------------------------------------------------------
// Tray icon recovery.
//
// Explorer broadcasts "TaskbarCreated" when the notification area (re)starts.
// A Run-key process is launched before that area exists, so its first
// Shell_NotifyIconW can be swallowed: the app runs, the user sees no icon and
// calls it "autostart is broken". The app now re-adds the icon on that
// broadcast and on a bounded 2 s timer.
// ---------------------------------------------------------------------------

static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
static TRAY_RETRIES: AtomicU32 = AtomicU32::new(0);
const TRAY_RETRY_LIMIT: u32 = 30;
const TRAY_RETRY_INTERVAL_MS: u32 = 2_000;

fn taskbar_created_message() -> u32 {
    let cached = TASKBAR_CREATED.load(Ordering::Relaxed);
    if cached != 0 {
        return cached;
    }
    let name: Vec<u16> = "TaskbarCreated\0".encode_utf16().collect();
    let id = unsafe { RegisterWindowMessageW(name.as_ptr()) };
    TASKBAR_CREATED.store(id, Ordering::Relaxed);
    id
}

fn schedule_tray_retry(hwnd: HWND) {
    TRAY_RETRIES.store(0, Ordering::SeqCst);
    unsafe {
        SetTimer(hwnd, tray::TRAY_RETRY_TIMER, TRAY_RETRY_INTERVAL_MS, None);
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    w_param: WPARAM,
    l_param: LPARAM,
) -> LRESULT {
    if msg != 0 && msg == taskbar_created_message() {
        if tray::restore(hwnd) {
            boot_log("tray: icon restored after TaskbarCreated");
            unsafe { KillTimer(hwnd, tray::TRAY_RETRY_TIMER) };
        } else {
            boot_log("tray: shell still not ready, retry timer armed");
            schedule_tray_retry(hwnd);
        }
        return 0;
    }

    match msg {
        tray::WM_TRAYICON => {
            let event = l_param as u32;
            if event == windows_sys::Win32::UI::WindowsAndMessaging::WM_RBUTTONUP
                || event == windows_sys::Win32::UI::WindowsAndMessaging::WM_CONTEXTMENU
            {
                tray::show_tray_menu(hwnd);
            }
            0
        }
        WM_TIMER => {
            if w_param == tray::TRAY_RETRY_TIMER {
                let attempt = TRAY_RETRIES.fetch_add(1, Ordering::SeqCst) + 1;
                if tray::restore(hwnd) {
                    unsafe { KillTimer(hwnd, tray::TRAY_RETRY_TIMER) };
                    boot_log("tray: icon added by retry timer");
                } else if attempt >= TRAY_RETRY_LIMIT {
                    unsafe { KillTimer(hwnd, tray::TRAY_RETRY_TIMER) };
                    boot_log("tray: retry limit reached, giving up");
                }
            }
            0
        }
        windows_sys::Win32::UI::WindowsAndMessaging::WM_COMMAND => {
            let cmd_id = (w_param & 0xFFFF) as usize;
            if cmd_id == tray::ID_TRAY_EXIT {
                DestroyWindow(hwnd);
            } else if (tray::ID_TRAY_LANG_BASE..tray::ID_TRAY_LANG_BASE + config::LANGUAGES.len())
                .contains(&cmd_id)
            {
                config::set_selected_lang(cmd_id - tray::ID_TRAY_LANG_BASE);
            } else if (tray::ID_TRAY_STYLE_BASE..tray::ID_TRAY_STYLE_BASE + config::STYLES.len())
                .contains(&cmd_id)
            {
                config::set_selected_style(cmd_id - tray::ID_TRAY_STYLE_BASE);
            } else if cmd_id == tray::ID_TRAY_AUTOSTART {
                let enable = !autostart::is_enabled();
                if let Err(e) = autostart::set_enabled(enable) {
                    input::debug_log(&format!("autostart toggle failed: {}", e));
                }
            }
            0
        }
        windows_sys::Win32::UI::WindowsAndMessaging::WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, w_param, l_param),
    }
}

// ---------------------------------------------------------------------------
// Boot log.
//
// The app has no console (`windows_subsystem = "windows"`) and ships with
// `panic = "abort"`, so anything that goes wrong before the tray appears used
// to vanish without a trace: Explorer logged "launched", no process existed,
// no window, no error. Every startup stage and every panic now lands in
// %TEMP%\ai-translate-boot.log, and `--autostart-repair` copies the tail into
// its status file. The file is capped at 128 KB: one boot writes ~10 lines.
// ---------------------------------------------------------------------------

const BOOT_LOG_LIMIT: u64 = 128 * 1024;
const ERROR_ALREADY_EXISTS: u32 = 183;

#[repr(C)]
struct SystemTime {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    milliseconds: u16,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetLocalTime(out: *mut SystemTime);
}

fn timestamp() -> String {
    let mut st = SystemTime {
        year: 0,
        month: 0,
        day_of_week: 0,
        day: 0,
        hour: 0,
        minute: 0,
        second: 0,
        milliseconds: 0,
    };
    unsafe { GetLocalTime(&mut st) };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
        st.year, st.month, st.day, st.hour, st.minute, st.second, st.milliseconds
    )
}

pub(crate) fn boot_log_path() -> std::path::PathBuf {
    std::env::temp_dir().join("ai-translate-boot.log")
}

pub(crate) fn boot_log(line: &str) {
    use std::io::Write;

    let path = boot_log_path();
    if let Ok(meta) = std::fs::metadata(&path) {
        if meta.len() > BOOT_LOG_LIMIT {
            let _ = std::fs::remove_file(&path);
        }
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        // One write per line: the supervisor and the app log concurrently and
        // interleaved lines make the log unreadable.
        let line = format!(
            "{} [{}] {}\n",
            timestamp(),
            std::process::id(),
            line
        );
        let _ = file.write_all(line.as_bytes());
    }
}

fn install_panic_hook() {
    // A panic under `panic = "abort"` kills the process instantly. The hook
    // still runs first, so the message and the source location survive.
    std::panic::set_hook(Box::new(|info| {
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "<unknown>".to_string());
        boot_log(&format!("PANIC at {}: {}", location, info));
    }));
}

fn boot_log_context() {
    let exe = autostart::exe_path()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "?".to_string());
    let cwd = std::env::current_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "?".to_string());
    let args: Vec<String> = std::env::args().skip(1).collect();
    boot_log(&format!(
        "start v{} exe={} cwd={} args=[{}]",
        env!("CARGO_PKG_VERSION"),
        exe,
        cwd,
        args.join(" ")
    ));
}

fn main() {
    install_panic_hook();
    boot_log_context();

    // Autostart supervisor. Explorer launches this from the Run key instead of
    // the app itself: if the app dies during startup the supervisor retries,
    // so one bad logon does not leave the user without a tray icon.
    if std::env::args().any(|a| a == "--autostart-guard") {
        autostart::run_guard();
        return;
    }

    // Command-line autostart switches must run before the single-instance
    // guard: they only touch the registry and exit.
    if autostart::handle_cli() {
        boot_log("exit: cli switch handled");
        return;
    }

    // Physical pixels everywhere: screen capture, overlays and window
    // placement all assume per-monitor DPI awareness. Without this, a display
    // scaled to 125%/150% makes every captured region land off by the factor.
    unsafe {
        if SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) == 0 {
            SetProcessDPIAware();
        }
    }
    boot_log("dpi: ok");

    // Single-instance guard: autostart plus a manual launch must never stack
    // two keyboard hooks. The handle is held for the process lifetime.
    //
    // ERROR_ALREADY_EXISTS is only meaningful when the previous call's last
    // error is cleared first. Reading it without SetLastError(0) compares
    // against whatever some earlier Win32 call left behind — at logon that is
    // enough to make a fresh copy exit instantly, which is exactly the
    // reported "autostart does not work".
    unsafe {
        SetLastError(0);
        let name: Vec<u16> = "Local\\ai-translate-singleton\0".encode_utf16().collect();
        let handle =
            windows_sys::Win32::System::Threading::CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        let err = GetLastError();
        INSTANCE_MUTEX.store(handle, Ordering::SeqCst);

        if handle.is_null() {
            boot_log(&format!("mutex: create failed err={}, continuing", err));
        } else if err == ERROR_ALREADY_EXISTS {
            boot_log("exit: another instance holds the singleton");
            return;
        } else {
            boot_log("mutex: acquired");
        }
    }

    let cfg = config::load_embedded();
    let trigger = config::ParsedHotkey::parse(config::HOTKEY).expect("default hotkey must parse");
    let shot_trigger = config::ParsedHotkey::parse(config::SCREENSHOT_HOTKEY)
        .expect("screenshot hotkey must parse");
    boot_log("config: loaded");

    // Autostart: self-register in the Run key, but respect an explicit tray
    // "off" that is persisted under HKCU\Software\AI-Translate\Settings.
    // Dev runs can opt out with AI_TRANSLATE_NO_AUTOSTART=1.
    if std::env::var_os("AI_TRANSLATE_NO_AUTOSTART").is_none() {
        autostart::ensure_enabled();
    }

    if std::env::var_os("AI_TRANSLATE_TEST_INJECTED").is_some() {
        ALLOW_INJECTED_HOTKEY.store(true, Ordering::SeqCst);
    }

    // Optional starting target language: AI_TRANSLATE_LANG=ja or =21 (index).
    if let Some(lang) = std::env::var_os("AI_TRANSLATE_LANG") {
        let lang = lang.to_string_lossy().to_lowercase();
        let idx = config::LANGUAGES
            .iter()
            .position(|l| l.id == lang)
            .or_else(|| {
                lang.parse::<usize>()
                    .ok()
                    .filter(|i| *i < config::LANGUAGES.len())
            });
        if let Some(idx) = idx {
            config::set_selected_lang(idx);
        }
    }

    if std::env::var_os("AI_TRANSLATE_SELFTEST").is_some() {
        input::run_selftest(cfg.api_key.clone(), config::current_prompt());
    }

    let keepalive_key = cfg.api_key.clone();
    {
        let mut guard = APP_STATE.write().unwrap();
        *guard = Some(AppState {
            api_key: cfg.api_key,
            trigger,
            shot_trigger,
        });
    }

    let selftest_key = keepalive_key.clone();
    api::spawn_keepalive(keepalive_key);

    // Headless end-to-end check of the screenshot pipeline: grabs the middle
    // of the screen, saves the PNG, calls the vision API and writes a report.
    if std::env::var_os("AI_TRANSLATE_SHOT_TEST").is_some() {
        screenshot::run_shot_selftest(selftest_key, config::current_screenshot_prompt());
    }

    if std::env::var_os("AI_TRANSLATE_POPUP_TEST").is_some() {
        screenshot::run_popup_selftest();
    }

    // Font/layout check for the Alt+E card without touching a text field:
    // AI_TRANSLATE_CARD_TEST=ja|zh|ko|ar|hi|th|en shows a canned card.
    if let Some(id) = std::env::var_os("AI_TRANSLATE_CARD_TEST") {
        let sample = match id.to_string_lossy().as_ref() {
            "ja" => "こんにちは、調子はどう？元気にしてた？また会おうね。",
            "zh" => "你好，最近怎么样？一切都还好吗？",
            "ko" => "안녕, 잘 지냈어? 요즘 어떻게 지내?",
            "ar" => "مرحبا، كيف حالك؟ إن شاء الله بخير.",
            "hi" => "नमस्ते, कैसे हो? सब ठीक है?",
            "th" => "สวัสดี เป็นไงบ้าง สบายดีไหม",
            _ => "Hello, how are you? Long time no see.",
        };
        let text = sample.to_string();
        screenshot::STICKY_CARD.store(true, Ordering::SeqCst);
        std::thread::spawn(move || screenshot::show_translation_card(text));
    }

    unsafe {
        let h_instance = GetModuleHandleW(std::ptr::null());

        let class_name: Vec<u16> = "AI_TRANSLATE_WND_CLASS\0".encode_utf16().collect();
        let wnd_class = windows_sys::Win32::UI::WindowsAndMessaging::WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: h_instance as windows_sys::Win32::Foundation::HINSTANCE,
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class_name.as_ptr(),
        };

        RegisterClassW(&wnd_class);

        let window_title: Vec<u16> = "AI Translate\0".encode_utf16().collect();
        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            window_title.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            std::ptr::null_mut() as HWND,
            std::ptr::null_mut(),
            h_instance as windows_sys::Win32::Foundation::HINSTANCE,
            std::ptr::null(),
        );

        if hwnd.is_null() {
            boot_log("window: CreateWindowExW returned null");
        } else {
            boot_log("window: created");
        }

        let _tray = tray::TrayIcon::new(hwnd, tray::TOOLTIP);
        if _tray.is_present() {
            boot_log("tray: icon added");
        } else {
            boot_log("tray: NIM_ADD failed, retry timer armed");
            schedule_tray_retry(hwnd);
        }

        let hook = SetWindowsHookExW(
            WH_KEYBOARD_LL,
            Some(low_level_keyboard_proc),
            h_instance as windows_sys::Win32::Foundation::HINSTANCE,
            0,
        );

        if !hook.is_null() {
            GLOBAL_HOOK.store(hook as *mut core::ffi::c_void, Ordering::SeqCst);
            boot_log("hook: installed");
        } else {
            let err = GetLastError();
            boot_log(&format!("hook: SetWindowsHookExW failed err={}", err));
            eprintln!("[Error] Failed to install low-level keyboard hook");
        }

        // Tell the supervisor this instance is alive and handling hotkeys.
        autostart::signal_ready();
        boot_log("ready: message loop");

        let mut msg: windows_sys::Win32::UI::WindowsAndMessaging::MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut() as HWND, 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        boot_log("exit: message loop ended");

        let current_hook = GLOBAL_HOOK.swap(std::ptr::null_mut(), Ordering::SeqCst);
        if !current_hook.is_null() {
            UnhookWindowsHookEx(current_hook as windows_sys::Win32::UI::WindowsAndMessaging::HHOOK);
        }
    }
}