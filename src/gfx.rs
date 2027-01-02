//! Drawing for Oxide's own chrome (tabs, toolbars, menus): Direct2D into a
//! per-paint DIB with alpha, so the tab strip can show the Mica backdrop.
use std::cell::RefCell;
use std::collections::HashMap;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, HICON};
use windows::core::*;
use windows_numerics::Vector2;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct R {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}
impl R {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> R {
        R { x, y, w, h }
    }
    pub fn has(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
    fn d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F { left: self.x, top: self.y, right: self.x + self.w, bottom: self.y + self.h }
    }
    pub fn px(&self, s: f32) -> RECT {
        RECT {
            left: (self.x * s).round() as i32,
            top: (self.y * s).round() as i32,
            right: ((self.x + self.w) * s).round() as i32,
            bottom: ((self.y + self.h) * s).round() as i32,
        }
    }
}

/// Straight-alpha colour, 0xAARRGGBB.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct C(pub u32);
impl C {
    /// The same colour, `a` (0 to 1) as opaque.
    pub fn fade(self, a: f32) -> C {
        let v = (self.0 >> 24) as f32 * a.clamp(0.0, 1.0);
        C((v.round() as u32) << 24 | self.0 & 0xffffff)
    }
    fn d2d(self) -> D2D1_COLOR_F {
        let c = |s: u32| ((self.0 >> s) & 255) as f32 / 255.0;
        D2D1_COLOR_F { r: c(16), g: c(8), b: c(0), a: c(24) }
    }
    pub fn colorref(self) -> COLORREF {
        let v = self.0;
        COLORREF((v >> 16) & 255 | (v & 0xff00) | (v & 255) << 16)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Font {
    Body,
    Bold,
    Small,
    Icon,
    IconSmall,
    Title,
    Subtitle,
    /// Figures under a graph.
    Big,
}

/// 32-bit premultiplied pixels; `id` keys the per-render-target bitmap cache.
pub struct Image {
    pub id: usize,
    pub w: u32,
    pub h: u32,
    pub px: Vec<u8>,
}
impl Image {
    fn new(w: u32, h: u32, px: Vec<u8>) -> Image {
        use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        Image { id: NEXT.fetch_add(1, Relaxed), w, h, px }
    }
    fn from_source(wic: &IWICImagingFactory, src: &IWICBitmapSource) -> Result<Image> {
        unsafe {
            let conv = wic.CreateFormatConverter()?;
            conv.Initialize(src, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
            let (mut w, mut h) = (0, 0);
            conv.GetSize(&mut w, &mut h)?;
            let mut px = vec![0u8; (w * h * 4) as usize];
            conv.CopyPixels(std::ptr::null(), w * 4, &mut px)?;
            Ok(Image::new(w, h, px))
        }
    }
    /// Takes ownership of the icon. Callable from any COM-initialised thread.
    pub fn from_icon(icon: HICON) -> Option<Image> {
        if icon.is_invalid() {
            return None;
        }
        unsafe {
            let r = (|| {
                let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
                let bmp = wic.CreateBitmapFromHICON(icon)?;
                Image::from_source(&wic, &bmp.cast()?)
            })();
            let _ = DestroyIcon(icon);
            r.ok()
        }
    }
    /// Reads an image file (PNG, ICO, JPEG...).
    pub fn from_file(path: &std::path::Path) -> Option<Image> {
        unsafe {
            let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
            let d = wic.CreateDecoderFromFilename(&HSTRING::from(path.as_os_str()), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand).ok()?;
            let f = d.GetFrame(0).ok()?;
            Image::from_source(&wic, &f.cast().ok()?).ok()
        }
    }
    /// Reads a menu bitmap; the bitmap stays owned by whoever made the menu.
    pub fn from_hbitmap(bmp: HBITMAP) -> Option<Image> {
        // Values up to 11 are HBMMENU_* constants, not bitmaps.
        if (bmp.0 as isize) <= 11 {
            return None;
        }
        unsafe {
            let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
            let b = wic.CreateBitmapFromHBITMAP(bmp, HPALETTE::default(), WICBitmapUsePremultipliedAlpha).ok()?;
            Image::from_source(&wic, &b.cast().ok()?).ok()
        }
    }
}

pub struct Gfx {
    factory: ID2D1Factory,
    dwrite: IDWriteFactory,
    rt: RefCell<Option<ID2D1DCRenderTarget>>,
    fonts: RefCell<HashMap<(Font, bool), IDWriteTextFormat>>,
    bitmaps: RefCell<HashMap<usize, ID2D1Bitmap>>,
}

/// A bitmap of 32 bits a pixel, top row first, and its pixels.
pub fn pixels(dc: HDC, w: i32, h: i32) -> Result<(HBITMAP, *mut u32)> {
    let head = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default() };
    let mut bits = std::ptr::null_mut();
    let bmp = unsafe { CreateDIBSection(Some(dc), &BITMAPINFO { bmiHeader: head, ..Default::default() }, DIB_RGB_COLORS, &mut bits, None, 0) }?;
    Ok((bmp, bits as _))
}

impl Gfx {
    pub fn new() -> Result<Gfx> {
        unsafe {
            Ok(Gfx {
                factory: D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?,
                dwrite: DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?,
                rt: RefCell::new(None),
                fonts: Default::default(),
                bitmaps: Default::default(),
            })
        }
    }

    fn target(&self) -> Result<ID2D1DCRenderTarget> {
        if let Some(t) = &*self.rt.borrow() {
            return Ok(t.clone());
        }
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            ..Default::default()
        };
        let t = unsafe { self.factory.CreateDCRenderTarget(&props)? };
        *self.rt.borrow_mut() = Some(t.clone());
        Ok(t)
    }

    fn font(&self, f: Font, centered: bool) -> Result<IDWriteTextFormat> {
        if let Some(t) = self.fonts.borrow().get(&(f, centered)) {
            return Ok(t.clone());
        }
        let (name, size, weight) = match f {
            Font::Body => (w!("Segoe UI Variable Text"), 12.5, DWRITE_FONT_WEIGHT_NORMAL),
            Font::Bold => (w!("Segoe UI Variable Text"), 12.5, DWRITE_FONT_WEIGHT_SEMI_BOLD),
            Font::Small => (w!("Segoe UI Variable Text"), 11.5, DWRITE_FONT_WEIGHT_NORMAL),
            Font::Icon => (w!("Segoe Fluent Icons"), 16.0, DWRITE_FONT_WEIGHT_NORMAL),
            Font::IconSmall => (w!("Segoe Fluent Icons"), 10.0, DWRITE_FONT_WEIGHT_NORMAL),
            Font::Title => (w!("Segoe UI Variable Display"), 28.0, DWRITE_FONT_WEIGHT_SEMI_BOLD),
            Font::Subtitle => (w!("Segoe UI Variable Text"), 14.0, DWRITE_FONT_WEIGHT_SEMI_BOLD),
            Font::Big => (w!("Segoe UI Variable Text"), 18.0, DWRITE_FONT_WEIGHT_NORMAL),
        };
        unsafe {
            let t = self.dwrite.CreateTextFormat(name, None, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!(""))?;
            t.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            t.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            if centered {
                t.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            } else {
                let sign = self.dwrite.CreateEllipsisTrimmingSign(&t)?;
                t.SetTrimming(&DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() }, &sign)?;
            }
            self.fonts.borrow_mut().insert((f, centered), t.clone());
            Ok(t)
        }
    }

    pub fn text_width(&self, s: &str, f: Font) -> f32 {
        let u: Vec<u16> = s.encode_utf16().collect();
        (|| unsafe {
            let l = self.dwrite.CreateTextLayout(&u, &self.font(f, false)?, 4096.0, 100.0)?;
            let mut m = DWRITE_TEXT_METRICS::default();
            l.GetMetrics(&mut m)?;
            Ok::<f32, Error>(m.widthIncludingTrailingWhitespace.ceil())
        })()
        .unwrap_or(s.len() as f32 * 7.0)
    }

    /// Paints `area` (DIPs) of a window through an off-screen bitmap, so
    /// nothing flickers. A lost device is rebuilt on the next paint.
    pub fn paint(&self, dc: HDC, area: R, scale: f32, draw: impl FnOnce(&Painter)) -> Result<()> {
        let rc = area.px(scale);
        let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
        if w <= 0 || h <= 0 {
            return Ok(());
        }
        unsafe {
            let (dib, _) = pixels(dc, w, h)?;
            let mem = CreateCompatibleDC(Some(dc));
            let old = SelectObject(mem, dib.into());
            let r = (|| {
                let rt = self.target()?;
                rt.SetDpi(96.0 * scale, 96.0 * scale);
                rt.BindDC(mem, &RECT { left: 0, top: 0, right: w, bottom: h })?;
                rt.BeginDraw();
                rt.Clear(Some(&D2D1_COLOR_F::default()));
                rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                draw(&Painter { g: self, rt: &rt, ox: area.x, oy: area.y });
                rt.EndDraw(None, None)
            })();
            if r.is_ok() {
                let _ = BitBlt(dc, rc.left, rc.top, w, h, Some(mem), 0, 0, SRCCOPY);
            } else {
                *self.rt.borrow_mut() = None;
                self.bitmaps.borrow_mut().clear();
            }
            SelectObject(mem, old);
            let _ = DeleteDC(mem);
            let _ = DeleteObject(dib.into());
            r
        }
    }
}

pub struct Painter<'a> {
    pub g: &'a Gfx,
    rt: &'a ID2D1DCRenderTarget,
    ox: f32,
    oy: f32,
}

impl Painter<'_> {
    fn at(&self, r: R) -> R {
        R { x: r.x - self.ox, y: r.y - self.oy, ..r }
    }
    fn brush(&self, c: C) -> Option<ID2D1SolidColorBrush> {
        unsafe { self.rt.CreateSolidColorBrush(&c.d2d(), None).ok() }
    }
    pub fn fill(&self, r: R, c: C) {
        if let Some(b) = self.brush(c) {
            unsafe { self.rt.FillRectangle(&self.at(r).d2d(), &b) }
        }
    }
    pub fn round(&self, r: R, rad: f32, c: C) {
        if let Some(b) = self.brush(c) {
            unsafe { self.rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: self.at(r).d2d(), radiusX: rad, radiusY: rad }, &b) }
        }
    }
    pub fn outline(&self, r: R, rad: f32, c: C, width: f32) {
        if let Some(b) = self.brush(c) {
            let i = width / 2.0;
            let r = self.at(R::new(r.x + i, r.y + i, r.w - width, r.h - width));
            unsafe { self.rt.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: rad, radiusY: rad }, &b, width, None) }
        }
    }
    pub fn line(&self, x0: f32, y0: f32, x1: f32, y1: f32, c: C, width: f32) {
        if let Some(b) = self.brush(c) {
            let v = |x: f32, y: f32| Vector2 { x: x - self.ox, y: y - self.oy };
            unsafe { self.rt.DrawLine(v(x0, y0), v(x1, y1), &b, width, None) }
        }
    }
    pub fn text(&self, s: &str, r: R, f: Font, c: C, centered: bool) {
        if s.is_empty() || r.w <= 0.0 {
            return;
        }
        if let (Some(b), Ok(font)) = (self.brush(c), self.g.font(f, centered)) {
            let u: Vec<u16> = s.encode_utf16().collect();
            unsafe {
                self.rt.DrawText(&u, &font, &self.at(r).d2d(), &b, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL)
            }
        }
    }
    /// Text that ends at the right edge, cut off with an ellipsis if too long.
    pub fn text_right(&self, s: &str, r: R, f: Font, c: C) {
        let w = self.g.text_width(s, f);
        if w >= r.w {
            return self.text(s, r, f, c, false);
        }
        self.text(s, R::new(r.x + r.w - w - 1.0, r.y, w + 1.0, r.h), f, c, false)
    }
    /// Draws only inside `r` while `f` runs.
    pub fn clip(&self, r: R, f: impl FnOnce()) {
        unsafe {
            self.rt.PushAxisAlignedClip(&self.at(r).d2d(), D2D1_ANTIALIAS_MODE_ALIASED);
            f();
            self.rt.PopAxisAlignedClip();
        }
    }
    /// A line through `pts`, or the filled shape they enclose.
    pub fn path(&self, pts: &[(f32, f32)], c: C, fill: bool, width: f32) {
        let (Some(b), true) = (self.brush(c), pts.len() > 1) else { return };
        let v: Vec<Vector2> = pts.iter().map(|p| Vector2 { x: p.0 - self.ox, y: p.1 - self.oy }).collect();
        let _ = (|| unsafe {
            let g = self.g.factory.CreatePathGeometry()?;
            let s = g.Open()?;
            s.BeginFigure(v[0], if fill { D2D1_FIGURE_BEGIN_FILLED } else { D2D1_FIGURE_BEGIN_HOLLOW });
            s.AddLines(&v[1..]);
            s.EndFigure(if fill { D2D1_FIGURE_END_CLOSED } else { D2D1_FIGURE_END_OPEN });
            s.Close()?;
            if fill {
                self.rt.FillGeometry(&g, &b, None);
            } else {
                self.rt.DrawGeometry(&g, &b, width, None);
            }
            Ok::<(), Error>(())
        })();
    }
    /// Part of a circle, clockwise from the top; `part` is 0 to 1.
    pub fn arc(&self, cx: f32, cy: f32, rad: f32, part: f32, c: C, width: f32) {
        let part = part.clamp(0.0, 1.0);
        let n = (part * 72.0).ceil() as usize;
        if n == 0 || rad <= 0.0 || c.0 >> 24 == 0 {
            return;
        }
        let at = |i: usize| {
            let a = part * i as f32 / n as f32 * std::f32::consts::TAU;
            (cx + rad * a.sin(), cy - rad * a.cos())
        };
        self.path(&(0..=n).map(at).collect::<Vec<_>>(), c, false, width);
    }
    /// Text in any installed font, for previews of the editor's font.
    pub fn text_in(&self, s: &str, r: R, family: &str, size: f32, weight: u16, italic: bool, c: C) {
        let Some(b) = self.brush(c) else { return };
        let u: Vec<u16> = s.encode_utf16().collect();
        let style = if italic { DWRITE_FONT_STYLE_ITALIC } else { DWRITE_FONT_STYLE_NORMAL };
        unsafe {
            let Ok(f) = self.g.dwrite.CreateTextFormat(&HSTRING::from(family), None, DWRITE_FONT_WEIGHT(weight as i32), style, DWRITE_FONT_STRETCH_NORMAL, size, w!("")) else { return };
            let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            self.rt.DrawText(&u, &f, &self.at(r).d2d(), &b, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL)
        }
    }
    pub fn glyph(&self, g: char, r: R, c: C) {
        self.text(g.encode_utf8(&mut [0; 4]), r, Font::Icon, c, true)
    }
    pub fn glyph_small(&self, g: char, r: R, c: C) {
        self.text(g.encode_utf8(&mut [0; 4]), r, Font::IconSmall, c, true)
    }
    pub fn image(&self, img: &Image, r: R, opacity: f32) {
        let mut cache = self.g.bitmaps.borrow_mut();
        if cache.len() > 256 {
            cache.clear();
        }
        if !cache.contains_key(&img.id) {
            let props = D2D1_BITMAP_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: 96.0,
                dpiY: 96.0,
            };
            let size = D2D_SIZE_U { width: img.w, height: img.h };
            if let Ok(b) = unsafe { self.rt.CreateBitmap(size, Some(img.px.as_ptr() as _), img.w * 4, &props) } {
                cache.insert(img.id, b);
            }
        }
        if let Some(b) = cache.get(&img.id) {
            unsafe { self.rt.DrawBitmap(b, Some(&self.at(r).d2d()), opacity, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None) }
        }
    }
}
