use std::sync::OnceLock;
use std::thread;
use std::time::Duration;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE,
};

#[link(name = "kernel32")]
extern "system" {
    fn GlobalFree(hmem: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
    fn MultiByteToWideChar(
        code_page: u32,
        dw_flags: u32,
        lp_multi_byte_str: *const u8,
        cb_multi_byte: i32,
        lp_wide_char_str: *mut u16,
        cch_wide_char: i32,
    ) -> i32;
}

const CF_UNICODETEXT: u32 = 13;
const CF_TEXT: u32 = 1;
const CF_OEMTEXT: u32 = 7;
const MAX_RETRIES: usize = 10;
const RETRY_DELAY: Duration = Duration::from_millis(10);

/// Registered clipboard formats that keep an item out of Win+V, out of cloud
/// clipboard sync, and out of third-party clipboard monitors. See:
/// https://learn.microsoft.com/en-us/windows/win32/dataxchg/clipboard-formats
/// "ExcludeClipboardContentFromMonitorProcessing" accepts any data; the other
/// two take a serialized DWORD (0 = do not include / do not upload).
fn exclusion_formats() -> &'static [(u32, u32)] {
    static FORMATS: OnceLock<Vec<(u32, u32)>> = OnceLock::new();
    FORMATS.get_or_init(|| {
        const NAMES: [(&str, u32); 3] = [
            ("ExcludeClipboardContentFromMonitorProcessing", 0),
            ("CanIncludeInClipboardHistory", 0),
            ("CanUploadToCloudClipboard", 0),
        ];
        NAMES
            .iter()
            .filter_map(|(name, value)| {
                let wide: Vec<u16> = name
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .collect();
                let fmt = unsafe { RegisterClipboardFormatW(wide.as_ptr()) };
                (fmt != 0).then_some((fmt, *value))
            })
            .collect()
    })
}

/// Must be called while the clipboard is open and owned by this process,
/// after EmptyClipboard() and before CloseClipboard().
unsafe fn set_exclusion_formats() {
    for &(fmt, value) in exclusion_formats() {
        let handle = GlobalAlloc(GMEM_MOVEABLE, 4);
        if handle.is_null() {
            continue;
        }
        let ptr = GlobalLock(handle) as *mut u32;
        if ptr.is_null() {
            GlobalFree(handle);
            continue;
        }
        *ptr = value;
        GlobalUnlock(handle);
        // On success the system owns the handle; on failure we must free it.
        if SetClipboardData(fmt, handle).is_null() {
            GlobalFree(handle);
        }
    }
}

pub fn sequence_number() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

fn open_clipboard_with_retry() -> bool {
    for _ in 0..MAX_RETRIES {
        unsafe {
            if OpenClipboard(std::ptr::null_mut() as HWND) != 0 {
                return true;
            }
        }
        thread::sleep(RETRY_DELAY);
    }
    false
}

unsafe fn utf16_slice_from_nul(ptr: *const u16) -> String {
    let mut len = 0usize;
    while *ptr.add(len) != 0 {
        len += 1;
    }
    let slice = std::slice::from_raw_parts(ptr, len);
    String::from_utf16_lossy(slice)
}

unsafe fn ansi_to_string(ptr: *const u8) -> String {
    let mut len = 0usize;
    while *ptr.add(len) != 0 {
        len += 1;
    }
    let raw = std::slice::from_raw_parts(ptr, len);
    let needed = MultiByteToWideChar(0, 0, raw.as_ptr(), raw.len() as i32, std::ptr::null_mut(), 0);
    if needed <= 0 {
        return String::from_utf8_lossy(raw).to_string();
    }
    let mut wide = vec![0u16; needed as usize];
    let converted = MultiByteToWideChar(
        0,
        0,
        raw.as_ptr(),
        raw.len() as i32,
        wide.as_mut_ptr(),
        needed,
    );
    if converted <= 0 {
        return String::from_utf8_lossy(raw).to_string();
    }
    String::from_utf16_lossy(&wide)
}

fn get_format_text(format: u32) -> Result<String, ()> {
    unsafe {
        if IsClipboardFormatAvailable(format) == 0 {
            return Err(());
        }

        let handle = GetClipboardData(format);
        if handle.is_null() {
            return Err(());
        }

        let ptr = GlobalLock(handle);
        if ptr.is_null() {
            return Err(());
        }

        let text = match format {
            CF_UNICODETEXT => utf16_slice_from_nul(ptr as *const u16),
            CF_TEXT | CF_OEMTEXT => ansi_to_string(ptr as *const u8),
            _ => return Err(()),
        };

        GlobalUnlock(handle);
        Ok(text)
    }
}

/// Retrieves the current text from the system clipboard.
pub fn get_text() -> Result<String, ()> {
    if !open_clipboard_with_retry() {
        return Err(());
    }

    unsafe {
        for format in [CF_UNICODETEXT, CF_TEXT, CF_OEMTEXT] {
            if let Ok(text) = get_format_text(format) {
                CloseClipboard();
                return Ok(text);
            }
        }
        CloseClipboard();
        Err(())
    }
}

/// Sets unicode text to the system clipboard, tagged so Win+V, cloud sync
/// and third-party clipboard monitors ignore it.
pub fn set_text(text: &str) -> Result<(), ()> {
    set_text_inner(text, true)
}

/// Raw clipboard write without the exclusion markers. Used only by the
/// history selftest to simulate a Ctrl+C performed by another application.
#[doc(hidden)]
#[allow(dead_code)] // used by the ignored live history selftest
pub fn set_text_without_exclusion(text: &str) -> Result<(), ()> {
    set_text_inner(text, false)
}

fn set_text_inner(text: &str, exclude: bool) -> Result<(), ()> {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = wide.len() * std::mem::size_of::<u16>();

    unsafe {
        let handle = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if handle.is_null() {
            return Err(());
        }

        let ptr = GlobalLock(handle) as *mut u16;
        if ptr.is_null() {
            GlobalFree(handle);
            return Err(());
        }

        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
        GlobalUnlock(handle);

        if !open_clipboard_with_retry() {
            GlobalFree(handle);
            return Err(());
        }

        EmptyClipboard();

        let result = SetClipboardData(CF_UNICODETEXT, handle);
        if !result.is_null() && exclude {
            set_exclusion_formats();
        }
        CloseClipboard();

        if result.is_null() {
            GlobalFree(handle);
            return Err(());
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_exclusion_formats_registered() {
        let formats = exclusion_formats();
        assert_eq!(formats.len(), 3);
        // RegisterClipboardFormat returns values in 0xC000..=0xFFFF.
        assert!(formats.iter().all(|(fmt, _)| *fmt >= 0xC000));
    }
}
