//! A thin layer over Direct2D and DirectWrite, in device-independent pixels.
use super::media::Picture;
use std::collections::HashMap;
use windows::core::{w, Result};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows_numerics::{Matrix3x2, Vector2};

pub mod ink {
    pub const BASE: u32 = 0x141518;
    pub const DEEP: u32 = 0x0d0e0f;
    pub const SIDE: u32 = 0x101113;
    pub const PANEL: u32 = 0x1b1c20;
    pub const RAISED: u32 = 0x26272c;
    pub const HOVER: u32 = 0x303238;
    pub const LINE: u32 = 0x2c2d33;
    pub const TEXT: u32 = 0xf1efe9;
    pub const SOFT: u32 = 0xa5a39c;
    pub const FAINT: u32 = 0x8a8881;
    pub const AMBER: u32 = 0xffb224;
    pub const AMBER_HI: u32 = 0xffc65c;
    pub const ON_AMBER: u32 = 0x1a160c;
    pub const RED: u32 = 0xff6152;
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct R {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

pub fn r(x: f32, y: f32, w: f32, h: f32) -> R {
    R { x, y, w, h }
}

impl R {
    pub fn has(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn pad(&self, x: f32, y: f32) -> R {
        r(self.x + x, self.y + y, self.w - 2.0 * x, self.h - 2.0 * y)
    }
    fn d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F { left: self.x, top: self.y, right: self.right(), bottom: self.bottom() }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Font {
    size: u32,
    weight: i32,
    align: Align,
}

pub fn font(size: f32, weight: i32) -> Font {
    Font { size: (size * 10.0) as u32, weight, align: Align::Left }
}

impl Font {
    pub fn center(self) -> Font {
        Font { align: Align::Center, ..self }
    }
    pub fn right(self) -> Font {
        Font { align: Align::Right, ..self }
    }
}

pub struct Draw {
    pub rt: ID2D1HwndRenderTarget,
    factory: ID2D1Factory,
    brush: ID2D1SolidColorBrush,
    dw: IDWriteFactory,
    family: windows::core::PCWSTR,
    fonts: HashMap<Font, IDWriteTextFormat>,
}

fn color(c: u32, a: f32) -> D2D1_COLOR_F {
    let f = |s: u32| (c >> s & 0xff) as f32 / 255.0;
    D2D1_COLOR_F { r: f(16), g: f(8), b: f(0), a }
}

impl Draw {
    pub fn new(hwnd: HWND, w: u32, h: u32, dpi: f32) -> Result<Draw> {
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let props = D2D1_RENDER_TARGET_PROPERTIES { dpiX: dpi, dpiY: dpi, ..Default::default() };
            let hp = D2D1_HWND_RENDER_TARGET_PROPERTIES { hwnd, pixelSize: D2D_SIZE_U { width: w.max(1), height: h.max(1) }, ..Default::default() };
            let rt = factory.CreateHwndRenderTarget(&props, &hp)?;
            let brush = rt.CreateSolidColorBrush(&color(0, 1.0), None)?;
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let mut fonts = None;
            dw.GetSystemFontCollection(&mut fonts, false)?;
            let (mut i, mut found) = (0, false.into());
            // Windows 11's own face; Windows 10 has the older one.
            let family = w!("Segoe UI Variable Text");
            let _ = fonts.unwrap().FindFamilyName(family, &mut i, &mut found);
            let family = if found.as_bool() { family } else { w!("Segoe UI") };
            Ok(Draw { rt, factory, brush, dw, family, fonts: HashMap::new() })
        }
    }

    pub fn fill(&self, a: R, c: u32) {
        self.fill_a(a, c, 1.0)
    }
    pub fn fill_a(&self, a: R, c: u32, alpha: f32) {
        unsafe {
            self.brush.SetColor(&color(c, alpha));
            self.rt.FillRectangle(&a.d2d(), &self.brush);
        }
    }
    pub fn round(&self, a: R, rad: f32, c: u32) {
        self.round_a(a, rad, c, 1.0)
    }
    pub fn round_a(&self, a: R, rad: f32, c: u32, alpha: f32) {
        unsafe {
            self.brush.SetColor(&color(c, alpha));
            self.rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: a.d2d(), radiusX: rad, radiusY: rad }, &self.brush);
        }
    }
    pub fn outline(&self, a: R, rad: f32, c: u32, width: f32) {
        unsafe {
            self.brush.SetColor(&color(c, 1.0));
            let a = a.pad(width / 2.0, width / 2.0);
            self.rt.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: a.d2d(), radiusX: rad, radiusY: rad }, &self.brush, width, None);
        }
    }
    pub fn dot(&self, x: f32, y: f32, rad: f32, c: u32) {
        self.round(r(x - rad, y - rad, rad * 2.0, rad * 2.0), rad, c)
    }
    pub fn shape(&self, p: &[(f32, f32)], c: u32) {
        unsafe {
            let make = || -> Result<ID2D1PathGeometry> {
                let g = self.factory.CreatePathGeometry()?;
                let s = g.Open()?;
                let v = |i: usize| Vector2 { X: p[i].0, Y: p[i].1 };
                s.BeginFigure(v(0), D2D1_FIGURE_BEGIN_FILLED);
                (1..p.len()).for_each(|i| s.AddLine(v(i)));
                s.EndFigure(D2D1_FIGURE_END_CLOSED);
                s.Close()?;
                Ok(g)
            };
            if let Ok(g) = make() {
                self.brush.SetColor(&color(c, 1.0));
                self.rt.FillGeometry(&g, &self.brush, None);
            }
        }
    }

    /// A thin line with round ends and corners, for small signs.
    pub fn line(&self, p: &[(f32, f32)], c: u32, width: f32) {
        unsafe {
            self.brush.SetColor(&color(c, 1.0));
            for w in p.windows(2) {
                let v = |(x, y): (f32, f32)| Vector2 { X: x, Y: y };
                self.rt.DrawLine(v(w[0]), v(w[1]), &self.brush, width, None);
            }
        }
        p.iter().for_each(|(x, y)| self.dot(*x, *y, width / 2.0, c));
    }

    /// The app's mark, on its tile.
    pub fn logo(&self, x: f32, y: f32, size: f32) {
        let k = size / 256.0;
        let at = |p: &[(f32, f32)]| p.iter().map(|(a, b)| (x + a * k, y + b * k)).collect::<Vec<_>>();
        self.round(r(x, y, size, size), size * 0.23, ink::AMBER);
        for p in [&[(77.0, 44.0), (218.0, 44.0), (207.0, 98.0), (121.0, 98.0), (98.0, 212.0), (44.0, 212.0)][..], &[(127.0, 100.0), (111.0, 186.0), (198.0, 143.0)]] {
            self.shape(&at(p), 0x17140d);
        }
    }

    fn format(&mut self, f: Font) -> Option<IDWriteTextFormat> {
        if let Some(t) = self.fonts.get(&f) {
            return Some(t.clone());
        }
        unsafe {
            let t = self
                .dw
                .CreateTextFormat(self.family, None, DWRITE_FONT_WEIGHT(f.weight), DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, f.size as f32 / 10.0, w!("en-us"))
                .ok()?;
            let _ = t.SetTextAlignment(match f.align {
                Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            });
            let _ = t.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = t.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            if let Ok(sign) = self.dw.CreateEllipsisTrimmingSign(&t) {
                let _ = t.SetTrimming(&DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() }, &sign);
            }
            self.fonts.insert(f, t.clone());
            Some(t)
        }
    }

    /// One line, centred vertically in `a`, cut with an ellipsis if it doesn't fit.
    pub fn text(&mut self, s: &str, a: R, f: Font, c: u32) {
        self.put(s, a, f, c, false)
    }
    /// Several lines, from the top of `a`.
    pub fn para(&mut self, s: &str, a: R, f: Font, c: u32) {
        self.put(s, a, f, c, true)
    }

    fn layout(&mut self, s: &str, w: f32, h: f32, f: Font) -> Option<IDWriteTextLayout> {
        let t = self.format(f)?;
        let u: Vec<u16> = s.encode_utf16().collect();
        unsafe { self.dw.CreateTextLayout(&u, &t, w.max(0.0), h.max(0.0)).ok() }
    }

    fn put(&mut self, s: &str, a: R, f: Font, c: u32, wrap: bool) {
        let Some(l) = self.layout(s, a.w, a.h, f) else { return };
        unsafe {
            if wrap {
                let _ = l.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
                let _ = l.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
            }
            self.brush.SetColor(&color(c, 1.0));
            self.rt.DrawTextLayout(Vector2 { X: a.x, Y: a.y }, &l, &self.brush, D2D1_DRAW_TEXT_OPTIONS_CLIP);
        }
    }

    pub fn width(&mut self, s: &str, f: Font) -> f32 {
        let Some(l) = self.layout(s, 4000.0, 100.0, f) else { return 0.0 };
        let mut m = DWRITE_TEXT_METRICS::default();
        unsafe {
            let _ = l.GetMetrics(&mut m);
        }
        m.widthIncludingTrailingWhitespace.ceil()
    }

    pub fn bitmap(&self, p: &Picture) -> Option<ID2D1Bitmap> {
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        unsafe { self.rt.CreateBitmap(D2D_SIZE_U { width: p.w, height: p.h }, Some(p.px.as_ptr() as _), p.w * 4, &props).ok() }
    }

    /// Fills `a` with the picture, cropping whatever doesn't match its shape.
    pub fn image(&self, b: &ID2D1Bitmap, a: R) {
        unsafe {
            let s = b.GetSize();
            let k = (a.w / s.width).max(a.h / s.height);
            let (w, h) = (a.w / k, a.h / k);
            let src = r((s.width - w) / 2.0, (s.height - h) / 2.0, w, h).d2d();
            self.rt.DrawBitmap(b, Some(&a.d2d()), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, Some(&src));
        }
    }

    /// The same with rounded corners.
    pub fn image_round(&self, b: &ID2D1Bitmap, a: R, rad: f32) {
        unsafe {
            let s = b.GetSize();
            let k = (a.w / s.width).max(a.h / s.height);
            let Ok(brush) = self.rt.CreateBitmapBrush(b, None, None) else { return self.image(b, a) };
            let (x, y) = (a.x + (a.w - s.width * k) / 2.0, a.y + (a.h - s.height * k) / 2.0);
            brush.SetInterpolationMode(D2D1_BITMAP_INTERPOLATION_MODE_LINEAR);
            brush.SetTransform(&Matrix3x2 { M11: k, M12: 0.0, M21: 0.0, M22: k, M31: x, M32: y });
            self.rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: a.d2d(), radiusX: rad, radiusY: rad }, &brush);
        }
    }

    pub fn clip_begin(&self, a: R) {
        unsafe { self.rt.PushAxisAlignedClip(&a.d2d(), D2D1_ANTIALIAS_MODE_ALIASED) }
    }
    pub fn clip_end(&self) {
        unsafe { self.rt.PopAxisAlignedClip() }
    }
}
