//! Windows autostart via the per-user Run key.
//!
//! The app registers itself in HKCU\Software\Microsoft\Windows\CurrentVersion\Run
//! pointing at the exact exe that is running. The user's on/off choice is kept
//! in HKCU\Software\AI-Translate\Settings\Autostart so turning it off in the
//! tray survives a reboot: `ensure_enabled` used to rewrite the Run key on
//! every launch, which made "off" impossible to keep.
//!
//! Task Manager can disable a Run entry without deleting it; that state lives
//! in Explorer\StartupApproved\Run as a REG_BINARY value. `is_enabled` takes
//! it into account, and enabling clears it.
//!
//! A per-user `RUNASADMIN` compatibility layer (AppCompatFlags\Layers) is the
//! other way a correct Run value does nothing: Explorer cannot elevate on the
//! logon path, so the process dies before `main()` with no log line and no
//! window. `ensure_enabled` and `set_enabled(true)` delete that layer.

use std::path::PathBuf;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegEnumValueW, RegGetValueW, RegOpenKeyExW,
    RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_SZ, REG_VALUE_TYPE,
    RRF_RT_REG_BINARY, RRF_RT_REG_SZ,
};
use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject};

#[link(name = "user32")]
extern "system" {
    fn MessageBoxW(
        hwnd: *mut core::ffi::c_void,
        text: *const u16,
        caption: *const u16,
        utype: u32,
    ) -> i32;
}

const MB_OK: u32 = 0;
const MB_ICONINFORMATION: u32 = 0x40;

const RUN_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const APP_SUBKEY: &str = "Software\\AI-Translate\\Settings";
/// Per-user compatibility layers. A `RUNASADMIN` value here breaks autostart:
/// Explorer cannot show a UAC prompt on the logon path, CreateProcess fails
/// with ERROR_ELEVATION_REQUIRED, and the Run entry dies before main() — the
/// Shell-Core log shows "executed (PID 0)" and the boot log stays empty.
const LAYERS_SUBKEY: &str = "Software\\Microsoft\\Windows NT\\CurrentVersion\\AppCompatFlags\\Layers";
const APPROVED_SUBKEY: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run";
const VALUE_NAME: &str = "AITranslate";
const PREF_NAME: &str = "Autostart";
const ERROR_FILE_NOT_FOUND: u32 = 2;

/// Argument Explorer passes to the supervisor. The Run entry never points at
/// the bare exe: a raw launch that dies during startup leaves the user with no
/// tray icon and no explanation, while the supervisor can retry.
const GUARD_ARG: &str = "--autostart-guard";
/// Manual-reset event the app sets once the tray and the keyboard hook are
/// live. The supervisor waits on it instead of guessing with sleeps.
const READY_EVENT: &str = "Local\\ai-translate-ready";
const GUARD_ATTEMPTS: u32 = 4;
const READY_TIMEOUT_MS: u32 = 20_000;
const RETRY_DELAY_SECS: u64 = 5;
const WAIT_OBJECT_0: u32 = 0;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Full path of the running executable.
pub fn exe_path() -> Option<PathBuf> {
    let mut buf = vec![0u16; 32768];
    let len =
        unsafe { GetModuleFileNameW(std::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32) };
    if len == 0 {
        return None;
    }
    Some(PathBuf::from(String::from_utf16_lossy(
        &buf[..len as usize],
    )))
}

/// The Run value we consider correct for this binary: the supervisor switch,
/// quoted for spaces.
fn expected_value() -> Option<String> {
    exe_path().map(|p| format!("\"{}\" {}", p.display(), GUARD_ARG))
}

/// Splits a Run value into the executable path and the argument tail. Handles
/// both `"C:\path with space\app.exe" --arg` and the unquoted form.
fn split_value(value: &str) -> (String, String) {
    let value = value.trim();
    if let Some(rest) = value.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            return (
                rest[..end].replace('/', "\\"),
                rest[end + 1..].trim().to_string(),
            );
        }
        return (rest.replace('/', "\\"), String::new());
    }
    match value.find(' ') {
        Some(end) => (
            value[..end].replace('/', "\\"),
            value[end + 1..].trim().to_string(),
        ),
        None => (value.replace('/', "\\"), String::new()),
    }
}

/// True when the registry value points at this executable and asks for the
/// supervisor. An old bare-path entry counts as stale and gets rewritten once.
fn value_is_ours(value: &str) -> bool {
    match exe_path() {
        Some(exe) => {
            let (path, args) = split_value(value);
            path.eq_ignore_ascii_case(&exe.display().to_string())
                && args.eq_ignore_ascii_case(GUARD_ARG)
        }
        None => false,
    }
}

fn read_reg_sz(subkey: &str, name: &str) -> Option<String> {
    let sub = wide(subkey);
    let val = wide(name);
    let mut kind: REG_VALUE_TYPE = 0;
    let mut size: u32 = 0;
    unsafe {
        let rc = RegGetValueW(
            HKEY_CURRENT_USER,
            sub.as_ptr(),
            val.as_ptr(),
            RRF_RT_REG_SZ,
            &mut kind,
            std::ptr::null_mut(),
            &mut size,
        );
        if rc != 0 || size < 2 {
            return None;
        }
        let mut buf = vec![0u16; size as usize / 2];
        let rc = RegGetValueW(
            HKEY_CURRENT_USER,
            sub.as_ptr(),
            val.as_ptr(),
            RRF_RT_REG_SZ,
            &mut kind,
            buf.as_mut_ptr() as *mut core::ffi::c_void,
            &mut size,
        );
        if rc != 0 {
            return None;
        }
        let chars = (size as usize / 2).saturating_sub(1); // drop the terminator
        Some(String::from_utf16_lossy(&buf[..chars.min(buf.len())]))
    }
}

fn read_reg_binary(subkey: &str, name: &str) -> Option<Vec<u8>> {
    let sub = wide(subkey);
    let val = wide(name);
    let mut kind: REG_VALUE_TYPE = 0;
    let mut size: u32 = 0;
    unsafe {
        let rc = RegGetValueW(
            HKEY_CURRENT_USER,
            sub.as_ptr(),
            val.as_ptr(),
            RRF_RT_REG_BINARY,
            &mut kind,
            std::ptr::null_mut(),
            &mut size,
        );
        if rc != 0 || size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        let rc = RegGetValueW(
            HKEY_CURRENT_USER,
            sub.as_ptr(),
            val.as_ptr(),
            RRF_RT_REG_BINARY,
            &mut kind,
            buf.as_mut_ptr() as *mut core::ffi::c_void,
            &mut size,
        );
        if rc != 0 {
            return None;
        }
        buf.truncate(size as usize);
        Some(buf)
    }
}

fn write_reg_sz(subkey: &str, name: &str, value: &str) -> Result<(), String> {
    let sub = wide(subkey);
    let val = wide(name);
    let mut data: Vec<u16> = value.encode_utf16().collect();
    data.push(0);

    let mut key: HKEY = std::ptr::null_mut();
    let mut disposition: u32 = 0;
    let rc = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            sub.as_ptr(),
            0,
            std::ptr::null(),
            0, // REG_OPTION_NON_VOLATILE
            KEY_SET_VALUE,
            std::ptr::null(),
            &mut key,
            &mut disposition,
        )
    };
    if rc != 0 {
        return Err(format!("RegCreateKeyExW failed: {}", rc));
    }
    let bytes =
        unsafe { std::slice::from_raw_parts(data.as_ptr() as *const u8, data.len() * 2) };
    let rc = unsafe {
        RegSetValueExW(
            key,
            val.as_ptr(),
            0,
            REG_SZ,
            bytes.as_ptr(),
            bytes.len() as u32,
        )
    };
    unsafe { RegCloseKey(key) };
    if rc != 0 {
        return Err(format!("RegSetValueExW failed: {}", rc));
    }
    Ok(())
}

fn delete_reg_value(subkey: &str, name: &str) -> Result<(), String> {
    let sub = wide(subkey);
    let val = wide(name);
    let mut key: HKEY = std::ptr::null_mut();
    let rc =
        unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_SET_VALUE, &mut key) };
    if rc != 0 {
        return Ok(()); // key absent: nothing to remove
    }
    let rc = unsafe { RegDeleteValueW(key, val.as_ptr()) };
    unsafe { RegCloseKey(key) };
    if rc != 0 && rc != ERROR_FILE_NOT_FOUND {
        return Err(format!("RegDeleteValueW failed: {}", rc));
    }
    Ok(())
}

/// Value name (the exe path) of a RUNASADMIN layer that applies to this
/// executable, if HKCU carries one. The logon launch of a Run entry cannot
/// elevate, so such a layer turns autostart into a silent no-op while a manual
/// double-click still works through the UAC prompt.
fn find_runas_layer() -> Option<String> {
    let sub = wide(LAYERS_SUBKEY);
    let mut key: HKEY = std::ptr::null_mut();
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_READ, &mut key) } != 0 {
        return None;
    }

    let mut found = None;
    let mut index = 0u32;
    loop {
        let mut name = vec![0u16; 512];
        let mut name_len = name.len() as u32;
        let mut kind: REG_VALUE_TYPE = 0;
        let mut size: u32 = 0;
        let rc = unsafe {
            RegEnumValueW(
                key,
                index,
                name.as_mut_ptr(),
                &mut name_len,
                std::ptr::null(),
                &mut kind,
                std::ptr::null_mut(),
                &mut size,
            )
        };
        // ERROR_MORE_DATA (234): the name fits, the data does not — we only
        // need the name, so keep going.
        if rc != 0 && rc != 234 {
            break;
        }
        index += 1;
        if kind != REG_SZ || name_len == 0 {
            continue;
        }
        let value_name = String::from_utf16_lossy(&name[..name_len as usize]);
        let lower = value_name.to_ascii_lowercase();
        if !lower.ends_with("ai-translate.exe") {
            continue;
        }
        let is_runas = read_reg_sz(LAYERS_SUBKEY, &value_name)
            .map(|data| data.to_ascii_uppercase().contains("RUNASADMIN"))
            .unwrap_or(false);
        if is_runas {
            found = Some(value_name);
            break;
        }
    }

    unsafe { RegCloseKey(key) };
    found
}

/// Removes the RUNASADMIN compatibility layer for this exe. Returns true when
/// something was actually deleted.
fn clear_runas_layer() -> Result<bool, String> {
    match find_runas_layer() {
        Some(value_name) => {
            delete_reg_value(LAYERS_SUBKEY, &value_name)?;
            Ok(true)
        }
        None => Ok(false),
    }
}

/// None = never touched (default on), Some(false) = user switched it off.
fn read_preference() -> Option<bool> {    match read_reg_sz(APP_SUBKEY, PREF_NAME)?.as_str() {
        "0" => Some(false),
        "1" => Some(true),
        _ => None,
    }
}

fn write_preference(enabled: bool) -> Result<(), String> {
    write_reg_sz(APP_SUBKEY, PREF_NAME, if enabled { "1" } else { "0" })
}

/// Task Manager stores a REG_BINARY marker; a disabled entry carries a
/// non-zero FILETIME in the last 8 bytes. The first byte is not reliable
/// (0x00/0x02/0x06/0x08 all show up as "enabled" on different builds).
fn startup_disabled_by_task_manager() -> bool {
    match read_reg_binary(APPROVED_SUBKEY, VALUE_NAME) {
        Some(bytes) if bytes.len() >= 12 => bytes[bytes.len() - 8..].iter().any(|&b| b != 0),
        _ => false,
    }
}

fn clear_startup_approval() -> Result<(), String> {
    delete_reg_value(APPROVED_SUBKEY, VALUE_NAME)
}

/// True when the Run entry exists, points at this executable, the user did not
/// switch autostart off, and Task Manager did not disable it.
pub fn is_enabled() -> bool {
    if read_preference() == Some(false) {
        return false;
    }
    if startup_disabled_by_task_manager() {
        return false;
    }
    // A RUNASADMIN layer makes the logon launch die before main(): the Run key
    // looks fine but never produces a process. Report it as off so the tray
    // checkbox matches reality and one click repairs it.
    if find_runas_layer().is_some() {
        return false;
    }
    match read_reg_sz(RUN_SUBKEY, VALUE_NAME) {
        Some(current) => value_is_ours(&current),
        None => false,
    }
}

pub fn set_enabled(enabled: bool) -> Result<(), String> {
    write_preference(enabled)?;
    if enabled {
        // Clear the elevation shim first: without this the Run entry can never
        // start at logon no matter how correct the registry value is.
        if clear_runas_layer()? {
            crate::boot_log("autostart: RUNASADMIN compatibility layer removed");
        }
        let value = expected_value().ok_or_else(|| "cannot resolve exe path".to_string())?;
        write_reg_sz(RUN_SUBKEY, VALUE_NAME, &value)?;
        clear_startup_approval()?;
    } else {
        delete_reg_value(RUN_SUBKEY, VALUE_NAME)?;
    }
    Ok(())
}

/// Called on startup: self-heals the Run entry (including a moved exe), but
/// respects an explicit off. Skip with AI_TRANSLATE_NO_AUTOSTART=1.
pub fn ensure_enabled() {
    if read_preference() == Some(false) {
        let _ = delete_reg_value(RUN_SUBKEY, VALUE_NAME);
        crate::boot_log("autostart: switched off by the user, Run entry removed");
        return;
    }
    match clear_runas_layer() {
        Ok(true) => crate::boot_log("autostart: RUNASADMIN compatibility layer removed"),
        Ok(false) => {}
        Err(e) => crate::boot_log(&format!(
            "autostart: cannot remove RUNASADMIN layer: {}",
            e
        )),
    }
    if is_enabled() {
        crate::boot_log("autostart: Run entry ok");
        return;
    }
    match set_enabled(true) {
        Ok(()) => crate::boot_log("autostart: Run entry repaired"),
        Err(e) => crate::boot_log(&format!("autostart: repair failed: {}", e)),
    }
}

/// Creates (or opens) the readiness event and leaves it signaled. The handle
/// is intentionally leaked: it must live as long as this process so a running
/// instance is never mistaken for a dead one.
pub(crate) fn signal_ready() {
    let name = wide(READY_EVENT);
    unsafe {
        let event = CreateEventW(std::ptr::null(), 1, 0, name.as_ptr());
        if event.is_null() {
            crate::boot_log("ready: CreateEventW failed");
            return;
        }
        if SetEvent(event) == 0 {
            crate::boot_log("ready: SetEvent failed");
        }
    }
}

/// Autostart supervisor. Explorer starts this from the Run key; it launches
/// the real app and waits for the readiness event. If the app dies during
/// startup (the reported failure: Explorer logged "launched", no process
/// survived, no window, no log), it retries with a short backoff.
pub(crate) fn run_guard() {
    crate::boot_log("guard: start");

    let exe = match exe_path() {
        Some(exe) => exe,
        None => {
            crate::boot_log("guard: cannot resolve exe path");
            return;
        }
    };

    let name = wide(READY_EVENT);
    let event: HANDLE = unsafe { CreateEventW(std::ptr::null(), 1, 0, name.as_ptr()) };
    if event.is_null() {
        crate::boot_log("guard: CreateEventW failed, falling back to timed waits");
    }

    for attempt in 1..=GUARD_ATTEMPTS {
        if !event.is_null() && unsafe { WaitForSingleObject(event, 0) } == WAIT_OBJECT_0 {
            crate::boot_log("guard: an instance is already ready, nothing to do");
            return;
        }

        match std::process::Command::new(&exe).spawn() {
            Ok(child) => crate::boot_log(&format!(
                "guard: launched pid {} (attempt {})",
                child.id(),
                attempt
            )),
            Err(e) => crate::boot_log(&format!(
                "guard: spawn failed (attempt {}): {}",
                attempt, e
            )),
        }

        if event.is_null() {
            std::thread::sleep(std::time::Duration::from_millis(READY_TIMEOUT_MS as u64));
        } else if unsafe { WaitForSingleObject(event, READY_TIMEOUT_MS) } == WAIT_OBJECT_0 {
            crate::boot_log(&format!("guard: ready after attempt {}", attempt));
            return;
        }

        crate::boot_log(&format!("guard: attempt {} did not come up", attempt));
        std::thread::sleep(std::time::Duration::from_secs(RETRY_DELAY_SECS));
    }

    crate::boot_log("guard: giving up, the app never signalled ready");
}

fn write_cli_status(line: &str) {
    let path = std::env::temp_dir().join("ai-translate-autostart.txt");
    let _ = std::fs::write(path, format!("{}\n", line));
}

fn status_line() -> String {
    let run = read_reg_sz(RUN_SUBKEY, VALUE_NAME).unwrap_or_else(|| "<absent>".to_string());
    let pref = match read_preference() {
        Some(true) => "1",
        Some(false) => "0",
        None => "default(1)",
    };
    let layer = find_runas_layer().unwrap_or_else(|| "<absent>".to_string());
    format!(
        "enabled={}\nrun={}\npreference={}\nstartup_approved_disabled={}\nrunas_layer={}\nexe={}",
        is_enabled(),
        run,
        pref,
        startup_disabled_by_task_manager(),
        layer,
        exe_path()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "?".to_string())
    )
}

/// Last `lines` lines of the boot log, so a repair report carries the evidence
/// of what actually happened at the previous logon.
fn boot_log_tail(lines: usize) -> String {
    match std::fs::read_to_string(crate::boot_log_path()) {
        Ok(text) => {
            let all: Vec<&str> = text.lines().collect();
            let start = all.len().saturating_sub(lines);
            all[start..].join("\n")
        }
        Err(_) => "<boot log is empty>".to_string(),
    }
}

fn info_box(message: &str) {
    let text: Vec<u16> = message
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let caption: Vec<u16> = "AI Translate - автозапуск"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            caption.as_ptr(),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

/// Command-line switches for installing/removing/inspecting autostart without
/// opening the tray. Returns true when the process should exit immediately.
/// The result is always written to %TEMP%\ai-translate-autostart.txt; only
/// --autostart-status also opens a dialog for interactive use.
pub fn handle_cli() -> bool {
    for arg in std::env::args().skip(1) {
        let outcome = match arg.as_str() {
            "--install-autostart" => match set_enabled(true) {
                Ok(()) => "install: ok".to_string(),
                Err(e) => format!("install: error {}", e),
            },
            "--remove-autostart" => match set_enabled(false) {
                Ok(()) => "remove: ok".to_string(),
                Err(e) => format!("remove: error {}", e),
            },
            "--autostart-ensure" => {
                ensure_enabled();
                "ensure: ok".to_string()
            }
            // Full reset: force the preference back on, rewrite the Run value
            // in the supervisor form, drop any Task Manager "disabled" marker.
            "--autostart-repair" => {
                let mut notes = Vec::new();
                match set_enabled(true) {
                    Ok(()) => notes.push("repair: Run value rewritten".to_string()),
                    Err(e) => notes.push(format!("repair: error {}", e)),
                }
                notes.push(format!("verified={}", is_enabled()));
                notes.push(format!("exe_exists={}", exe_path().map(|p| p.exists()).unwrap_or(false)));
                write_cli_status(&format!(
                    "{}\n{}\n--- boot log tail ---\n{}",
                    notes.join("\n"),
                    status_line(),
                    boot_log_tail(20)
                ));
                crate::boot_log("autostart: repair switch ran");
                return true;
            }
            "--autostart-status" => {
                let s = status_line();
                write_cli_status(&format!(
                    "status:\n{}\n--- boot log tail ---\n{}",
                    s,
                    boot_log_tail(20)
                ));
                info_box(&s);
                return true;
            }
            _ => continue,
        };
        write_cli_status(&format!("{}\n{}", outcome, status_line()));
        return true;
    }
    false
}
