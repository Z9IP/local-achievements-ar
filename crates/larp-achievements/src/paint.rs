//! A picture to paint the notice and the page on: shapes into its pixels,
//! smoothed at their edges against what is under them, and text with GDI
//! in the system's own typeface (the approach of larpcity/larp #4686's
//! canvas). The picture is opaque: what shape the notice has is its mask,
//! kept by the caller (`crate::Image`).

use larp_formats::gfx;
use std::ffi::c_void;
use std::sync::{Arc, Mutex, PoisonError};

use windows_sys::Win32::Foundation::SIZE;
use windows_sys::Win32::Graphics::Gdi::{
    ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CLIP_DEFAULT_PRECIS,
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DEFAULT_CHARSET, DEFAULT_PITCH,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, ETO_RTLREADING, ExtTextOutW, GdiFlush,
    GetTextExtentPoint32W, OUT_DEFAULT_PRECIS, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
    TextOutW,
};

const SSA_FALLBACK: u32 = 0x0000_0020;
const SSA_GLYPHS: u32 = 0x0000_0080;
const SSA_RTL: u32 = 0x0000_0100;
const SSA_LINK: u32 = 0x0000_1000;

#[link(name = "usp10")]
unsafe extern "system" {
    fn ScriptStringAnalyse(
        hdc: *mut c_void,
        p_string: *const c_void,
        c_string: i32,
        c_glyphs: i32,
        i_charset: i32,
        dw_flags: u32,
        i_req_width: i32,
        ps_control: *const c_void,
        ps_state: *const c_void,
        pi_dx: *const i32,
        p_tabdef: *const c_void,
        pb_in_class: *const u8,
        pssa: *mut *mut c_void,
    ) -> i32;
    fn ScriptStringOut(
        ssa: *mut c_void,
        i_x: i32,
        i_y: i32,
        u_options: u32,
        prc: *const c_void,
        i_min_sel: i32,
        i_max_sel: i32,
        f_disabled: i32,
    ) -> i32;
    fn ScriptString_pSize(ssa: *mut c_void) -> *const SIZE;
    fn ScriptStringFree(pssa: *mut *mut c_void) -> i32;
}

/// RAII wrapper around a Uniscribe `SCRIPT_STRING_ANALYSIS` handle.
struct UniscribeString(*mut c_void);

impl UniscribeString {
    /// Analyses `wide` on `dc` with full BiDi + contextual Arabic shaping.
    ///
    /// SAFETY: `dc` must be a valid GDI DC with a font selected.
    unsafe fn analyse(dc: *mut c_void, wide: &[u16], rtl: bool) -> Option<Self> {
        if wide.is_empty() {
            return None;
        }
        let c_string = i32::try_from(wide.len()).ok()?;
        let c_glyphs = (c_string * 3 / 2 + 16).max(16);
        let flags = SSA_GLYPHS | SSA_FALLBACK | SSA_LINK | if rtl { SSA_RTL } else { 0 };
        let mut ssa = std::ptr::null_mut();
        // SAFETY: `wide` lives for the call, `-1` selects Unicode analysis.
        let hr = unsafe {
            ScriptStringAnalyse(
                dc,
                wide.as_ptr().cast(),
                c_string,
                c_glyphs,
                -1,
                flags,
                -1,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                &mut ssa,
            )
        };
        if hr >= 0 && !ssa.is_null() {
            Some(Self(ssa))
        } else {
            None
        }
    }

    fn width(&self) -> Option<f32> {
        // SAFETY: `self.0` is a valid analysed string handle.
        let p = unsafe { ScriptString_pSize(self.0) };
        if p.is_null() {
            None
        } else {
            // SAFETY: `ScriptString_pSize` returns a valid pointer while `self.0` lives.
            Some(unsafe { (*p).cx as f32 })
        }
    }

    fn draw(&self, x: i32, y: i32) -> bool {
        // SAFETY: `self.0` is a valid analysed string handle for the current DC.
        unsafe { ScriptStringOut(self.0, x, y, 0, std::ptr::null(), 0, 0, 0) >= 0 }
    }
}

impl Drop for UniscribeString {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was allocated by `ScriptStringAnalyse`.
            unsafe {
                ScriptStringFree(&mut self.0);
            }
        }
    }
}

/// Whether `c` is an Arabic combining diacritic / mark that must stay attached.
fn is_arabic_mark(c: char) -> bool {
    matches!(
        c,
        '\u{0610}'..='\u{061A}'
            | '\u{064B}'..='\u{065F}'
            | '\u{0670}'
            | '\u{06D6}'..='\u{06ED}'
    )
}

/// Whether `text` contains any Arabic character (needing RTL reading order).
pub(crate) fn has_arabic(text: &str) -> bool {
    text.chars().any(|c| {
        matches!(
            c,
            '\u{0600}'..='\u{06FF}'
                | '\u{0750}'..='\u{077F}'
                | '\u{08A0}'..='\u{08FF}'
                | '\u{FB50}'..='\u{FDFF}'
                | '\u{FE70}'..='\u{FEFF}'
        )
    })
}

pub(crate) type Rgb = [u8; 3];

/// A typeface, its height in pixels and its weight (400 regular, 600
/// semibold, 700 bold).
pub(crate) type Font = (&'static str, u32, i32);

/// The system's typeface.
pub(crate) const FACE: &str = "Segoe UI";

pub(crate) fn font(px: f32, weight: i32) -> Font {
    (FACE, px.round().max(6.0) as u32, weight)
}

pub(crate) fn rgb(hex: u32) -> Rgb {
    [(hex >> 16) as u8, (hex >> 8) as u8, hex as u8]
}

pub(crate) fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    std::array::from_fn(|i| {
        (f32::from(a[i]) + (f32::from(b[i]) - f32::from(a[i])) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    })
}

pub(crate) struct Canvas {
    dc: *mut c_void,
    bitmap: *mut c_void,
    old: *mut c_void,
    bits: *mut u8,
    pub(crate) w: u32,
    pub(crate) h: u32,
    fonts: Vec<(Font, *mut c_void)>,
}

impl Canvas {
    pub(crate) fn new(w: u32, h: u32) -> Option<Canvas> {
        if w == 0 || h == 0 || w > 8192 || h > 8192 {
            return None;
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                // Rows top to bottom.
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [unsafe { std::mem::zeroed() }],
        };
        // SAFETY: a memory DC and a DIB section of it, both released on drop.
        unsafe {
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            if dc.is_null() {
                return None;
            }
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(
                dc,
                &info,
                DIB_RGB_COLORS,
                &mut bits,
                std::ptr::null_mut(),
                0,
            );
            if bitmap.is_null() || bits.is_null() {
                DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, bitmap);
            SetBkMode(dc, TRANSPARENT as i32);
            Some(Canvas {
                dc,
                bitmap,
                old,
                bits: bits.cast(),
                w,
                h,
                fonts: Vec::new(),
            })
        }
    }

    /// The pixels, BGRA, GDI's drawing so far finished first.
    fn px(&mut self) -> &mut [u8] {
        // SAFETY: the DIB section's pixels, ours while the canvas lives.
        unsafe {
            GdiFlush();
            std::slice::from_raw_parts_mut(self.bits, (self.w * self.h * 4) as usize)
        }
    }

    /// `rgb` on the pixels from `x0` to `x1` of row `y`.
    fn run(px: &mut [u8], w: u32, y: u32, (x0, x1): (u32, u32), [r, g, b]: Rgb) {
        if x0 < x1 {
            let row = (y * w) as usize;
            let span = (row + x0 as usize) * 4..(row + x1 as usize) * 4;
            for p in px[span].as_chunks_mut::<4>().0 {
                *p = [b, g, r, p[3]];
            }
        }
    }

    /// `rgb` over the pixel at `(x, y)` by `a`.
    #[inline]
    fn put(px: &mut [u8], w: u32, x: u32, y: u32, [r, g, b]: Rgb, a: f32) {
        let i = ((y * w + x) * 4) as usize;
        for (n, c) in [b, g, r].into_iter().enumerate() {
            let under = f32::from(px[i + n]);
            px[i + n] = (under + (f32::from(c) - under) * a).round() as u8;
        }
    }

    /// Blurs what is inside `(x0, y0, x1, y1)`, `r` far: three box blurs,
    /// each along the rows and then the columns.
    pub(crate) fn blur(&mut self, (x0, y0, x1, y1): (f32, f32, f32, f32), r: f32) {
        let clamp = |v: f32, n: u32| v.round().clamp(0.0, n as f32) as usize;
        let (x0, x1) = (clamp(x0, self.w), clamp(x1, self.w));
        let (y0, y1) = (clamp(y0, self.h), clamp(y1, self.h));
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let r = (r.round() as usize).max(1);
        let row = self.w as usize;
        let px = self.px();
        // One line of `n` pixels `step` apart, from pixel `from`.
        let mut sums: Vec<[u32; 3]> = Vec::new();
        let mut line = |from: usize, step: usize, n: usize| {
            sums.clear();
            sums.push([0; 3]);
            for i in 0..n {
                let p = (from + i * step) * 4;
                let last = sums[i];
                sums.push(std::array::from_fn(|c| last[c] + u32::from(px[p + c])));
            }
            for i in 0..n {
                let (a, b) = (i.saturating_sub(r), (i + r + 1).min(n));
                let p = (from + i * step) * 4;
                for c in 0..3 {
                    px[p + c] = ((sums[b][c] - sums[a][c]) / (b - a) as u32) as u8;
                }
            }
        };
        for _ in 0..3 {
            for y in y0..y1 {
                line(y * row + x0, 1, x1 - x0);
            }
            for x in x0..x1 {
                line(y0 * row + x, row, y1 - y0);
            }
        }
    }

    /// The pixels, 0x00RRGGBB each, row by row.
    pub(crate) fn words(&mut self) -> &mut [u32] {
        self.px();
        // SAFETY: the same pixels: 32 bits each, on a boundary of 4 bytes
        // (a DIB section's are), ours while the canvas lives.
        unsafe { std::slice::from_raw_parts_mut(self.bits.cast(), (self.w * self.h) as usize) }
    }

    /// The pixels of `from`, `w` by `h`, at `(x0, y0)`, the corners rounded
    /// by `r`.
    pub(crate) fn lay(&mut self, x0: f32, y0: f32, (w, h): (u32, u32), from: &[u32], r: f32) {
        let (cw, ch) = (self.w, self.h);
        let (x0, y0) = (x0.round().max(0.0) as u32, y0.round().max(0.0) as u32);
        let px = self.px();
        for y in 0..h.min(ch.saturating_sub(y0)) {
            for x in 0..w.min(cw.saturating_sub(x0)) {
                let [b, g, red, _] = from[(y * w + x) as usize].to_le_bytes();
                let corner = (x as f32) < r || (x as f32) > w as f32 - r - 1.0;
                let a = if corner {
                    let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                    (0.5 - rounded_distance(0.0, 0.0, w as f32, h as f32, r, fx, fy))
                        .clamp(0.0, 1.0)
                } else {
                    1.0
                };
                Self::put(px, cw, x0 + x, y0 + y, [red, g, b], a);
            }
        }
    }

    /// The picture's corners rounded by `r` into `under`, and a line along
    /// its edge (its colour and how thick).
    pub(crate) fn round_off(&mut self, r: f32, under: Rgb, line: Option<(Rgb, f32)>) {
        let (w, h) = (self.w, self.h);
        let (rgb, t) = line.unwrap_or((under, 0.0));
        let near = (r.max(t) + 2.0).ceil() as u32;
        let px = self.px();
        for y in 0..h {
            let ends = y < near || y + near >= h;
            for x in 0..w {
                // Only what is near an edge.
                if !ends && x >= near && x + near < w {
                    continue;
                }
                let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                let d = rounded_distance(0.0, 0.0, w as f32, h as f32, r, fx, fy);
                if t > 0.0 {
                    let a = (d + t + 0.5).clamp(0.0, 1.0);
                    if a > 0.0 {
                        Self::put(px, w, x, y, rgb, a);
                    }
                }
                let a = (d + 0.5).clamp(0.0, 1.0);
                if a > 0.0 {
                    Self::put(px, w, x, y, under, a);
                }
            }
        }
    }

    /// Fills the whole picture.
    pub(crate) fn fill(&mut self, rgb: Rgb) {
        let (w, h) = (self.w, self.h);
        self.rect(0.0, 0.0, w as f32, h as f32, rgb);
    }

    pub(crate) fn rect(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, rgb: Rgb) {
        let (w, h) = (self.w, self.h);
        let px = self.px();
        for y in (y0.max(0.0) as u32)..(y1.ceil().max(0.0) as u32).min(h) {
            let xs = (x0.max(0.0) as u32, (x1.ceil().max(0.0) as u32).min(w));
            Self::run(px, w, y, xs, rgb);
        }
    }

    /// A shape by its signed distance (negative inside) over its box,
    /// smoothed over a pixel at its edge.
    pub(crate) fn shape(
        &mut self,
        (x0, y0, x1, y1): (f32, f32, f32, f32),
        rgb: Rgb,
        d: impl Fn(f32, f32) -> f32,
    ) {
        let (w, h) = (self.w, self.h);
        let px = self.px();
        let ys = (y0.floor() - 1.0).max(0.0) as u32..((y1.ceil() + 1.0).max(0.0) as u32).min(h);
        for y in ys {
            for x in (x0.floor() - 1.0).max(0.0) as u32..((x1.ceil() + 1.0).max(0.0) as u32).min(w)
            {
                let a = (0.5 - d(x as f32 + 0.5, y as f32 + 0.5)).clamp(0.0, 1.0);
                if a > 0.0 {
                    Self::put(px, w, x, y, rgb, a);
                }
            }
        }
    }

    /// A rectangle with corners rounded by `r`.
    pub(crate) fn rounded(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, r: f32, rgb: Rgb) {
        let d = |x: f32, y: f32| rounded_distance(x0, y0, x1, y1, r, x, y);
        // What is wholly inside (a pixel and more from the edge, clear of
        // the corners) is filled row by row; the rest is smoothed.
        let (w, h) = (self.w, self.h);
        let inner = |from: f32, to: f32, end: u32| -> (u32, u32) {
            let from = (from.ceil().max(0.0) as u32).min(end);
            (from, (to.floor().max(0.0) as u32).clamp(from, end))
        };
        let bow = r.max(1.0) + 1.0;
        let (wide, narrow) = (inner(x0 + 1.0, x1 - 1.0, w), inner(x0 + bow, x1 - bow, w));
        let (tall, middle) = (inner(y0 + 1.0, y1 - 1.0, h), inner(y0 + bow, y1 - bow, h));
        let xs = (
            (x0.floor() - 1.0).max(0.0) as u32,
            ((x1.ceil() + 1.0).max(0.0) as u32).min(w),
        );
        let ys = (y0.floor() - 1.0).max(0.0) as u32..((y1.ceil() + 1.0).max(0.0) as u32).min(h);
        let px = self.px();
        for y in ys {
            let solid = if (middle.0..middle.1).contains(&y) {
                wide
            } else if (tall.0..tall.1).contains(&y) {
                narrow
            } else {
                (xs.1, xs.1)
            };
            let solid = if solid.0 < solid.1 {
                solid
            } else {
                (xs.1, xs.1)
            };
            for x in (xs.0..solid.0).chain(solid.1..xs.1) {
                let a = (0.5 - d(x as f32 + 0.5, y as f32 + 0.5)).clamp(0.0, 1.0);
                if a > 0.0 {
                    Self::put(px, w, x, y, rgb, a);
                }
            }
            Self::run(px, w, y, solid, rgb);
        }
    }

    pub(crate) fn disc(&mut self, cx: f32, cy: f32, r: f32, rgb: Rgb) {
        self.shape((cx - r, cy - r, cx + r, cy + r), rgb, |x, y| {
            ((x - cx).powi(2) + (y - cy).powi(2)).sqrt() - r
        });
    }

    pub(crate) fn ring(&mut self, cx: f32, cy: f32, r: f32, t: f32, rgb: Rgb) {
        self.shape(
            (cx - r - t, cy - r - t, cx + r + t, cy + r + t),
            rgb,
            |x, y| (((x - cx).powi(2) + (y - cy).powi(2)).sqrt() - r).abs() - t / 2.0,
        );
    }

    /// A trophy `s` high with its middle at `(cx, cy)`: the cup, its two
    /// handles, the stem and the base.
    pub(crate) fn trophy(&mut self, cx: f32, cy: f32, s: f32, rgb: Rgb, under: Rgb) {
        let top = cy - s / 2.0;
        let cup_w = s * 0.62;
        let cup_h = s * 0.50;
        let (cl, cr) = (cx - cup_w / 2.0, cx + cup_w / 2.0);
        // The handles: rings either side, their inner halves under the cup.
        let hr = s * 0.15;
        let t = (s * 0.075).max(1.0);
        self.ring(cl + hr * 0.15, top + s * 0.20, hr, t, rgb);
        self.ring(cr - hr * 0.15, top + s * 0.20, hr, t, rgb);
        // The cup: a rounded bowl.
        self.shape((cl, top, cr, top + cup_h), rgb, |x, y| {
            let bowl = {
                let (ex, ey) = ((x - cx) / (cup_w / 2.0), (y - top) / cup_h);
                if ey < 0.0 {
                    1.0
                } else {
                    (ex * ex + ey * ey).sqrt() - 1.0
                }
            };
            bowl * (cup_w / 2.0)
        });
        // A star on the cup.
        self.star(cx, top + cup_h * 0.40, s * 0.12, under);
        // The stem and the base.
        self.rect(
            cx - s * 0.055,
            top + cup_h - 1.0,
            cx + s * 0.055,
            top + s * 0.80,
            rgb,
        );
        self.rounded(
            cx - s * 0.24,
            top + s * 0.78,
            cx + s * 0.24,
            top + s,
            s * 0.05,
            rgb,
        );
    }

    /// A five-pointed star of outer radius `r`, its points' height centred
    /// on `cy` (the lower points reach only 0.81 r below the middle).
    pub(crate) fn star(&mut self, cx: f32, cy: f32, r: f32, rgb: Rgb) {
        let cy = cy + r * 0.095;
        let points: Vec<(f32, f32)> = (0..10)
            .map(|i| {
                let a = std::f32::consts::PI * (i as f32 / 5.0) - std::f32::consts::FRAC_PI_2;
                let rr = if i % 2 == 0 { r } else { r * 0.45 };
                (cx + rr * a.cos(), cy + rr * a.sin())
            })
            .collect();
        self.shape((cx - r, cy - r, cx + r, cy + r), rgb, |x, y| {
            polygon_distance(&points, x, y)
        });
    }

    /// A shape by the points of its edge.
    pub(crate) fn polygon(&mut self, points: &[(f32, f32)], rgb: Rgb) {
        let far = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        let over = points.iter().fold(far, |(x0, y0, x1, y1), &(x, y)| {
            (x0.min(x), y0.min(y), x1.max(x), y1.max(y))
        });
        if !points.is_empty() {
            self.shape(over, rgb, |x, y| polygon_distance(points, x, y));
        }
    }

    /// A padlock `s` high with its middle at `(cx, cy)`.
    pub(crate) fn lock(&mut self, cx: f32, cy: f32, s: f32, rgb: Rgb, _under: Rgb) {
        let t = (s * 0.11).max(1.0);
        // The shackle: a ring whose lower half the body covers.
        self.ring(cx, cy - s * 0.10, s * 0.22, t, rgb);
        self.rect(
            cx - s * 0.22 - t / 2.0,
            cy - s * 0.10,
            cx - s * 0.22 + t / 2.0,
            cy + s * 0.02,
            rgb,
        );
        self.rect(
            cx + s * 0.22 - t / 2.0,
            cy - s * 0.10,
            cx + s * 0.22 + t / 2.0,
            cy + s * 0.02,
            rgb,
        );
        self.rounded(
            cx - s * 0.33,
            cy - s * 0.02,
            cx + s * 0.33,
            cy + s * 0.45,
            s * 0.06,
            rgb,
        );
    }

    fn font(&mut self, f: Font) -> *mut c_void {
        if let Some((_, h)) = self.fonts.iter().find(|(k, _)| *k == f) {
            return *h;
        }
        let name: Vec<u16> = f.0.encode_utf16().chain([0]).collect();
        // SAFETY: a font made from a terminated name, deleted on drop.
        let h = unsafe {
            CreateFontW(
                -(f.1 as i32),
                0,
                0,
                0,
                f.2,
                0,
                0,
                0,
                u32::from(DEFAULT_CHARSET),
                u32::from(OUT_DEFAULT_PRECIS),
                u32::from(CLIP_DEFAULT_PRECIS),
                u32::from(ANTIALIASED_QUALITY),
                u32::from(DEFAULT_PITCH),
                name.as_ptr(),
            )
        };
        self.fonts.push((f, h));
        h
    }

    /// `text`'s width in `f`.
    pub(crate) fn width(&mut self, text: &str, f: Font) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let h = self.font(f);
        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut size = SIZE { cx: 0, cy: 0 };
        // SAFETY: the DC, its font and the text's units.
        unsafe {
            SelectObject(self.dc, h);
            if has_arabic(text)
                && let Some(ssa) = UniscribeString::analyse(self.dc, &wide, true)
                && let Some(w) = ssa.width()
            {
                return w;
            }
            GetTextExtentPoint32W(self.dc, wide.as_ptr(), wide.len() as i32, &mut size);
        }
        size.cx as f32
    }

    /// `text` with its top at `top`, smoothed against what is drawn under it.
    pub(crate) fn text(&mut self, x: f32, top: f32, text: &str, f: Font, [r, g, b]: Rgb) {
        if text.is_empty() {
            return;
        }
        let h = self.font(f);
        let wide: Vec<u16> = text.encode_utf16().collect();
        self.px();
        let (ix, iy) = (x.round() as i32, top.round() as i32);
        // SAFETY: the DC, its font and the text's units.
        unsafe {
            SelectObject(self.dc, h);
            SetTextColor(
                self.dc,
                u32::from(r) | u32::from(g) << 8 | u32::from(b) << 16,
            );
            if has_arabic(text) {
                if let Some(ssa) = UniscribeString::analyse(self.dc, &wide, true)
                    && ssa.draw(ix, iy)
                {
                    return;
                }
                ExtTextOutW(
                    self.dc,
                    ix,
                    iy,
                    ETO_RTLREADING,
                    std::ptr::null(),
                    wide.as_ptr(),
                    wide.len() as u32,
                    std::ptr::null(),
                );
            } else {
                TextOutW(self.dc, ix, iy, wide.as_ptr(), wide.len() as i32);
            }
        }
    }

    /// `text` ending at `right`.
    pub(crate) fn text_right(&mut self, right: f32, top: f32, text: &str, f: Font, rgb: Rgb) {
        let w = self.width(text, f);
        self.text(right - w, top, text, f, rgb);
    }

    /// `text` cut with "…" to fit `room`.
    pub(crate) fn fitted(&mut self, text: &str, f: Font, room: f32) -> String {
        if self.width(text, f) <= room {
            return text.to_owned();
        }
        let chars: Vec<char> = text.chars().collect();
        for n in (0..chars.len()).rev() {
            if chars.get(n).is_some_and(|&c| is_arabic_mark(c)) {
                continue;
            }
            let s: String = chars[..n].iter().collect::<String>().trim_end().to_owned() + "…";
            if self.width(&s, f) <= room {
                return s;
            }
        }
        "…".to_owned()
    }

    /// `other` put on this picture with its top left at `(x, y)` (cut at
    /// this one's edges).
    pub(crate) fn paste(&mut self, x: f32, y: f32, other: &mut Canvas) {
        let (ow, oh) = (other.w as usize, other.h as usize);
        let src = other.px().to_vec();
        let (w, h) = (self.w as usize, self.h as usize);
        let (x0, y0) = (x.round().max(0.0) as usize, y.round().max(0.0) as usize);
        let n = ow.min(w.saturating_sub(x0)) * 4;
        let dst = self.px();
        for row in 0..oh.min(h.saturating_sub(y0)) {
            let d = ((y0 + row) * w + x0) * 4;
            dst[d..d + n].copy_from_slice(&src[row * ow * 4..row * ow * 4 + n]);
        }
    }

    /// A line `t` thick along the inside of the picture's edge, its corners
    /// rounded by `r`, smoothed over a pixel.
    pub(crate) fn outline(&mut self, r: f32, t: f32, rgb: Rgb) {
        let (w, h) = (self.w, self.h);
        let px = self.px();
        for y in 0..h {
            for x in 0..w {
                let d = rounded_distance(
                    0.0,
                    0.0,
                    w as f32,
                    h as f32,
                    r,
                    x as f32 + 0.5,
                    y as f32 + 0.5,
                );
                // Inside, within `t` of the edge.
                let a = (d + t + 0.5).clamp(0.0, 1.0);
                if a > 0.0 && d < 0.5 {
                    Self::put(px, w, x, y, rgb, a);
                }
            }
        }
    }

    /// `other` at `(x, y)`, only where `mask` (one per pixel) is set.
    pub(crate) fn paste_masked(&mut self, x: f32, y: f32, other: &mut Canvas, mask: &[bool]) {
        let (ow, oh) = (other.w as usize, other.h as usize);
        let src = other.px().to_vec();
        let (w, h) = (self.w as usize, self.h as usize);
        let (x0, y0) = (x.round().max(0.0) as usize, y.round().max(0.0) as usize);
        let dst = self.px();
        for row in 0..oh.min(h.saturating_sub(y0)) {
            for col in 0..ow.min(w.saturating_sub(x0)) {
                if !mask.get(row * ow + col).copied().unwrap_or(false) {
                    continue;
                }
                let (d, s) = (((y0 + row) * w + x0 + col) * 4, (row * ow + col) * 4);
                dst[d..d + 4].copy_from_slice(&src[s..s + 4]);
            }
        }
    }

    /// A line `t` thick with round ends.
    pub(crate) fn line(&mut self, (x0, y0): (f32, f32), (x1, y1): (f32, f32), t: f32, rgb: Rgb) {
        let r = t / 2.0;
        self.shape(
            (
                x0.min(x1) - r,
                y0.min(y1) - r,
                x0.max(x1) + r,
                y0.max(y1) + r,
            ),
            rgb,
            |x, y| {
                let (ex, ey) = (x1 - x0, y1 - y0);
                let (wx, wy) = (x - x0, y - y0);
                let s = ((wx * ex + wy * ey) / (ex * ex + ey * ey).max(1e-6)).clamp(0.0, 1.0);
                ((wx - ex * s).powi(2) + (wy - ey * s).powi(2)).sqrt() - r
            },
        );
    }

    /// `icon` scaled into the square at `(x0, y0)`, `size` wide, its corners
    /// rounded by `r`; grey and darker with `grey`. It is scaled once for
    /// its size and kept with the icon.
    pub(crate) fn icon(&mut self, x0: f32, y0: f32, size: f32, r: f32, icon: &Icon, grey: bool) {
        let (w, h) = (i64::from(self.w), i64::from(self.h));
        let n = size.round().max(1.0) as u32;
        let (x0, y0) = (x0.round() as i64, y0.round() as i64);
        let scaled = icon.scaled(n, r, grey);
        let px = self.px();
        for row in 0..i64::from(n) {
            let y = y0 + row;
            if y < 0 || y >= h {
                continue;
            }
            let from = &scaled[(row * i64::from(n)) as usize..][..n as usize];
            for (col, &[r, g, b, a]) in from.iter().enumerate() {
                let x = x0 + col as i64;
                if a == 0 || x < 0 || x >= w {
                    continue;
                }
                let (x, y) = (x as u32, y as u32);
                Self::put(px, w as u32, x, y, [r, g, b], f32::from(a) / 255.0);
            }
        }
    }

    /// A vector picture (a game's button picture) `height` tall, its middle
    /// at height `cy`, from `x`; its width.
    pub(crate) fn picture(&mut self, pic: &gfx::Picture, x: f32, cy: f32, height: f32) -> f32 {
        let Some([l, t, r, b]) = pic.bounds() else {
            return 0.0;
        };
        let s = f64::from(height) / (b - t);
        let width = ((r - l) * s) as f32;
        let y0 = cy - height / 2.0;
        // The box drawn into, in the canvas's pixels.
        let (bx, by) = (x.floor() as i32 - 1, y0.floor() as i32 - 1);
        let (bw, bh) = (width.ceil() as usize + 3, height.ceil() as usize + 3);
        let local = |[px, py]: gfx::At| -> (f32, f32) {
            (
                x + ((px - l) * s) as f32 - bx as f32,
                y0 + ((py - t) * s) as f32 - by as f32,
            )
        };
        let (w, h) = (self.w, self.h);
        let px = self.px();
        let mut cover = vec![0f32; (bw + 2) * bh];
        for layer in &pic.layers {
            cover.iter_mut().for_each(|c| *c = 0.0);
            let mut segments = Vec::new();
            for piece in &layer.pieces {
                match *piece {
                    gfx::Piece::Line(p, q) => segments.push((local(p), local(q))),
                    gfx::Piece::Curve(p, c, q) => {
                        let (p, c, q) = (local(p), local(c), local(q));
                        let long = (c.0 - p.0).hypot(c.1 - p.1) + (q.0 - c.0).hypot(q.1 - c.1);
                        let n = ((long / 1.5).ceil() as usize).clamp(1, 48);
                        let mut from = p;
                        for i in 1..=n {
                            let u = i as f32 / n as f32;
                            let v = 1.0 - u;
                            let to = (
                                v * v * p.0 + 2.0 * v * u * c.0 + u * u * q.0,
                                v * v * p.1 + 2.0 * v * u * c.1 + u * u * q.1,
                            );
                            segments.push((from, to));
                            from = to;
                        }
                    }
                }
            }
            match layer.width {
                None => {
                    for &(p, q) in &segments {
                        accumulate(&mut cover, bw + 2, bh, p, q);
                    }
                    for row in cover.chunks_exact_mut(bw + 2) {
                        let mut sum = 0.0;
                        for c in row {
                            sum += *c;
                            *c = sum.abs().min(1.0);
                        }
                    }
                }
                Some(line) => {
                    let half = (line * s) as f32 / 2.0;
                    for &((x0, y0), (x1, y1)) in &segments {
                        let ys = ((y0.min(y1) - half - 1.0).max(0.0) as usize)
                            ..((y0.max(y1) + half + 2.0) as usize).min(bh);
                        for yy in ys {
                            let xs = ((x0.min(x1) - half - 1.0).max(0.0) as usize)
                                ..((x0.max(x1) + half + 2.0) as usize).min(bw);
                            for xx in xs {
                                let (fx, fy) = (xx as f32 + 0.5, yy as f32 + 0.5);
                                let (ex, ey) = (x1 - x0, y1 - y0);
                                let k = (((fx - x0) * ex + (fy - y0) * ey)
                                    / (ex * ex + ey * ey).max(1e-6))
                                .clamp(0.0, 1.0);
                                let d = (fx - x0 - ex * k).hypot(fy - y0 - ey * k);
                                let a = (half + 0.5 - d).clamp(0.0, 1.0);
                                let c = &mut cover[yy * (bw + 2) + xx];
                                *c = c.max(a);
                            }
                        }
                    }
                }
            }
            for yy in 0..bh {
                let cy = by + yy as i32;
                if cy < 0 || cy >= h as i32 {
                    continue;
                }
                for xx in 0..bw {
                    let cx = bx + xx as i32;
                    let a = cover[yy * (bw + 2) + xx];
                    if a <= 0.0 || cx < 0 || cx >= w as i32 {
                        continue;
                    }
                    let at = [
                        l + f64::from(xx as f32 + 0.5 - (x - bx as f32)) / s,
                        t + f64::from(yy as f32 + 0.5 - (y0 - by as f32)) / s,
                    ];
                    let [r, g, b, alpha] = layer.paint.at(at);
                    let a = a * f32::from(alpha) / 255.0;
                    if a > 0.0 {
                        Self::put(px, w, cx as u32, cy as u32, [r, g, b], a);
                    }
                }
            }
        }
        width
    }

    /// The picture as RGB, rows top to bottom.
    pub(crate) fn finish(mut self) -> Vec<Rgb> {
        self.px()
            .chunks_exact(4)
            .map(|p| [p[2], p[1], p[0]])
            .collect()
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        // SAFETY: the objects made in `new` and `font`, released once.
        unsafe {
            SelectObject(self.dc, self.old);
            for (_, h) in &self.fonts {
                DeleteObject(*h);
            }
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

/// Adds the signed area a line from `p` to `q` covers in each cell of a
/// row, for the rows to be summed along (a winding fill).
fn accumulate(cover: &mut [f32], w: usize, h: usize, p: (f32, f32), q: (f32, f32)) {
    if (p.1 - q.1).abs() < 1e-6 {
        return;
    }
    let (dir, p, q) = if p.1 < q.1 { (1.0, p, q) } else { (-1.0, q, p) };
    let dxdy = (q.0 - p.0) / (q.1 - p.1);
    let top = p.1.max(0.0);
    let mut x = p.0 + (top - p.1) * dxdy;
    let last = (w - 2) as f32;
    for y in (top as usize)..(q.1.ceil().max(0.0) as usize).min(h) {
        let dy = ((y + 1) as f32).min(q.1) - (y as f32).max(p.1);
        if dy <= 0.0 {
            continue;
        }
        let next = x + dxdy * dy;
        let d = dy * dir;
        let row = y * w;
        let (x0, x1) = if x < next { (x, next) } else { (next, x) };
        let (x0, x1) = (x0.clamp(0.0, last), x1.clamp(0.0, last));
        let x0i = x0.floor() as usize;
        let x1i = x1.ceil() as usize;
        if x1i <= x0i + 1 {
            let mid = 0.5 * (x0 + x1) - x0i as f32;
            cover[row + x0i] += d - d * mid;
            cover[row + x0i + 1] += d * mid;
        } else {
            let s = 1.0 / (x1 - x0);
            let x0f = x0 - x0i as f32;
            let a0 = 0.5 * s * (1.0 - x0f) * (1.0 - x0f);
            let x1f = x1 - x1i as f32 + 1.0;
            let am = 0.5 * s * x1f * x1f;
            cover[row + x0i] += d * a0;
            if x1i == x0i + 2 {
                cover[row + x0i + 1] += d * (1.0 - a0 - am);
            } else {
                let a1 = s * (1.5 - x0f);
                cover[row + x0i + 1] += d * (a1 - a0);
                for xi in x0i + 2..x1i - 1 {
                    cover[row + xi] += d * s;
                }
                let a2 = a1 + (x1i - x0i - 3) as f32 * s;
                cover[row + x1i - 1] += d * (1.0 - a2 - am);
            }
            cover[row + x1i] += d * am;
        }
        x = next;
    }
}

/// The signed distance from `(x, y)` to a rectangle with corners rounded by
/// `r` (negative inside).
pub(crate) fn rounded_distance(x0: f32, y0: f32, x1: f32, y1: f32, r: f32, x: f32, y: f32) -> f32 {
    let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    let (hx, hy) = ((x1 - x0) / 2.0 - r, (y1 - y0) / 2.0 - r);
    let (qx, qy) = ((x - cx).abs() - hx, (y - cy).abs() - hy);
    (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r
}

/// The signed distance from `(x, y)` to a polygon (negative inside).
fn polygon_distance(points: &[(f32, f32)], x: f32, y: f32) -> f32 {
    let mut d = f32::MAX;
    let mut inside = false;
    let n = points.len();
    for i in 0..n {
        let (ax, ay) = points[i];
        let (bx, by) = points[(i + n - 1) % n];
        let (ex, ey) = (bx - ax, by - ay);
        let (wx, wy) = (x - ax, y - ay);
        let t = ((wx * ex + wy * ey) / (ex * ex + ey * ey).max(1e-6)).clamp(0.0, 1.0);
        let (px, py) = (wx - ex * t, wy - ey * t);
        d = d.min(px * px + py * py);
        if (ay > y) != (by > y) && x < ax + (by - ay).recip() * (y - ay) * (bx - ax) {
            inside = !inside;
        }
    }
    let d = d.sqrt();
    if inside { -d } else { d }
}

/// A picture read from a file: BGRA, rows top to bottom.
pub(crate) struct Icon {
    pub(crate) w: u32,
    pub(crate) h: u32,
    pub(crate) bgra: Vec<u8>,
    /// As last scaled: coloured, and grey.
    pub(crate) kept: [Mutex<Option<Scaled>>; 2],
}

/// An icon scaled to `size` with corners of `r`: RGBA, row by row.
pub(crate) struct Scaled {
    size: u32,
    r: f32,
    rgba: Arc<Vec<[u8; 4]>>,
}

impl Icon {
    /// It as `size` by `size` pixels, kept for the next time.
    fn scaled(&self, size: u32, r: f32, grey: bool) -> Arc<Vec<[u8; 4]>> {
        let mut kept = self.kept[usize::from(grey)]
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(s) = kept.as_ref().filter(|s| s.size == size && s.r == r) {
            return s.rgba.clone();
        }
        let rgba = Arc::new(self.scale(size, r, grey));
        *kept = Some(Scaled {
            size,
            r,
            rgba: rgba.clone(),
        });
        rgba
    }

    /// It `w` by `h` (all of it, whatever its shape), 0x00RRGGBB each.
    pub(crate) fn resized(&self, w: u32, h: u32) -> Vec<u32> {
        let step = (self.w as f32 / w as f32, self.h as f32 / h as f32);
        let n = (step.0.max(step.1).ceil() as usize).clamp(1, 8);
        // The points looked at along a side: the pixel, the next one, and
        // how much of that.
        let along = |size: u32, step: f32, of: u32| -> Vec<(usize, usize, f32)> {
            (0..size as usize * n)
                .map(|i| {
                    let at = ((i as f32 + 0.5) / n as f32 * step - 0.5).clamp(0.0, of as f32 - 1.0);
                    let first = at as usize;
                    (first, (first + 1).min(of as usize - 1), at.fract())
                })
                .collect()
        };
        let (xs, ys) = (along(w, step.0, self.w), along(h, step.1, self.h));
        let mut out = Vec::with_capacity((w * h) as usize);
        for rows in ys.chunks_exact(n) {
            for columns in xs.chunks_exact(n) {
                let mut sum = [0f32; 3];
                for &(y0, y1, fy) in rows {
                    for &(x0, x1, fx) in columns {
                        let at = |x: usize, y: usize| (y * self.w as usize + x) * 4;
                        for (p, part) in [
                            (at(x0, y0), (1.0 - fx) * (1.0 - fy)),
                            (at(x1, y0), fx * (1.0 - fy)),
                            (at(x0, y1), (1.0 - fx) * fy),
                            (at(x1, y1), fx * fy),
                        ] {
                            for c in 0..3 {
                                sum[c] += f32::from(self.bgra[p + c]) * part;
                            }
                        }
                    }
                }
                let [b, g, r] = sum.map(|s| (s / (n * n) as f32).round() as u32);
                out.push(r << 16 | g << 8 | b);
            }
        }
        out
    }

    fn scale(&self, size: u32, r: f32, grey: bool) -> Vec<[u8; 4]> {
        let side = size as f32;
        let (iw, ih) = (self.w as f32, self.h as f32);
        let n = ((iw.max(ih) / side).ceil() as usize).clamp(1, 8);
        let at = |x: u32, y: u32| &self.bgra[((y * self.w + x) * 4) as usize..][..4];
        let mut out = Vec::with_capacity((size * size) as usize);
        for y in 0..size {
            for x in 0..size {
                let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                let edge =
                    (0.5 - rounded_distance(0.0, 0.0, side, side, r, fx, fy)).clamp(0.0, 1.0);
                // Bilinear, in the icon's pixels, at n x n points across the
                // pixel when the icon is larger (so that it is averaged).
                let mut c = [0f32; 4];
                for j in 0..n {
                    for i in 0..n {
                        let ox = (i as f32 + 0.5) / n as f32;
                        let oy = (j as f32 + 0.5) / n as f32;
                        let sx = ((x as f32 + ox) / side * iw - 0.5).clamp(0.0, iw - 1.0);
                        let sy = ((y as f32 + oy) / side * ih - 0.5).clamp(0.0, ih - 1.0);
                        let (ax, ay) = (sx.floor() as u32, sy.floor() as u32);
                        let (bx, by) = ((ax + 1).min(self.w - 1), (ay + 1).min(self.h - 1));
                        let (tx, ty) = (sx - ax as f32, sy - ay as f32);
                        for (p, wgt) in [
                            (at(ax, ay), (1.0 - tx) * (1.0 - ty)),
                            (at(bx, ay), tx * (1.0 - ty)),
                            (at(ax, by), (1.0 - tx) * ty),
                            (at(bx, by), tx * ty),
                        ] {
                            let a = f32::from(p[3]) / 255.0;
                            for k in 0..3 {
                                c[k] += f32::from(p[k]) * a * wgt / (n * n) as f32;
                            }
                            c[3] += a * wgt / (n * n) as f32;
                        }
                    }
                }
                if edge <= 0.0 || c[3] <= 0.0 {
                    out.push([0; 4]);
                    continue;
                }
                let (mut b, mut g, mut r) = (c[0] / c[3], c[1] / c[3], c[2] / c[3]);
                if grey {
                    let l = (0.11 * b + 0.59 * g + 0.30 * r) * 0.55;
                    (b, g, r) = (l, l, l);
                }
                out.push([r, g, b, edge * c[3] * 255.0].map(|v| v.round() as u8));
            }
        }
        out
    }
}

/// The picture in the file at `path` (PNG, JPEG, BMP or GIF, read with
/// GDI+); None when it cannot be read.
pub(crate) fn load_icon(path: &std::path::Path) -> Option<Icon> {
    use std::os::windows::ffi::OsStrExt;

    use windows_sys::Win32::Graphics::GdiPlus::{GdipCreateBitmapFromFile, Ok};
    let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: a bitmap made from a terminated name.
    bitmap(|bitmap| unsafe { GdipCreateBitmapFromFile(name.as_ptr(), bitmap) == Ok })
}

/// The picture in `bytes` (a PNG's or a JPEG's), as [`load_icon`] reads a
/// file.
pub(crate) fn read_picture(bytes: &[u8]) -> Option<Icon> {
    use windows_sys::Win32::Graphics::GdiPlus::{GdipCreateBitmapFromStream, Ok};
    use windows_sys::Win32::UI::Shell::SHCreateMemStream;
    /// The first functions of every COM object, the stream's too.
    #[repr(C)]
    struct Unknown {
        query: usize,
        add: usize,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
    }
    // SAFETY: a stream over a copy of the bytes, released once the bitmap
    // was read and disposed of (`bitmap` does both before it returns).
    unsafe {
        let stream = SHCreateMemStream(bytes.as_ptr(), bytes.len() as u32);
        if stream.is_null() {
            return None;
        }
        let read = bitmap(|bitmap| GdipCreateBitmapFromStream(stream, bitmap) == Ok);
        let functions = *stream.cast::<*const Unknown>();
        ((*functions).release)(stream);
        read
    }
}

/// The pixels of the bitmap that `make` makes with GDI+.
fn bitmap(
    make: impl FnOnce(*mut *mut windows_sys::Win32::Graphics::GdiPlus::GpBitmap) -> bool,
) -> Option<Icon> {
    use windows_sys::Win32::Graphics::GdiPlus::{
        BitmapData, GdipBitmapLockBits, GdipBitmapUnlockBits, GdipDisposeImage, GdipGetImageHeight,
        GdipGetImageWidth, GdiplusStartup, GdiplusStartupInput, GpBitmap, ImageLockModeRead, Ok,
        Rect,
    };
    const PIXEL_FORMAT_32BPP_ARGB: i32 = 0x0026_200A;
    static STARTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let started = *STARTED.get_or_init(|| {
        let mut token = 0usize;
        let input = GdiplusStartupInput {
            GdiplusVersion: 1,
            DebugEventCallback: 0,
            SuppressBackgroundThread: 0,
            SuppressExternalCodecs: 0,
        };
        // SAFETY: plain out-parameters; GDI+ stays started for the process.
        unsafe { GdiplusStartup(&mut token, &input, std::ptr::null_mut()) == Ok }
    });
    if !started {
        return None;
    }
    // SAFETY: the bitmap made, its bits read while locked, then disposed of.
    unsafe {
        let mut bitmap: *mut GpBitmap = std::ptr::null_mut();
        if !make(&mut bitmap) || bitmap.is_null() {
            return None;
        }
        let (mut w, mut h) = (0u32, 0u32);
        GdipGetImageWidth(bitmap.cast(), &mut w);
        GdipGetImageHeight(bitmap.cast(), &mut h);
        let mut icon = None;
        if (1..=1280).contains(&w) && (1..=1280).contains(&h) {
            let rect = Rect {
                X: 0,
                Y: 0,
                Width: w as i32,
                Height: h as i32,
            };
            let mut data = BitmapData::default();
            if GdipBitmapLockBits(
                bitmap,
                &rect,
                ImageLockModeRead as u32,
                PIXEL_FORMAT_32BPP_ARGB,
                &mut data,
            ) == Ok
            {
                let mut bgra = Vec::with_capacity((w * h * 4) as usize);
                for y in 0..h as isize {
                    let row = data.Scan0.cast::<u8>().offset(y * data.Stride as isize);
                    bgra.extend_from_slice(std::slice::from_raw_parts(row, (w * 4) as usize));
                }
                GdipBitmapUnlockBits(bitmap, &mut data);
                icon = Some(Icon {
                    w,
                    h,
                    bgra,
                    kept: Default::default(),
                });
            }
        }
        GdipDisposeImage(bitmap.cast());
        icon
    }
}

#[cfg(test)]
impl Icon {
    pub(crate) fn plain(w: u32, h: u32) -> Icon {
        Icon {
            w,
            h,
            bgra: (0..w * h * 4).map(|i| (i % 251) as u8 | 0x80).collect(),
            kept: Default::default(),
        }
    }
}
