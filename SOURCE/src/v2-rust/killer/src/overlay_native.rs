#![allow(unsafe_code)] // Win32 calls; every unsafe block is confined to `native` and works on handles this module owns
//! `overlay_*`: a transparent, always-on-top, click-through window a script can draw on.
//!
//! Made for heads-up UIs such as an on-screen keyboard: the window never takes focus (keystrokes keep going to
//! the application underneath) and mouse events pass through it. Pixels have per-pixel alpha.
//!
//! ```text
//! overlay_open(x, y, w, h)                  create (or replace) the overlay, returns true
//! overlay_clear()                           make every pixel fully transparent
//! overlay_snapshot()                        remember what is drawn now (for a static layer drawn once)
//! overlay_restore()                         bring the remembered drawing back, then draw the moving parts on top
//! overlay_rect(x, y, w, h, color, radius)   filled (rounded) rectangle; color is 0xAARRGGBB, radius optional
//! overlay_text(x, y, w, h, text, size, color)   text centred in the box (Windows only; a no-op elsewhere)
//! overlay_present()                         show what was drawn and pump window messages; false once closed
//! overlay_move(x, y)                        move the window on the screen
//! overlay_pixel(x, y)                       read a pixel back as 0xAARRGGBB (straight alpha)
//! overlay_size()                            [w, h]
//! overlay_close()                           destroy the overlay
//! ```
//!
//! On Windows the window is real. Elsewhere, and whenever `KILLER_GUI_HEADLESS=1` is set, the drawing calls
//! still work on an in-memory canvas (so scripts and tests run) but nothing is shown. Opening a window needs the
//! process-spawn capability, like the other `gui_*` builtins.

use crate::error::VmError;
use crate::value::Value;
use std::cell::RefCell;

const NAMES: &[&str] = &[
    "overlay_open",
    "overlay_close",
    "overlay_clear",
    "overlay_snapshot",
    "overlay_restore",
    "overlay_rect",
    "overlay_text",
    "overlay_present",
    "overlay_move",
    "overlay_pixel",
    "overlay_size",
];

const MAX_DIM: i64 = 8192;

/// A rectangle on the canvas, in pixels.
#[derive(Clone, Copy)]
pub(crate) struct Area {
    pub(crate) x: i64,
    pub(crate) y: i64,
    pub(crate) w: i64,
    pub(crate) h: i64,
}

/// Premultiplied ARGB pixels, row by row from the top.
pub(crate) struct Canvas {
    pub(crate) w: usize,
    pub(crate) h: usize,
    pub(crate) px: Vec<u32>,
}

impl Canvas {
    pub(crate) fn new(w: usize, h: usize) -> Self {
        Canvas {
            w,
            h,
            px: vec![0; w * h],
        }
    }

    pub(crate) fn clear(&mut self) {
        self.px.iter_mut().for_each(|p| *p = 0);
    }

    /// Source-over blend of a straight-alpha `0xAARRGGBB` colour with extra coverage 0..=255.
    pub(crate) fn blend(&mut self, x: usize, y: usize, color: u32, cover: u32) {
        let a = ((color >> 24) & 255) * cover / 255;
        if a == 0 {
            return;
        }
        let sr = ((color >> 16) & 255) * a / 255;
        let sg = ((color >> 8) & 255) * a / 255;
        let sb = (color & 255) * a / 255;
        let d = self.px[y * self.w + x];
        let inv = 255 - a;
        let na = a + ((d >> 24) & 255) * inv / 255;
        let nr = sr + ((d >> 16) & 255) * inv / 255;
        let ng = sg + ((d >> 8) & 255) * inv / 255;
        let nb = sb + (d & 255) * inv / 255;
        self.px[y * self.w + x] = (na << 24) | (nr << 16) | (ng << 8) | nb;
    }

    pub(crate) fn rect(&mut self, x: i64, y: i64, w: i64, h: i64, color: u32, radius: f64) {
        if w <= 0 || h <= 0 {
            return;
        }
        let r = radius.max(0.0).min((w.min(h) as f64) / 2.0);
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + w).min(self.w as i64);
        let y1 = (y + h).min(self.h as i64);
        for py in y0..y1 {
            for px in x0..x1 {
                let cover = if r > 0.0 {
                    // distance outside the rounded corner circle, one pixel of anti-aliasing
                    let fx = (px - x) as f64 + 0.5;
                    let fy = (py - y) as f64 + 0.5;
                    let cx = fx.clamp(r, w as f64 - r);
                    let cy = fy.clamp(r, h as f64 - r);
                    let dist = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
                    ((r - dist + 0.5).clamp(0.0, 1.0) * 255.0) as u32
                } else {
                    255
                };
                self.blend(px as usize, py as usize, color, cover);
            }
        }
    }

    /// Straight-alpha `0xAARRGGBB` of a pixel; 0 outside the canvas.
    pub(crate) fn pixel(&self, x: i64, y: i64) -> u32 {
        if x < 0 || y < 0 || x >= self.w as i64 || y >= self.h as i64 {
            return 0;
        }
        let p = self.px[y as usize * self.w + x as usize];
        let a = (p >> 24) & 255;
        if a == 0 {
            return 0;
        }
        let un = |c: u32| (c * 255 / a).min(255);
        (a << 24) | (un((p >> 16) & 255) << 16) | (un((p >> 8) & 255) << 8) | un(p & 255)
    }
}

#[cfg(windows)]
mod native {
    use super::{Area, Canvas};
    use crate::win32_sys::{
        CreateWindowExW, DestroyWindow, DispatchMessageW, PeekMessageW, ShowWindow, TranslateMessage, HWND, MSG,
    };
    use std::ffi::c_void;

    type Hdc = *mut c_void;
    type GdiObject = *mut c_void;

    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }
    #[repr(C)]
    struct Size {
        cx: i32,
        cy: i32,
    }
    #[repr(C)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }
    #[repr(C)]
    struct BlendFunction {
        op: u8,
        flags: u8,
        alpha: u8,
        format: u8,
    }
    #[repr(C)]
    struct BitmapInfoHeader {
        size: u32,
        width: i32,
        height: i32,
        planes: u16,
        bit_count: u16,
        compression: u32,
        size_image: u32,
        x_ppm: i32,
        y_ppm: i32,
        clr_used: u32,
        clr_important: u32,
    }

    #[link(name = "user32")]
    extern "system" {
        fn UpdateLayeredWindow(
            hwnd: HWND,
            hdc_dst: Hdc,
            ppt_dst: *const Point,
            psize: *const Size,
            hdc_src: Hdc,
            ppt_src: *const Point,
            cr_key: u32,
            pblend: *const BlendFunction,
            flags: u32,
        ) -> i32;
        fn SetWindowPos(hwnd: HWND, after: HWND, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> i32;
        fn DrawTextW(Hdc: Hdc, text: *const u16, count: i32, rect: *mut Rect, format: u32) -> i32;
    }

    #[link(name = "gdi32")]
    extern "system" {
        fn CreateCompatibleDC(Hdc: Hdc) -> Hdc;
        fn CreateDIBSection(
            Hdc: Hdc,
            bmi: *const BitmapInfoHeader,
            usage: u32,
            bits: *mut *mut c_void,
            section: *mut c_void,
            offset: u32,
        ) -> GdiObject;
        fn SelectObject(Hdc: Hdc, obj: GdiObject) -> GdiObject;
        fn DeleteObject(obj: GdiObject) -> i32;
        fn DeleteDC(Hdc: Hdc) -> i32;
        fn CreateFontW(
            height: i32,
            width: i32,
            escapement: i32,
            orientation: i32,
            weight: i32,
            italic: u32,
            underline: u32,
            strikeout: u32,
            charset: u32,
            out_precision: u32,
            clip_precision: u32,
            quality: u32,
            pitch_family: u32,
            face: *const u16,
        ) -> GdiObject;
        fn SetBkMode(Hdc: Hdc, mode: i32) -> i32;
        fn SetTextColor(Hdc: Hdc, color: u32) -> u32;
        fn GdiFlush() -> i32;
    }

    const WS_POPUP: u32 = 0x8000_0000;
    const WS_EX_TOPMOST: u32 = 0x8;
    const WS_EX_TRANSPARENT: u32 = 0x20;
    const WS_EX_TOOLWINDOW: u32 = 0x80;
    const WS_EX_LAYERED: u32 = 0x8_0000;
    const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
    const SW_SHOWNOACTIVATE: i32 = 4;
    const ULW_ALPHA: u32 = 2;
    const PM_REMOVE: u32 = 1;
    const SWP_NOSIZE: u32 = 1;
    const SWP_NOZORDER: u32 = 4;
    const SWP_NOACTIVATE: u32 = 0x10;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// A 32-bit top-down DIB section selected into its own memory DC.
    struct Surface {
        dc: Hdc,
        bmp: GdiObject,
        old: GdiObject,
        bits: *mut u32,
    }

    impl Surface {
        unsafe fn new(w: usize, h: usize) -> Result<Surface, String> {
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            if dc.is_null() {
                return Err("CreateCompatibleDC failed".into());
            }
            let bmi = BitmapInfoHeader {
                size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                width: w as i32,
                height: -(h as i32),
                planes: 1,
                bit_count: 32,
                compression: 0,
                size_image: 0,
                x_ppm: 0,
                y_ppm: 0,
                clr_used: 0,
                clr_important: 0,
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bmp = CreateDIBSection(dc, &bmi, 0, &mut bits, std::ptr::null_mut(), 0);
            if bmp.is_null() || bits.is_null() {
                DeleteDC(dc);
                return Err("CreateDIBSection failed".into());
            }
            let old = SelectObject(dc, bmp);
            Ok(Surface {
                dc,
                bmp,
                old,
                bits: bits as *mut u32,
            })
        }
    }

    impl Drop for Surface {
        fn drop(&mut self) {
            unsafe {
                SelectObject(self.dc, self.old);
                DeleteObject(self.bmp);
                DeleteDC(self.dc);
            }
        }
    }

    /// Owns the window handle so every early return in `create` destroys it.
    struct Window(HWND);

    impl Drop for Window {
        fn drop(&mut self) {
            unsafe {
                DestroyWindow(self.0);
            }
        }
    }

    pub struct Native {
        window: Window,
        w: usize,
        h: usize,
        x: i32,
        y: i32,
        view: Surface,
        scratch: Surface,
        fonts: Vec<(i32, GdiObject)>,
        alive: bool,
    }

    impl Native {
        pub fn create(x: i32, y: i32, w: usize, h: usize) -> Result<Native, String> {
            unsafe {
                let class = wide("STATIC");
                let title = wide("killer overlay");
                let hwnd = CreateWindowExW(
                    WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
                    class.as_ptr(),
                    title.as_ptr(),
                    WS_POPUP,
                    x,
                    y,
                    w as i32,
                    h as i32,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
                if hwnd.is_null() {
                    return Err("CreateWindowExW failed".into());
                }
                let window = Window(hwnd);
                let view = Surface::new(w, h)?;
                let scratch = Surface::new(w, h)?;
                ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                Ok(Native {
                    window,
                    w,
                    h,
                    x,
                    y,
                    view,
                    scratch,
                    fonts: Vec::new(),
                    alive: true,
                })
            }
        }

        pub fn move_to(&mut self, x: i32, y: i32) {
            self.x = x;
            self.y = y;
            unsafe {
                SetWindowPos(
                    self.window.0,
                    std::ptr::null_mut(),
                    x,
                    y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }

        /// Copy the canvas into the window and process pending messages. False once the window is gone.
        pub fn present(&mut self, canvas: &Canvas) -> bool {
            unsafe {
                let mut msg = std::mem::zeroed::<MSG>();
                while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    if msg.message == 0x0012 {
                        self.alive = false;
                    }
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                std::ptr::copy_nonoverlapping(canvas.px.as_ptr(), self.view.bits, self.w * self.h);
                let dst = Point { x: self.x, y: self.y };
                let size = Size {
                    cx: self.w as i32,
                    cy: self.h as i32,
                };
                let src = Point { x: 0, y: 0 };
                let blend = BlendFunction {
                    op: 0,
                    flags: 0,
                    alpha: 255,
                    format: 1,
                };
                UpdateLayeredWindow(
                    self.window.0,
                    std::ptr::null_mut(),
                    &dst,
                    &size,
                    self.view.dc,
                    &src,
                    0,
                    &blend,
                    ULW_ALPHA,
                );
            }
            self.alive
        }

        fn font(&mut self, size: i32) -> GdiObject {
            if let Some((_, f)) = self.fonts.iter().find(|(s, _)| *s == size) {
                return *f;
            }
            let face = wide("Segoe UI");
            // quality 4 = ANTIALIASED_QUALITY (grey scale, so the colour channels are all the coverage)
            let f = unsafe { CreateFontW(-size, 0, 0, 0, 600, 0, 0, 0, 1, 0, 0, 4, 0, face.as_ptr()) };
            self.fonts.push((size, f));
            f
        }

        /// Render `text` centred in `area` with GDI and composite its coverage into the canvas.
        pub fn text(&mut self, canvas: &mut Canvas, area: Area, text: &str, size: i32, color: u32) {
            let x0 = area.x.max(0) as usize;
            let y0 = area.y.max(0) as usize;
            let x1 = ((area.x + area.w).min(self.w as i64)).max(0) as usize;
            let y1 = ((area.y + area.h).min(self.h as i64)).max(0) as usize;
            if x0 >= x1 || y0 >= y1 || text.is_empty() {
                return;
            }
            let font = self.font(size.clamp(4, 400));
            unsafe {
                for y in y0..y1 {
                    std::ptr::write_bytes(self.scratch.bits.add(y * self.w + x0), 0, x1 - x0);
                }
                let old = SelectObject(self.scratch.dc, font);
                SetBkMode(self.scratch.dc, 1);
                SetTextColor(self.scratch.dc, 0x00FF_FFFF);
                let w = wide(text);
                let mut rect = Rect {
                    left: x0 as i32,
                    top: y0 as i32,
                    right: x1 as i32,
                    bottom: y1 as i32,
                };
                DrawTextW(self.scratch.dc, w.as_ptr(), -1, &mut rect, 1 | 4 | 0x20 | 0x800);
                GdiFlush();
                SelectObject(self.scratch.dc, old);
                for y in y0..y1 {
                    for x in x0..x1 {
                        let cover = *self.scratch.bits.add(y * self.w + x) & 255;
                        if cover != 0 {
                            canvas.blend(x, y, color, cover);
                        }
                    }
                }
            }
        }
    }

    impl Drop for Native {
        fn drop(&mut self) {
            unsafe {
                for (_, f) in self.fonts.drain(..) {
                    DeleteObject(f);
                }
            }
        }
    }
}

#[cfg(not(windows))]
mod native {
    use super::{Area, Canvas};

    pub struct Native;

    impl Native {
        pub fn create(_: i32, _: i32, _: usize, _: usize) -> Result<Native, String> {
            Err("overlay windows are only available on Windows".into())
        }
        pub fn move_to(&mut self, _: i32, _: i32) {}
        pub fn present(&mut self, _: &Canvas) -> bool {
            true
        }
        pub fn text(&mut self, _: &mut Canvas, _: Area, _: &str, _: i32, _: u32) {}
    }
}

struct Overlay {
    canvas: Canvas,
    native: Option<native::Native>,
    /// A copy of the canvas taken by `overlay_snapshot`, so a static layer is drawn once and only the moving
    /// parts are redrawn each frame.
    snapshot: Option<Vec<u32>>,
}

thread_local! {
    static OVERLAY: RefCell<Option<Overlay>> = const { RefCell::new(None) };
}

fn err<T>(msg: impl Into<String>) -> Result<T, VmError> {
    Err(VmError::runtime_error(msg.into()))
}

fn num(args: &[Value], i: usize, what: &str) -> Result<f64, VmError> {
    match args.get(i) {
        Some(Value::Number(n)) => Ok(*n),
        Some(Value::Integer(n)) => Ok(*n as f64),
        _ => err(format!("{} must be a number", what)),
    }
}

fn int(args: &[Value], i: usize, what: &str) -> Result<i64, VmError> {
    let n = num(args, i, what)?;
    if !n.is_finite() || n.abs() > 1e9 {
        return err(format!("{} is out of range", what));
    }
    Ok(n.round() as i64)
}

fn color(args: &[Value], i: usize) -> Result<u32, VmError> {
    Ok(num(args, i, "color")? as i64 as u32)
}

/// The first four arguments as an x, y, width, height box.
fn area(args: &[Value]) -> Result<Area, VmError> {
    Ok(Area {
        x: int(args, 0, "x")?,
        y: int(args, 1, "y")?,
        w: int(args, 2, "width")?,
        h: int(args, 3, "height")?,
    })
}

fn headless() -> bool {
    !cfg!(windows) || std::env::var("KILLER_GUI_HEADLESS").map(|v| v == "1").unwrap_or(false)
}

fn with_overlay<R>(f: impl FnOnce(&mut Overlay) -> Result<R, VmError>) -> Result<R, VmError> {
    OVERLAY.with(|o| match o.borrow_mut().as_mut() {
        Some(ov) => f(ov),
        None => err("overlay: call overlay_open(x, y, w, h) first"),
    })
}

pub fn call(name: &str, args: &[Value]) -> Option<Result<Value, VmError>> {
    if !NAMES.contains(&name) {
        return None;
    }
    Some(dispatch(name, args))
}

fn dispatch(name: &str, args: &[Value]) -> Result<Value, VmError> {
    match name {
        "overlay_open" => {
            crate::security::require_process_spawn()?;
            let (x, y, w, h) = (
                int(args, 0, "x")?,
                int(args, 1, "y")?,
                int(args, 2, "width")?,
                int(args, 3, "height")?,
            );
            if !(1..=MAX_DIM).contains(&w) || !(1..=MAX_DIM).contains(&h) {
                return err(format!("overlay_open: width and height must be 1..{}", MAX_DIM));
            }
            let native = if headless() {
                None
            } else {
                Some(
                    native::Native::create(x as i32, y as i32, w as usize, h as usize)
                        .map_err(|e| VmError::runtime_error(format!("overlay_open: {}", e)))?,
                )
            };
            let canvas = Canvas::new(w as usize, h as usize);
            OVERLAY.with(|o| {
                *o.borrow_mut() = Some(Overlay {
                    canvas,
                    native,
                    snapshot: None,
                })
            });
            Ok(Value::Bool(true))
        }
        "overlay_close" => {
            let had = OVERLAY.with(|o| o.borrow_mut().take().is_some());
            Ok(Value::Bool(had))
        }
        "overlay_clear" => with_overlay(|ov| {
            ov.canvas.clear();
            Ok(Value::Null)
        }),
        "overlay_snapshot" => with_overlay(|ov| {
            match ov.snapshot.as_mut() {
                Some(saved) => saved.copy_from_slice(&ov.canvas.px),
                None => ov.snapshot = Some(ov.canvas.px.clone()),
            }
            Ok(Value::Null)
        }),
        "overlay_restore" => with_overlay(|ov| match ov.snapshot.as_ref() {
            Some(saved) => {
                ov.canvas.px.copy_from_slice(saved);
                Ok(Value::Null)
            }
            None => err("overlay_restore: call overlay_snapshot() first"),
        }),
        "overlay_rect" => {
            let area = area(args)?;
            let c = color(args, 4)?;
            let radius = if args.len() > 5 { num(args, 5, "radius")? } else { 0.0 };
            with_overlay(|ov| {
                ov.canvas.rect(area.x, area.y, area.w, area.h, c, radius);
                Ok(Value::Null)
            })
        }
        "overlay_text" => {
            let area = area(args)?;
            let text = match args.get(4) {
                Some(Value::Str(s)) => s.to_string(),
                _ => return err("overlay_text: text must be a string"),
            };
            let size = int(args, 5, "size")? as i32;
            let c = color(args, 6)?;
            with_overlay(|ov| {
                if let Some(n) = ov.native.as_mut() {
                    n.text(&mut ov.canvas, area, &text, size, c);
                }
                Ok(Value::Null)
            })
        }
        "overlay_present" => with_overlay(|ov| {
            let alive = match ov.native.as_mut() {
                Some(n) => n.present(&ov.canvas),
                None => true,
            };
            Ok(Value::Bool(alive))
        }),
        "overlay_move" => {
            let (x, y) = (int(args, 0, "x")?, int(args, 1, "y")?);
            with_overlay(|ov| {
                if let Some(n) = ov.native.as_mut() {
                    n.move_to(x as i32, y as i32);
                }
                Ok(Value::Null)
            })
        }
        "overlay_pixel" => {
            let (x, y) = (int(args, 0, "x")?, int(args, 1, "y")?);
            with_overlay(|ov| Ok(Value::Number(ov.canvas.pixel(x, y) as f64)))
        }
        "overlay_size" => with_overlay(|ov| {
            Ok(Value::Array(crate::value::SharedArray::new(vec![
                Value::Number(ov.canvas.w as f64),
                Value::Number(ov.canvas.h as f64),
            ])))
        }),
        // `call` only passes names from NAMES, and every one has an arm above
        other => err(format!("{}: not an overlay builtin", other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opaque_rect_reads_back() {
        let mut c = Canvas::new(10, 10);
        c.rect(2, 2, 4, 4, 0xFF11_2233, 0.0);
        assert_eq!(c.pixel(3, 3), 0xFF11_2233);
        assert_eq!(c.pixel(0, 0), 0);
        assert_eq!(c.pixel(6, 6), 0);
    }

    #[test]
    fn half_alpha_is_premultiplied_and_reads_back_straight() {
        let mut c = Canvas::new(2, 2);
        c.rect(0, 0, 2, 2, 0x80FF_0000, 0.0);
        let p = c.pixel(0, 0);
        assert_eq!(p >> 24, 0x80);
        assert!(((p >> 16) & 255) >= 0xFD);
    }

    #[test]
    fn rounded_corner_is_transparent_and_centre_is_solid() {
        let mut c = Canvas::new(20, 20);
        c.rect(0, 0, 20, 20, 0xFFFF_FFFF, 8.0);
        assert_eq!(c.pixel(0, 0), 0);
        assert_eq!(c.pixel(10, 10), 0xFFFF_FFFF);
    }

    #[test]
    fn rect_is_clipped_to_the_canvas() {
        let mut c = Canvas::new(4, 4);
        c.rect(-5, -5, 100, 100, 0xFF00_FF00, 0.0);
        assert_eq!(c.pixel(3, 3), 0xFF00_FF00);
        assert_eq!(c.pixel(4, 4), 0);
    }
}
