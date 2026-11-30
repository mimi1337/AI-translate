//! Windows clipboard history (Win+V) hygiene.
//!
//! Our own clipboard writes are tagged with the documented exclusion formats
//! in `clipboard.rs`, so they never become history items. The one update we do
//! not own is the target application's Ctrl+C: that application calls
//! EmptyClipboard()/SetClipboardData() itself and wipes our markers.
//!
//! This module removes that remaining item through WinRT
//! `Windows.ApplicationModel.DataTransfer.Clipboard`: it snapshots the current
//! FILETIME at pipeline start, then deletes history items created after that
//! point whose text matches one of the strings the pipeline touched. Items
//! copied by the user before the hotkey press, pinned items and unrelated
//! applications are left alone.

use std::collections::HashSet;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use windows::ApplicationModel::DataTransfer::{
    Clipboard, ClipboardHistoryItemsResultStatus, StandardDataFormats,
};
use windows::Win32::System::WinRT::{
    RoInitialize, RoUninitialize, RO_INIT_SINGLETHREADED,
};

/// 100 ns intervals between 1601-01-01 (WinRT DateTime / FILETIME) and the
/// Unix epoch.
const FILETIME_UNIX_OFFSET: i64 = 11_644_473_600;
const FILETIME_TICKS_PER_SECOND: i64 = 10_000_000;

pub fn filetime_now() -> i64 {
    let d = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    (d.as_secs() as i64 + FILETIME_UNIX_OFFSET) * FILETIME_TICKS_PER_SECOND
        + (d.subsec_nanos() as i64 / 100)
}

fn cleanup_enabled() -> bool {
    std::env::var_os("AI_TRANSLATE_NO_HISTORY_CLEANUP").is_none()
}

/// WinRT Clipboard requires an STA thread. The translation worker is a fresh
/// thread, so RoInitialize(SINGLETHREADED) succeeds; if COM was already set up
/// as MTA, history cleanup is skipped rather than breaking the hotkey.
fn init_sta() -> bool {
    unsafe {
        match RoInitialize(RO_INIT_SINGLETHREADED) {
            Ok(()) => true,
            Err(e) => {
                crate::input::debug_log(&format!("history STA unavailable: {:?}", e));
                false
            }
        }
    }
}

struct StaGuard;
impl Drop for StaGuard {
    fn drop(&mut self) {
        unsafe { RoUninitialize() };
    }
}

/// Deletes Win+V items created by this pipeline. `traces` should contain the
/// token, the copied source text, the translated text and the restored
/// clipboard text. Runs three passes because the history service records
/// clipboard updates asynchronously.
pub fn cleanup_since(start_ft: i64, traces: &[String]) {
    if !cleanup_enabled() || traces.is_empty() {
        return;
    }
    if !init_sta() {
        return;
    }
    let _sta = StaGuard;
    cleanup_with_sta(start_ft, traces);
}

/// Same work as `cleanup_since`, for a thread that already owns an STA.
fn cleanup_with_sta(start_ft: i64, traces: &[String]) {
    match Clipboard::IsHistoryEnabled() {
        Ok(true) => {}
        Ok(false) => return,
        Err(e) => {
            crate::input::debug_log(&format!("history IsHistoryEnabled failed: {:?}", e));
            return;
        }
    }

    // 0.1 s of slack covers FILETIME rounding/ordering without reaching into
    // the user's older clipboard history.
    let cutoff = start_ft.saturating_sub(FILETIME_TICKS_PER_SECOND / 10);
    let wanted: HashSet<&str> = traces
        .iter()
        .map(|s| s.as_str())
        .filter(|s| !s.is_empty())
        .collect();
    if wanted.is_empty() {
        return;
    }

    for attempt in 0..3u32 {
        if attempt > 0 {
            thread::sleep(Duration::from_millis(60));
        }
        let deleted = delete_matching(cutoff, &wanted);
        if deleted > 0 {
            crate::input::debug_log(&format!(
                "history cleanup pass={} removed={}",
                attempt, deleted
            ));
        }
    }
}

fn delete_matching(cutoff: i64, wanted: &HashSet<&str>) -> usize {
    let result = match Clipboard::GetHistoryItemsAsync() {
        Ok(op) => match op.get() {
            Ok(r) => r,
            Err(e) => {
                crate::input::debug_log(&format!("history GetHistoryItems await: {:?}", e));
                return 0;
            }
        },
        Err(e) => {
            crate::input::debug_log(&format!("history GetHistoryItemsAsync: {:?}", e));
            return 0;
        }
    };

    match result.Status() {
        Ok(ClipboardHistoryItemsResultStatus::Success) => {}
        Ok(status) => {
            crate::input::debug_log(&format!("history status {:?}", status));
            return 0;
        }
        Err(e) => {
            crate::input::debug_log(&format!("history result status: {:?}", e));
            return 0;
        }
    }

    let items = match result.Items() {
        Ok(i) => i,
        Err(e) => {
            crate::input::debug_log(&format!("history Items: {:?}", e));
            return 0;
        }
    };
    let text_format = match StandardDataFormats::Text() {
        Ok(f) => f,
        Err(e) => {
            crate::input::debug_log(&format!("history Text format: {:?}", e));
            return 0;
        }
    };
    let count = items.Size().unwrap_or(0);
    let mut deleted = 0usize;

    for i in 0..count {
        let item = match items.GetAt(i) {
            Ok(it) => it,
            Err(_) => continue,
        };
        let ts = match item.Timestamp() {
            Ok(t) => t.UniversalTime,
            Err(_) => continue,
        };
        if ts < cutoff {
            continue;
        }
        let view = match item.Content() {
            Ok(v) => v,
            Err(_) => continue,
        };
        if !view.Contains(&text_format).unwrap_or(false) {
            continue;
        }
        let text = match view.GetTextAsync() {
            Ok(op) => match op.get() {
                Ok(s) => s.to_string_lossy(),
                Err(_) => continue,
            },
            Err(_) => continue,
        };
        if !wanted.contains(text.as_str()) {
            continue;
        }
        match Clipboard::DeleteItemFromHistory(&item) {
            Ok(true) => deleted += 1,
            Ok(false) => {}
            Err(e) => {
                crate::input::debug_log(&format!("history DeleteItemFromHistory: {:?}", e));
            }
        }
    }
    deleted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_filetime_now_is_plausible() {
        // 2026-01-01 UTC in WinRT ticks.
        assert!(filetime_now() > 133_800_000_000_000_000);
    }

    fn history_contains(needle: &str) -> bool {
        let result = match Clipboard::GetHistoryItemsAsync() {
            Ok(op) => match op.get() {
                Ok(r) => r,
                Err(_) => return false,
            },
            Err(_) => return false,
        };
        if !matches!(
            result.Status(),
            Ok(ClipboardHistoryItemsResultStatus::Success)
        ) {
            return false;
        }
        let items = match result.Items() {
            Ok(i) => i,
            Err(_) => return false,
        };
        let fmt = match StandardDataFormats::Text() {
            Ok(f) => f,
            Err(_) => return false,
        };
        for i in 0..items.Size().unwrap_or(0) {
            let item = match items.GetAt(i) {
                Ok(it) => it,
                Err(_) => continue,
            };
            let view = match item.Content() {
                Ok(v) => v,
                Err(_) => continue,
            };
            if !view.Contains(&fmt).unwrap_or(false) {
                continue;
            }
            let text = match view.GetTextAsync() {
                Ok(op) => match op.get() {
                    Ok(s) => s.to_string_lossy(),
                    Err(_) => continue,
                },
                Err(_) => continue,
            };
            if text == needle {
                return true;
            }
        }
        false
    }

    /// Live check: our tagged writes stay out of Win+V, an untagged write
    /// (simulating the target app's Ctrl+C) does appear, and cleanup removes
    /// it. Run with:
    /// cargo test live_history_selftest -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_history_selftest() {
        if !init_sta() {
            eprintln!("STA unavailable on this thread, skipping history selftest");
            return;
        }
        let _sta = StaGuard;

        let excluded = "AITR_HISTORY_EXCLUDED_20261106".to_string();
        let unowned = "AITR_HISTORY_UNOWNED_20261106".to_string();
        let start_ft = filetime_now().saturating_sub(FILETIME_TICKS_PER_SECOND / 10);

        crate::clipboard::set_text(&excluded).expect("tagged clipboard write");
        thread::sleep(Duration::from_millis(300));
        let excluded_seen = history_contains(&excluded);

        crate::clipboard::set_text_without_exclusion(&unowned)
            .expect("untagged clipboard write");
        thread::sleep(Duration::from_millis(300));
        let unowned_seen = history_contains(&unowned);

        cleanup_with_sta(start_ft, &[unowned.clone()]);
        thread::sleep(Duration::from_millis(200));
        let unowned_after_cleanup = history_contains(&unowned);

        // Belt and braces: leave no test items behind even if an assertion
        // above would otherwise fail.
        cleanup_with_sta(start_ft, &[excluded.clone(), unowned.clone()]);
        thread::sleep(Duration::from_millis(200));
        let final_excluded = history_contains(&excluded);
        let final_unowned = history_contains(&unowned);

        println!(
            "excluded_seen={} unowned_seen={} unowned_after_cleanup={} final_excluded={} final_unowned={}",
            excluded_seen, unowned_seen, unowned_after_cleanup, final_excluded, final_unowned
        );
        assert!(!excluded_seen, "tagged write entered Win+V history");
        assert!(unowned_seen, "untagged write was not recorded in history");
        assert!(!unowned_after_cleanup, "cleanup did not remove the item");
        assert!(!final_excluded && !final_unowned, "test items left behind");
    }
}
