//! Screenshot translation: Alt+S opens a frozen-screen selection overlay,
//! the dragged region goes to Gemini vision, and the translated text pops up
//! in a topmost card that stays on screen until the user clicks LMB or RMB.
//!
//! Threading: the low-level keyboard hook (main thread) must never block, so
//! `start` spawns a worker that owns the selection window, the API call and
//! the result popup, each with its own message loop. The popup installs a
//! low-level mouse hook on that same worker; the first physical LMB/RMB press
//! anywhere dismisses it (and is swallowed, so the click goes nowhere else).

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicPtr, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleDC, CreateDIBSection, CreateFontW, CreateSolidBrush,
    DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, FrameRect, GetDC, GetDeviceCaps,
    GetMonitorInfoW, InvalidateRect, MonitorFromRect, ReleaseDC, SelectObject, SetBkMode,
    SetStretchBltMode, SetTextColor, StretchBlt, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS,
    DT_CALCRECT, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK,
    FF_DONTCARE, FW_NORMAL, HALFTONE, HBITMAP, HDC, HFONT, HGDIOBJ, LOGPIXELSY, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, OUT_DEFAULT_PRECIS, PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, SetFocus, VK_ESCAPE};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect,
    GetCursorPos, GetMessageW, GetSystemMetrics, LoadCursorW, PostMessageW, PostQuitMessage,
    RegisterClassW, SetCursor, SetForegroundWindow, SetWindowsHookExW, ShowWindow, TranslateMessage,
    UnhookWindowsHookEx, IDC_CROSS, MSG, MSLLHOOKSTRUCT, SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_SHOW, WH_MOUSE_LL, WM_CLOSE,
    WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_PAINT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETCURSOR, WNDCLASSW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

/// Downscale cap for the vision request. Gemini internally tiles images at
/// roughly 1-1.5k pixels, so a 2400 px crop only paid extra JPEG encode and
/// upload time. 1600 keeps UI text readable; override with
/// AI_TRANSLATE_SHOT_MAX_SIDE=800..2400.
const DEFAULT_MAX_SHOT_SIDE: i32 = 1600;
const DEFAULT_JPEG_QUALITY: u8 = 78;

fn env_i32(name: &str, fallback: i32, min: i32, max: i32) -> i32 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse::<i32>().ok())
        .map(|v| v.clamp(min, max))
        .unwrap_or(fallback)
}

fn max_shot_side() -> i32 {
    env_i32(
        "AI_TRANSLATE_SHOT_MAX_SIDE",
        DEFAULT_MAX_SHOT_SIDE,
        800,
        2400,
    )
}

fn jpeg_quality() -> u8 {
    env_i32(
        "AI_TRANSLATE_SHOT_QUALITY",
        DEFAULT_JPEG_QUALITY as i32,
        50,
        95,
    ) as u8
}

/// Per-channel darkening table. A full 4K virtual screen is 8M pixels; a
/// lookup avoids three integer multiplies per pixel on every Alt+S.
const fn make_dim_lut() -> [u8; 256] {
    let mut lut = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        lut[i] = (i as u32 * 45 / 100) as u8;
        i += 1;
    }
    lut
}
static DIM_LUT: [u8; 256] = make_dim_lut();

/// SRCCOPY alone skips layered windows (tooltips, some overlays); CAPTUREBLT
/// is the flag that pulls them into the shot.
const CAPTUREBLT: u32 = 0x4000_0000;

static FLOW_ACTIVE: AtomicBool = AtomicBool::new(false);
static POPUP_HWND: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());
static POPUP_RECT: Mutex<Option<RECT>> = Mutex::new(None);
static POPUP_TEXT: Mutex<String> = Mutex::new(String::new());
static POPUP_TEXT_H: AtomicI32 = AtomicI32::new(0);
static POPUP_MAX_SCROLL: AtomicI32 = AtomicI32::new(0);
static POPUP_SCROLL: AtomicI32 = AtomicI32::new(0);

/// Card-test valve: the card stays up until the process dies so a screenshot
/// can be taken without racing the user's next click.
pub static STICKY_CARD: AtomicBool = AtomicBool::new(false);
static MOUSE_HOOK: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());
static DROP_NEXT_UP: AtomicBool = AtomicBool::new(false);

static GRAB: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());
static SEL_START: Mutex<Option<(i32, i32)>> = Mutex::new(None);
static SEL_CUR: Mutex<Option<(i32, i32)>> = Mutex::new(None);
static SEL_RESULT: Mutex<Option<RECT>> = Mutex::new(None);
/// Pixels that the CURRENT selection (rect + its size label) covers. Every
/// drag update repaints only the union of the old and the new footprint
/// instead of blitting the whole 4K screen on each WM_MOUSEMOVE.
static SEL_DIRTY: Mutex<Option<RECT>> = Mutex::new(None);

#[derive(Clone, Copy)]
pub struct RectI {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

enum FlowResult {
    Cancelled,
    Show { text: String, anchor: RectI },
}

// ---------------------------------------------------------------------------
// Entry point (called from the keyboard hook)
// ---------------------------------------------------------------------------

/// Returns true when this call actually started a flow. The hook uses that to
/// decide whether the modifier keyups must be swallowed: a second Alt+S while
/// a flow is already running must NOT eat the physical Alt keyup, otherwise
/// the OS keeps Alt logically down and the next plain "s" typed anywhere
/// re-triggers the hotkey.
pub fn start(api_key: String, system_prompt: String) -> bool {
    if FLOW_ACTIVE.swap(true, Ordering::SeqCst) {
        return false;
    }
    // A fresh capture replaces whatever translation card is still on screen.
    close_popup();
    thread::spawn(move || {
        let t0 = Instant::now();
        let result = run_flow(&api_key, &system_prompt);
        crate::input::debug_log(&format!(
            "shot flow_ms={}",
            t0.elapsed().as_millis()
        ));
        match result {
            FlowResult::Cancelled => {
                FLOW_ACTIVE.store(false, Ordering::SeqCst);
            }
            FlowResult::Show { text, anchor } => {
                // Once the card is up, a new Alt+S may replace it; the guard
                // only protects the capture + API phase.
                FLOW_ACTIVE.store(false, Ordering::SeqCst);
                unsafe { show_popup(text, anchor) };
            }
        }
    });
    true
}

pub fn popup_visible() -> bool {
    !POPUP_HWND.load(Ordering::SeqCst).is_null()
}

pub fn close_popup() {
    let hwnd = POPUP_HWND.load(Ordering::SeqCst);
    if !hwnd.is_null() {
        unsafe {
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
        }
    }
}

fn run_flow(api_key: &str, system_prompt: &str) -> FlowResult {
    let fallback = cursor_anchor();

    // The hook swallows the physical Alt keyup, so let go of the modifiers
    // before the overlay appears; a stuck Alt would eat the Esc key.
    crate::input::release_modifiers();
    crate::input::wait_modifiers_clear(1200);
    thread::sleep(Duration::from_millis(15));

    let grab = match unsafe { grab_screen() } {
        Ok(g) => g,
        Err(e) => {
            return FlowResult::Show {
                text: format!("Ошибка захвата экрана: {}", e),
                anchor: fallback,
            }
        }
    };
    crate::input::debug_log(&format!(
        "shot grab {}x{} at {},{}",
        grab.w, grab.h, grab.vx, grab.vy
    ));

    // Alt tap: without a recent input event Windows refuses foreground to a
    // background process, and the selection window needs keys (Esc).
    crate::input::tap_alt();
    thread::sleep(Duration::from_millis(25));

    let region = match unsafe { select_region(&grab) } {
        Some(r) => r,
        None => return FlowResult::Cancelled,
    };
    crate::input::debug_log(&format!(
        "shot region {}x{} at {},{}",
        region.w, region.h, region.x, region.y
    ));

    let jpeg_t0 = Instant::now();
    let jpeg = match unsafe { region_jpeg(&grab, &region) } {
        Ok(p) => p,
        Err(e) => {
            return FlowResult::Show {
                text: format!("Ошибка подготовки скриншота: {}", e),
                anchor: region,
            }
        }
    };
    drop(grab); // free the two full-screen DIBs before the network wait

    crate::input::debug_log(&format!(
        "shot jpeg ms={} bytes={}",
        jpeg_t0.elapsed().as_millis(),
        jpeg.len()
    ));
    let t0 = Instant::now();
    let translated = match crate::api::call_gemini_vision(api_key, system_prompt, &jpeg) {
        Ok(t) => t,
        Err(e) => {
            crate::input::debug_log(&format!("shot api error ms={}", t0.elapsed().as_millis()));
            return FlowResult::Show {
                text: format!("Ошибка перевода: {}", crate::api::friendly_error(&e)),
                anchor: region,
            }
        }
    };
    crate::input::debug_log(&format!(
        "shot api ms={} len={}",
        t0.elapsed().as_millis(),
        translated.len()
    ));

    let cleaned = translated.trim().to_string();
    if cleaned.is_empty() {
        return FlowResult::Show {
            text: "Модель вернула пустой результат".to_string(),
            anchor: region,
        };
    }
    FlowResult::Show {
        text: cleaned,
        anchor: region,
    }
}

fn cursor_anchor() -> RectI {
    let mut pt = POINT { x: 0, y: 0 };
    unsafe { GetCursorPos(&mut pt) };
    RectI {
        x: pt.x,
        y: pt.y,
        w: 1,
        h: 1,
    }
}

// ---------------------------------------------------------------------------
// Screen capture (frozen frame: bright + dimmed copies for the overlay)
// ---------------------------------------------------------------------------

struct Dib {
    bmp: HBITMAP,
    dc: HDC,
    old: HGDIOBJ,
    bits: *mut u8,
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bmp);
            DeleteDC(self.dc);
        }
    }
}

unsafe fn make_dib(reference: HDC, w: i32, h: i32) -> Result<Dib, String> {
    let mut bi: BITMAPINFO = std::mem::zeroed();
    bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bi.bmiHeader.biWidth = w;
    bi.bmiHeader.biHeight = -h; // negative: top-down rows, matches screen order
    bi.bmiHeader.biPlanes = 1;
    bi.bmiHeader.biBitCount = 32;
    bi.bmiHeader.biCompression = BI_RGB;

    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let bmp = CreateDIBSection(reference, &bi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
    if bmp.is_null() || bits.is_null() {
        return Err("CreateDIBSection failed".to_string());
    }
    let dc = CreateCompatibleDC(reference);
    if dc.is_null() {
        DeleteObject(bmp);
        return Err("CreateCompatibleDC failed".to_string());
    }
    let old = SelectObject(dc, bmp);
    Ok(Dib {
        bmp,
        dc,
        old,
        bits: bits as *mut u8,
    })
}

struct Grab {
    vx: i32,
    vy: i32,
    w: i32,
    h: i32,
    bright: Dib,
    dim: Dib,
    /// Compose buffer: each paint draws the update band here off-screen and
    /// pushes it to the window with a SINGLE blit, so a drag never shows a
    /// half-drawn frame (dim strip without its hole, hole without its border).
    scratch: Dib,
}

unsafe fn grab_screen() -> Result<Grab, String> {
    let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
    let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
    let w = GetSystemMetrics(SM_CXVIRTUALSCREEN);
    let h = GetSystemMetrics(SM_CYVIRTUALSCREEN);
    if w <= 0 || h <= 0 {
        return Err("cannot read screen bounds".to_string());
    }

    let screen = GetDC(std::ptr::null_mut());
    if screen.is_null() {
        return Err("GetDC(screen) failed".to_string());
    }
    let bright = make_dib(screen, w, h)?;
    let copied = BitBlt(bright.dc, 0, 0, w, h, screen, vx, vy, SRCCOPY | CAPTUREBLT);
    ReleaseDC(std::ptr::null_mut(), screen);
    if copied == 0 {
        return Err("BitBlt failed".to_string());
    }

    let dim = make_dib(bright.dc, w, h)?;
    let scratch = make_dib(bright.dc, w, h)?;
    let len = w as usize * h as usize * 4;
    std::ptr::copy_nonoverlapping(bright.bits, dim.bits, len);
    let slice = std::slice::from_raw_parts_mut(dim.bits, len);
    for px in slice.chunks_exact_mut(4) {
        px[0] = DIM_LUT[px[0] as usize];
        px[1] = DIM_LUT[px[1] as usize];
        px[2] = DIM_LUT[px[2] as usize];
        px[3] = 255;
    }

    Ok(Grab {
        vx,
        vy,
        w,
        h,
        bright,
        dim,
        scratch,
    })
}

// ---------------------------------------------------------------------------
// Region selection overlay
// ---------------------------------------------------------------------------

unsafe fn select_region(grab: &Grab) -> Option<RectI> {
    let hinst = GetModuleHandleW(std::ptr::null());
    let class: Vec<u16> = "AITR_SHOT_SELECT\0".encode_utf16().collect();
    let wc = WNDCLASSW {
        style: 0,
        lpfnWndProc: Some(select_wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: std::ptr::null_mut(),
        hCursor: std::ptr::null_mut(),
        hbrBackground: std::ptr::null_mut(),
        lpszMenuName: std::ptr::null(),
        lpszClassName: class.as_ptr(),
    };
    RegisterClassW(&wc); // ERROR_CLASS_ALREADY_EXISTS on repeats is fine

    *SEL_START.lock().unwrap() = None;
    *SEL_CUR.lock().unwrap() = None;
    *SEL_RESULT.lock().unwrap() = None;
    *SEL_DIRTY.lock().unwrap() = None;
    GRAB.store(grab as *const Grab as *mut core::ffi::c_void, Ordering::SeqCst);

    let title: Vec<u16> = "AI Translate — выберите область\0".encode_utf16().collect();
    let hwnd = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
        class.as_ptr(),
        title.as_ptr(),
        WS_POPUP,
        grab.vx,
        grab.vy,
        grab.w,
        grab.h,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        hinst,
        std::ptr::null(),
    );
    if hwnd.is_null() {
        GRAB.store(std::ptr::null_mut(), Ordering::SeqCst);
        return None;
    }

    ShowWindow(hwnd, SW_SHOW);
    SetForegroundWindow(hwnd);
    SetFocus(hwnd);

    let mut msg: MSG = std::mem::zeroed();
    while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }

    GRAB.store(std::ptr::null_mut(), Ordering::SeqCst);
    let rect = SEL_RESULT.lock().unwrap().take();
    rect.map(|rc| RectI {
        x: grab.vx + rc.left,
        y: grab.vy + rc.top,
        w: rc.right - rc.left,
        h: rc.bottom - rc.top,
    })
}

unsafe extern "system" fn select_wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            paint_selection(hdc, &ps.rcPaint);
            EndPaint(hwnd, &ps);
            0
        }
        WM_SETCURSOR => {
            SetCursor(LoadCursorW(std::ptr::null_mut(), IDC_CROSS));
            1
        }
        WM_LBUTTONDOWN => {
            let (x, y) = lparam_point(l);
            *SEL_START.lock().unwrap() = Some((x, y));
            *SEL_CUR.lock().unwrap() = Some((x, y));
            *SEL_DIRTY.lock().unwrap() = None;
            SetCapture(hwnd);
            0
        }
        WM_MOUSEMOVE => {
            let start = *SEL_START.lock().unwrap();
            if let Some((sx, sy)) = start {
                let (x, y) = lparam_point(l);
                *SEL_CUR.lock().unwrap() = Some((x, y));
                let rc = clamp_rect(normalize_rect(sx, sy, x, y));
                let footprint = union_rect(rc, label_box(&rc));
                let prev = SEL_DIRTY.lock().unwrap().replace(footprint);
                let dirty = match prev {
                    Some(p) => union_rect(p, footprint),
                    None => footprint,
                };
                crate::input::debug_log(&format!(
                    "sel move rc={},{},{},{} dirty={},{},{},{}",
                    rc.left, rc.top, rc.right, rc.bottom,
                    dirty.left, dirty.top, dirty.right, dirty.bottom
                ));
                InvalidateRect(hwnd, &dirty, 0);
            }
            0
        }
        WM_LBUTTONUP => {
            let started = SEL_START.lock().unwrap().take();
            if let Some((sx, sy)) = started {
                ReleaseCapture();
                let (x, y) = lparam_point(l);
                *SEL_CUR.lock().unwrap() = None;
                let rc = clamp_rect(normalize_rect(sx, sy, x, y));
                // A click that twitches a few pixels must not turn into an
                // accidental 8x8 translation card + API call.
                if rc.right - rc.left >= 8 && rc.bottom - rc.top >= 8 {
                    *SEL_RESULT.lock().unwrap() = Some(rc);
                    DestroyWindow(hwnd);
                } else {
                    // Accidental click without a drag: wipe the aborted rect
                    // and let the user try again.
                    if let Some(d) = SEL_DIRTY.lock().unwrap().take() {
                        InvalidateRect(hwnd, &d, 0);
                    }
                }
            }
            0
        }
        WM_RBUTTONUP => {
            DestroyWindow(hwnd);
            0
        }
        WM_KEYDOWN => {
            if w as u16 == VK_ESCAPE {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}

/// Repaints the update band that BeginPaint handed over: the dimmed base, the
/// bright hole with its border and the size label are all composed OFF-SCREEN
/// into a scratch buffer first, then pushed to the window with a single blit.
/// Two wins over direct painting: a drag only touches a band of pixels per
/// mouse move instead of the whole virtual screen (the hole stays glued to
/// the cursor), and nothing half-drawn is ever visible (no flicker strips).
unsafe fn paint_selection(hdc: HDC, update: &RECT) {
    let gptr = GRAB.load(Ordering::SeqCst);
    if gptr.is_null() {
        return;
    }
    let g = &*(gptr as *const Grab);

    let ux = update.left.max(0);
    let uy = update.top.max(0);
    let uw = (update.right - ux).min(g.w - ux);
    let uh = (update.bottom - uy).min(g.h - uy);
    if uw <= 0 || uh <= 0 {
        return;
    }

    let start = *SEL_START.lock().unwrap();
    let cur = *SEL_CUR.lock().unwrap();

    // Compose the update band off-screen: dim base, then the bright hole with
    // its border and the size label. One blit to the window at the end means
    // no intermediate state is ever visible — no flicker, no ghost strips.
    BitBlt(g.scratch.dc, ux, uy, uw, uh, g.dim.dc, ux, uy, SRCCOPY);

    if let (Some((sx, sy)), Some((cx, cy))) = (start, cur) {
        let rc = clamp_rect(normalize_rect(sx, sy, cx, cy));
        if rc.right > rc.left && rc.bottom > rc.top {
            // The selected area shows the bright original: classic hole.
            BitBlt(
                g.scratch.dc,
                rc.left,
                rc.top,
                rc.right - rc.left,
                rc.bottom - rc.top,
                g.bright.dc,
                rc.left,
                rc.top,
                SRCCOPY,
            );
            let brush = CreateSolidBrush(rgb(110, 200, 255));
            FrameRect(g.scratch.dc, &rc, brush);
            DeleteObject(brush);
            draw_size_label(g.scratch.dc, &rc);
        }
    }

    // Single visible update per frame.
    BitBlt(hdc, ux, uy, uw, uh, g.scratch.dc, ux, uy, SRCCOPY);
}

fn union_rect(a: RECT, b: RECT) -> RECT {
    RECT {
        left: a.left.min(b.left),
        top: a.top.min(b.top),
        right: a.right.max(b.right),
        bottom: a.bottom.max(b.bottom),
    }
}

/// Where the "W × H" pill sits for a given selection: above the rect, or just
/// inside its top-left corner when the rect touches the top edge.
fn label_box(rc: &RECT) -> RECT {
    let scale = ui_scale();
    let px = (14.0 * scale).round() as i32;
    let box_h = px + (8.0 * scale) as i32;
    let box_w = (110.0 * scale) as i32;
    if rc.top > box_h + 4 {
        RECT {
            left: rc.left,
            top: rc.top - box_h - 2,
            right: rc.left + box_w,
            bottom: rc.top - 2,
        }
    } else {
        RECT {
            left: rc.left + 2,
            top: rc.top + 2,
            right: rc.left + box_w + 2,
            bottom: rc.top + box_h + 2,
        }
    }
}

unsafe fn draw_size_label(hdc: HDC, rc: &RECT) {
    let scale = ui_scale();
    let px = (14.0 * scale).round() as i32;
    let label = format!("{} × {}", rc.right - rc.left, rc.bottom - rc.top);
    let wide: Vec<u16> = label.encode_utf16().collect();

    let font = ui_font(px);
    let old = SelectObject(hdc, font);
    SetBkMode(hdc, TRANSPARENT as i32);
    SetTextColor(hdc, rgb(255, 255, 255));

    let label_rect = label_box(rc);
    let bg = CreateSolidBrush(rgb(18, 18, 22));
    FillRect(hdc, &label_rect, bg);
    DeleteObject(bg);

    let mut text_rect = label_rect;
    DrawTextW(
        hdc,
        wide.as_ptr(),
        wide.len() as i32,
        &mut text_rect,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
    SelectObject(hdc, old);
    DeleteObject(font);
}

fn lparam_point(l: LPARAM) -> (i32, i32) {
    let v = l as u32;
    let x = (v & 0xFFFF) as u16 as i16 as i32;
    let y = ((v >> 16) & 0xFFFF) as u16 as i16 as i32;
    (x, y)
}

fn normalize_rect(x0: i32, y0: i32, x1: i32, y1: i32) -> RECT {
    RECT {
        left: x0.min(x1),
        top: y0.min(y1),
        right: x0.max(x1),
        bottom: y0.max(y1),
    }
}

fn clamp_rect(rc: RECT) -> RECT {
    let gptr = GRAB.load(Ordering::SeqCst);
    if gptr.is_null() {
        return rc;
    }
    let g = unsafe { &*(gptr as *const Grab) };
    RECT {
        left: rc.left.clamp(0, g.w),
        top: rc.top.clamp(0, g.h),
        right: rc.right.clamp(0, g.w),
        bottom: rc.bottom.clamp(0, g.h),
    }
}

// ---------------------------------------------------------------------------
// Crop + JPEG encode
// ---------------------------------------------------------------------------
//
// Screenshots used to go up as PNG; a dense 1200x800 screen is ~1.1 MB, and the
// upload dominated the round trip. JPEG at q78 plus a 1600 px cap keeps UI text
// readable while cutting both encode time and upload size.

unsafe fn region_jpeg(g: &Grab, region: &RectI) -> Result<Vec<u8>, String> {
    let lx = (region.x - g.vx).clamp(0, g.w - 1);
    let ly = (region.y - g.vy).clamp(0, g.h - 1);
    let rw = region.w.min(g.w - lx).max(1);
    let rh = region.h.min(g.h - ly).max(1);

    let max_side = max_shot_side();
    let (out_w, out_h) = if rw > max_side || rh > max_side {
        let factor = max_side as f32 / rw.max(rh) as f32;
        (
            ((rw as f32 * factor).round() as i32).max(8),
            ((rh as f32 * factor).round() as i32).max(8),
        )
    } else {
        (rw, rh)
    };

    if (out_w, out_h) == (rw, rh) {
        let stride = (g.w * 4) as usize;
        let rgb = extract_rgb(
            g.bright.bits,
            stride,
            lx as usize,
            ly as usize,
            rw as usize,
            rh as usize,
        );
        encode_jpeg(rw as u32, rh as u32, &rgb)
    } else {
        // GDI HALFTONE beats any hand-rolled scaler here and keeps text sharp.
        let tmp = make_dib(g.bright.dc, out_w, out_h)?;
        SetStretchBltMode(tmp.dc, HALFTONE);
        if StretchBlt(tmp.dc, 0, 0, out_w, out_h, g.bright.dc, lx, ly, rw, rh, SRCCOPY) == 0 {
            return Err("StretchBlt failed".to_string());
        }
        let stride = (out_w * 4) as usize;
        let rgb = extract_rgb(
            tmp.bits,
            stride,
            0,
            0,
            out_w as usize,
            out_h as usize,
        );
        encode_jpeg(out_w as u32, out_h as u32, &rgb)
    }
}

/// BGRA (or RGBX) rows -> tightly packed RGB for the JPEG encoder.
fn extract_rgb(
    ptr: *const u8,
    stride: usize,
    x0: usize,
    y0: usize,
    w: usize,
    h: usize,
) -> Vec<u8> {
    // Preallocate and write straight into the slice: no per-channel push and
    // no capacity check on every pixel of a multi-megapixel crop.
    let mut rgb = vec![0u8; w * h * 3];
    unsafe {
        for row in 0..h {
            let row_ptr = ptr.add((y0 + row) * stride + x0 * 4);
            let src = std::slice::from_raw_parts(row_ptr, w * 4);
            let dst = &mut rgb[row * w * 3..(row + 1) * w * 3];
            for (i, px) in src.chunks_exact(4).enumerate() {
                let o = i * 3;
                dst[o] = px[2];
                dst[o + 1] = px[1];
                dst[o + 2] = px[0];
            }
        }
    }
    rgb
}

/// q78 keeps UI text crisp while cutting the payload ~10x versus PNG.
fn encode_jpeg(w: u32, h: u32, rgb: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let encoder = jpeg_encoder::Encoder::new(&mut out, jpeg_quality());
    encoder
        .encode(rgb, w as u16, h as u16, jpeg_encoder::ColorType::Rgb)
        .map_err(|e| format!("JPEG encode: {}", e))?;
    Ok(out)
}

// ---------------------------------------------------------------------------
// Result popup (stays until LMB/RMB anywhere)
// ---------------------------------------------------------------------------

/// Alt+E result: the translation comes up as the same persistent topmost card
/// the screenshot pipeline uses, anchored at the mouse cursor, instead of being
/// pasted into the focused field. Blocks the calling thread until the card is
/// dismissed (LMB/RMB click or Esc).
pub fn show_translation_card(text: String) {
    unsafe {
        close_popup();
        let mut pt: POINT = std::mem::zeroed();
        GetCursorPos(&mut pt);
        show_popup(
            text,
            RectI {
                x: pt.x - 80,
                y: pt.y - 10,
                w: 160,
                h: 20,
            },
        );
    }
}

unsafe fn show_popup(text: String, anchor: RectI) {
    let scale = ui_scale();
    let pad = (14.0 * scale).round() as i32;
    let font_px = (18.0 * scale).round() as i32;
    let hint_px = (12.0 * scale).round() as i32;
    let max_text_w = (620.0 * scale).round() as i32;
    let gap = (8.0 * scale).round() as i32;

    // Measure the wrapped text height; the window is sized to fit, capped at
    // 82% of the work area, and anything longer becomes scrollable.
    let screen = GetDC(std::ptr::null_mut());
    if screen.is_null() {
        return;
    }
    let font = ui_font_for(font_px, &text);
    let old = SelectObject(screen, font);
    let wide: Vec<u16> = text.encode_utf16().collect();
    let mut measure = RECT {
        left: 0,
        top: 0,
        right: max_text_w,
        bottom: 0,
    };
    DrawTextW(
        screen,
        wide.as_ptr(),
        wide.len() as i32,
        &mut measure,
        DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX,
    );
    SelectObject(screen, old);
    DeleteObject(font);
    ReleaseDC(std::ptr::null_mut(), screen);

    let text_w = measure.right.clamp((140.0 * scale) as i32, max_text_w);
    let text_h = measure.bottom.max(font_px + 4);
    let hint_line = hint_px + (10.0 * scale).round() as i32;

    let mut mi: MONITORINFO = std::mem::zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    let anchor_rect = RECT {
        left: anchor.x,
        top: anchor.y,
        right: anchor.x + anchor.w.max(1),
        bottom: anchor.y + anchor.h.max(1),
    };
    let monitor = MonitorFromRect(&anchor_rect, MONITOR_DEFAULTTONEAREST);
    let (wl, wt, wr, wb) = if !monitor.is_null() && GetMonitorInfoW(monitor, &mut mi) != 0 {
        (mi.rcWork.left, mi.rcWork.top, mi.rcWork.right, mi.rcWork.bottom)
    } else {
        (
            0,
            0,
            GetSystemMetrics(SM_CXSCREEN),
            GetSystemMetrics(SM_CYSCREEN),
        )
    };

    let win_w = (text_w + pad * 2)
        .min(wr - wl - gap * 2)
        .max((180.0 * scale) as i32);
    let mut win_h = pad * 2 + text_h + hint_line;
    let max_win_h = ((wb - wt) as f32 * 0.82) as i32;
    if win_h > max_win_h {
        win_h = max_win_h;
    }
    let visible_text_h = (win_h - pad * 2 - hint_line).max(1);
    let max_scroll = (text_h - visible_text_h).max(0);

    // Prefer under the selection; flip above, then clamp into the work area.
    let mut x = anchor.x;
    let mut y = anchor.y + anchor.h + gap;
    if y + win_h > wb - gap {
        y = anchor.y - gap - win_h;
    }
    if y < wt + gap {
        y = wt + gap;
    }
    if x + win_w > wr - gap {
        x = wr - gap - win_w;
    }
    if x < wl + gap {
        x = wl + gap;
    }

    *POPUP_TEXT.lock().unwrap() = text.clone();
    // The card is read-only; drop the translation on the clipboard so a plain
    // Ctrl+V still pastes it wherever the user was typing.
    if crate::clipboard::set_text(&text).is_err() {
        crate::input::debug_log("popup: clipboard set failed");
    }
    POPUP_SCROLL.store(0, Ordering::SeqCst);
    POPUP_TEXT_H.store(text_h, Ordering::SeqCst);
    POPUP_MAX_SCROLL.store(max_scroll, Ordering::SeqCst);

    let hinst = GetModuleHandleW(std::ptr::null());
    let class: Vec<u16> = "AITR_SHOT_POPUP\0".encode_utf16().collect();
    let wc = WNDCLASSW {
        style: 0,
        lpfnWndProc: Some(popup_wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: std::ptr::null_mut(),
        hCursor: std::ptr::null_mut(),
        hbrBackground: std::ptr::null_mut(),
        lpszMenuName: std::ptr::null(),
        lpszClassName: class.as_ptr(),
    };
    RegisterClassW(&wc);

    let title: Vec<u16> = "AI Translate\0".encode_utf16().collect();
    let hwnd = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        class.as_ptr(),
        title.as_ptr(),
        WS_POPUP,
        x,
        y,
        win_w,
        win_h,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        hinst,
        std::ptr::null(),
    );
    if hwnd.is_null() {
        return;
    }
    POPUP_HWND.store(hwnd, Ordering::SeqCst);
    *POPUP_RECT.lock().unwrap() = Some(RECT {
        left: x,
        top: y,
        right: x + win_w,
        bottom: y + win_h,
    });

    let hook = if STICKY_CARD.load(Ordering::SeqCst) {
        std::ptr::null_mut()
    } else {
        SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook_proc), hinst, 0)
    };
    if !hook.is_null() {
        MOUSE_HOOK.store(hook, Ordering::SeqCst);
    }

    ShowWindow(hwnd, SW_SHOW);
    crate::input::debug_log(&format!(
        "popup shown hwnd={} hook={} {}x{} at {},{} max_scroll={}",
        hwnd as isize,
        !hook.is_null(),
        win_w,
        win_h,
        x,
        y,
        max_scroll
    ));

    let mut msg: MSG = std::mem::zeroed();
    while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
}

unsafe extern "system" fn popup_wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            paint_popup(hwnd, hdc);
            EndPaint(hwnd, &ps);
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((w as u32 >> 16) & 0xFFFF) as u16 as i16 as i32;
            let step = (ui_scale() * 48.0) as i32;
            let max_scroll = POPUP_MAX_SCROLL.load(Ordering::SeqCst);
            let mut scroll = POPUP_SCROLL.load(Ordering::SeqCst);
            scroll -= delta / 120 * step;
            let scroll = scroll.clamp(0, max_scroll);
            POPUP_SCROLL.store(scroll, Ordering::SeqCst);
            crate::input::debug_log(&format!(
                "popup wheel delta={} scroll={} max={}",
                delta, scroll, max_scroll
            ));
            InvalidateRect(hwnd, std::ptr::null(), 0);
            0
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            let hook = MOUSE_HOOK.swap(std::ptr::null_mut(), Ordering::SeqCst);
            if !hook.is_null() {
                UnhookWindowsHookEx(hook);
            }
            DROP_NEXT_UP.store(false, Ordering::SeqCst);
            POPUP_HWND.store(std::ptr::null_mut(), Ordering::SeqCst);
            *POPUP_RECT.lock().unwrap() = None;
            crate::input::debug_log("popup closed");
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}

unsafe fn paint_popup(hwnd: HWND, hdc: HDC) {
    let mut client: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut client);

    let scale = ui_scale();
    let pad = (14.0 * scale).round() as i32;
    let font_px = (18.0 * scale).round() as i32;
    let hint_px = (12.0 * scale).round() as i32;
    let hint_line = hint_px + (10.0 * scale).round() as i32;

    let bg = CreateSolidBrush(rgb(24, 24, 29));
    FillRect(hdc, &client, bg);
    DeleteObject(bg);
    let border = CreateSolidBrush(rgb(72, 74, 88));
    FrameRect(hdc, &client, border);
    DeleteObject(border);

    let scroll = POPUP_SCROLL.load(Ordering::SeqCst);
    let text_h = POPUP_TEXT_H.load(Ordering::SeqCst).max(1);
    let max_scroll = POPUP_MAX_SCROLL.load(Ordering::SeqCst);
    let visible_h = (client.bottom - pad * 2 - hint_line).max(1);

    // Translation body; DrawTextW clips it to the visible band while scroll
    // moves the top edge.
    let text = POPUP_TEXT.lock().unwrap().clone();
    let wide: Vec<u16> = text.encode_utf16().collect();
    let font = ui_font_for(font_px, &text);
    let old = SelectObject(hdc, font);
    SetBkMode(hdc, TRANSPARENT as i32);
    SetTextColor(hdc, rgb(238, 239, 246));
    let mut text_rect = RECT {
        left: pad,
        top: pad - scroll,
        right: (client.right - pad).max(pad + 1),
        bottom: pad + visible_h,
    };
    DrawTextW(
        hdc,
        wide.as_ptr(),
        wide.len() as i32,
        &mut text_rect,
        DT_WORDBREAK | DT_NOPREFIX,
    );
    SelectObject(hdc, old);
    DeleteObject(font);

    // Close hint at the bottom.
    let hint = if max_scroll > 0 {
        "ЛКМ / ПКМ — закрыть · колесо — листать"
    } else {
        "ЛКМ / ПКМ — закрыть"
    };
    let hint_wide: Vec<u16> = hint.encode_utf16().collect();
    let hint_font = ui_font(hint_px);
    let old_hint = SelectObject(hdc, hint_font);
    SetTextColor(hdc, rgb(140, 142, 156));
    let mut hint_rect = RECT {
        left: pad,
        top: client.bottom - pad - hint_px,
        right: (client.right - pad).max(pad + 1),
        bottom: client.bottom - pad,
    };
    DrawTextW(
        hdc,
        hint_wide.as_ptr(),
        hint_wide.len() as i32,
        &mut hint_rect,
        DT_RIGHT | DT_SINGLELINE | DT_NOPREFIX,
    );
    SelectObject(hdc, old_hint);
    DeleteObject(hint_font);

    // Scroll position indicator.
    if max_scroll > 0 {
        let track_top = pad;
        let track_h = (client.bottom - pad - hint_line - track_top).max(1);
        let ratio = visible_h as f32 / text_h as f32;
        let thumb_h = (((track_h as f32) * ratio).max(24.0 * scale) as i32)
            .min(track_h)
            .max(4);
        let travel = (track_h - thumb_h).max(0);
        let pos = if max_scroll > 0 {
            (scroll as f32 / max_scroll as f32 * travel as f32) as i32
        } else {
            0
        };
        let bar_w = ((3.0 * scale) as i32).max(2);
        let thumb = RECT {
            left: client.right - pad + (2.0 * scale) as i32 - bar_w,
            top: track_top + pos,
            right: client.right - pad + (2.0 * scale) as i32,
            bottom: track_top + pos + thumb_h,
        };
        let bar = CreateSolidBrush(rgb(96, 98, 112));
        FillRect(hdc, &thumb, bar);
        DeleteObject(bar);
    }
}

unsafe extern "system" fn mouse_hook_proc(code: i32, w_param: WPARAM, l_param: LPARAM) -> LRESULT {
    if code >= 0 {
        let msg = w_param as u32;
        match msg {
            WM_LBUTTONDOWN | WM_RBUTTONDOWN => {
                // Dismiss and eat the press: reading is over, and nothing
                // under the cursor should react to the dismissing click.
                DROP_NEXT_UP.store(true, Ordering::SeqCst);
                close_popup();
                return 1;
            }
            WM_LBUTTONUP | WM_RBUTTONUP => {
                if DROP_NEXT_UP.swap(false, Ordering::SeqCst) {
                    return 1;
                }
            }
            WM_MOUSEWHEEL => {
                let info = &*(l_param as *const MSLLHOOKSTRUCT);
                let inside = {
                    let guard = POPUP_RECT.lock().unwrap();
                    match *guard {
                        Some(r) => {
                            info.pt.x >= r.left
                                && info.pt.x < r.right
                                && info.pt.y >= r.top
                                && info.pt.y < r.bottom
                        }
                        None => false,
                    }
                };
                if inside {
                    let hwnd = POPUP_HWND.load(Ordering::SeqCst);
                    if !hwnd.is_null() {
                        // Re-route the wheel to the popup so it scrolls even
                        // though the window never takes focus.
                        let delta = ((info.mouseData >> 16) & 0xFFFF) as u16 as i16 as i32;
                        let packed = ((delta as u16 as usize) << 16) as WPARAM;
                        PostMessageW(hwnd, WM_MOUSEWHEEL, packed, 0);
                        return 1;
                    }
                }
            }
            _ => {}
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, w_param, l_param)
}

// ---------------------------------------------------------------------------
// Small UI helpers
// ---------------------------------------------------------------------------

fn ui_scale() -> f32 {
    unsafe {
        let dc = GetDC(std::ptr::null_mut());
        if dc.is_null() {
            return 1.0;
        }
        let dpi = GetDeviceCaps(dc, LOGPIXELSY as i32) as f32;
        ReleaseDC(std::ptr::null_mut(), dc);
        (dpi / 96.0).clamp(1.0, 3.0)
    }
}

/// GDI does no automatic font fallback: a glyph missing from the selected face
/// renders as a tofu box. The card picks its face from the first non-Latin
/// script in the text so CJK, Hangul, Thai and Devanagari translations render.
fn font_face_for(text: &str) -> Vec<u16> {
    let face = text.chars().find_map(|ch| {
        let cp = ch as u32;
        if (0x3040..=0x30FF).contains(&cp)      // hiragana / katakana
            || (0x3400..=0x4DBF).contains(&cp)  // CJK extension A
            || (0x4E00..=0x9FFF).contains(&cp)  // CJK unified ideographs
            || (0xF900..=0xFAFF).contains(&cp)  // compatibility ideographs
            || (0xFF66..=0xFF9D).contains(&cp)  // halfwidth katakana
        {
            Some("Microsoft YaHei UI")
        } else if (0xAC00..=0xD7AF).contains(&cp) {
            Some("Malgun Gothic")
        } else if (0x0E00..=0x0E7F).contains(&cp) {
            Some("Leelawadee UI")
        } else if (0x0900..=0x097F).contains(&cp) {
            Some("Nirmala UI")
        } else {
            None
        }
    });
    // "Segoe UI" also covers Cyrillic, Greek, Hebrew, Arabic and Persian;
    // Vietnamese arrives with the Latin diacritics above.
    let face = face.unwrap_or("Segoe UI");
    face.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn create_ui_font(px: i32, face: &[u16]) -> HFONT {
    CreateFontW(
        -px,
        0,
        0,
        0,
        FW_NORMAL as i32,
        0,
        0,
        0,
        DEFAULT_CHARSET as u32,
        OUT_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32,
        CLEARTYPE_QUALITY as u32,
        (DEFAULT_PITCH as u32) | (FF_DONTCARE as u32),
        face.as_ptr(),
    )
}

unsafe fn ui_font(px: i32) -> HFONT {
    let face: Vec<u16> = "Segoe UI\0".encode_utf16().collect();
    create_ui_font(px, &face)
}

unsafe fn ui_font_for(px: i32, text: &str) -> HFONT {
    let face = font_face_for(text);
    create_ui_font(px, &face)
}

fn rgb(r: u8, g: u8, b: u8) -> u32 {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

// ---------------------------------------------------------------------------
// Self-test (env: AI_TRANSLATE_SHOT_TEST=1)
// Grabs the center of the screen, saves the JPEG to %TEMP%, runs the real
// vision call and writes the result to %TEMP%\ai-translate-shot-test.txt.
// AI_TRANSLATE_SHOT_SIZE=WxH overrides the crop for latency checks.
// ---------------------------------------------------------------------------

pub fn run_shot_selftest(api_key: String, system_prompt: String) {
    thread::spawn(move || {
        let out_dir = std::env::temp_dir();
        let jpg_path = out_dir.join("ai-translate-shot-test.jpg");
        let txt_path = out_dir.join("ai-translate-shot-test.txt");
        let mut report = String::new();

        let mut want_w = 1200;
        let mut want_h = 800;
        if let Some(spec) = std::env::var_os("AI_TRANSLATE_SHOT_SIZE") {
            let spec = spec.to_string_lossy().to_string();
            let mut it = spec.split('x');
            if let (Some(w), Some(h)) = (it.next(), it.next()) {
                if let (Ok(w), Ok(h)) = (w.trim().parse::<i32>(), h.trim().parse::<i32>()) {
                    want_w = w.clamp(64, 4000);
                    want_h = h.clamp(64, 4000);
                }
            }
        }

        match unsafe { grab_screen() } {
            Ok(g) => {
                let rw = g.w.min(want_w);
                let rh = g.h.min(want_h);
                let region = RectI {
                    x: g.vx + (g.w - rw) / 2,
                    y: g.vy + (g.h - rh) / 2,
                    w: rw,
                    h: rh,
                };
                match unsafe { region_jpeg(&g, &region) } {
                    Ok(jpeg) => {
                        report.push_str(&format!(
                            "jpeg_bytes={} region={}x{}\n",
                            jpeg.len(),
                            rw,
                            rh
                        ));
                        let _ = std::fs::write(&jpg_path, &jpeg);
                        let t0 = std::time::Instant::now();
                        match crate::api::call_gemini_vision(&api_key, &system_prompt, &jpeg) {
                            Ok(text) => report.push_str(&format!(
                                "api_ms={}\ntranslated:\n{}\n",
                                t0.elapsed().as_millis(),
                                text
                            )),
                            Err(e) => report.push_str(&format!(
                                "api_ms={} api_error: {}\n",
                                t0.elapsed().as_millis(),
                                e
                            )),
                        }
                    }
                    Err(e) => report.push_str(&format!("encode_error: {}\n", e)),
                }
            }
            Err(e) => report.push_str(&format!("capture_error: {}\n", e)),
        }

        let _ = std::fs::write(&txt_path, &report);
        crate::input::debug_log(&format!(
            "shot selftest: {}",
            report.replace('\n', " | ")
        ));
    });
}

/// Env: AI_TRANSLATE_POPUP_TEST=1. Shows three cards back to back so every
/// close and scroll path can be exercised deterministically:
/// #1 ends on any LMB/RMB press anywhere, #2 ends on Esc, #3 drives the wheel
/// itself (posts WM_MOUSEWHEEL the way the mouse hook does when the cursor is
/// over the card) and then closes itself. Breadcrumbs land in the debug log.
pub fn run_popup_selftest() {
    thread::spawn(|| {
        let center_x = unsafe { GetSystemMetrics(SM_CXSCREEN) } / 2 - 250;
        let center_y = unsafe { GetSystemMetrics(SM_CYSCREEN) } / 2 - 150;

        let first = "Тест: карточка перевода.\nЛюбой клик ЛКМ или ПКМ закрывает её, \
                     а сам клик не проходит дальше."
            .to_string();
        crate::input::debug_log("popup selftest #1 open");
        unsafe { show_popup(first, RectI { x: center_x, y: center_y, w: 480, h: 300 }) };
        crate::input::debug_log("popup selftest #1 returned (closed)");
        thread::sleep(Duration::from_millis(700));

        let long = "Тест длинного текста: колесо мыши должно листать эту карточку, \
                    а Esc — закрывать. Это предложение повторяется, чтобы набрать высоту. \
                    Проверка прокрутки, проверка прокрутки, проверка прокрутки. \
                    Ещё строка для верности, ещё строка для верности, ещё строка для верности. \
                    И ещё немного текста, чтобы появилась полоса прокрутки справа. ";
        let long = long.repeat(6).replace("Esc", "Эскейп");
        crate::input::debug_log("popup selftest #2 open");
        unsafe { show_popup(long, RectI { x: center_x, y: center_y + 350, w: 480, h: 300 }) };
        crate::input::debug_log("popup selftest #2 returned (closed)");
        thread::sleep(Duration::from_millis(700));

        // Phase 3: wheel, driven from inside. The watcher thread waits for the
        // card, posts three wheel-downs the same way the mouse hook does, then
        // logs the scroll offset the window ended up with and closes the card.
        let wheel_long = "Каталог прокрутки: строка 01. Строка 02. Строка 03. Строка 04. \
                          Строка 05. Строка 06. Строка 07. Строка 08. Строка 09. Строка 10. \
                          Строка 11. Строка 12. Строка 13. Строка 14. Строка 15. Строка 16. \
                          Строка 17. Строка 18. Строка 19. Строка 20. Строка 21. Строка 22. "
            .repeat(14);
        let watcher = thread::spawn(|| {
            for _ in 0..200 {
                let hwnd = POPUP_HWND.load(Ordering::SeqCst);
                if !hwnd.is_null() {
                    thread::sleep(Duration::from_millis(150));
                    let packed = ((0xFF88u32) << 16) as WPARAM; // wheel down, -120 in the high word
                    for _ in 0..3 {
                        unsafe { PostMessageW(hwnd, WM_MOUSEWHEEL, packed, 0) };
                        thread::sleep(Duration::from_millis(60));
                    }
                    thread::sleep(Duration::from_millis(150));
                    crate::input::debug_log(&format!(
                        "popup selftest wheel scroll={}",
                        POPUP_SCROLL.load(Ordering::SeqCst)
                    ));
                    close_popup();
                    return;
                }
                thread::sleep(Duration::from_millis(20));
            }
        });
        crate::input::debug_log("popup selftest #3 open");
        unsafe { show_popup(wheel_long, RectI { x: center_x, y: center_y - 350, w: 480, h: 300 }) };
        let _ = watcher.join();
        crate::input::debug_log("popup selftest #3 returned (closed)");
    });
}
