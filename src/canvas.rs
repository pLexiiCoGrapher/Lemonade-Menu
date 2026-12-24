//! Draws the menu and its messages into a picture with transparency, and nothing else: the
//! text comes from GDI, shapes are our own.

use windows_sys::Win32::Foundation::{RECT, SIZE};
use windows_sys::Win32::Graphics::Gdi::{
    ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CLIP_DEFAULT_PRECIS, CreateCompatibleDC, CreateDIBSection,
    CreateFontW, DEFAULT_CHARSET, DIB_RGB_COLORS, DT_CALCRECT, DT_NOPREFIX, DT_WORDBREAK, DeleteDC, DeleteObject, DrawTextW,
    GdiFlush, GetTextExtentPoint32W, HBITMAP, HDC, HFONT, HGDIOBJ, OUT_DEFAULT_PRECIS, SelectObject, SetBkMode, SetTextColor,
    TRANSPARENT,
};

use crate::Status;
use crate::menu::{COLUMNS, Menu, rows};
use crate::state::{self, CheatKind};

/// Red, green, blue, opacity.
type Color = [f32; 4];
const fn rgb(hex: u32, a: f32) -> Color {
    [((hex >> 16) & 0xFF) as f32, ((hex >> 8) & 0xFF) as f32, (hex & 0xFF) as f32, a]
}
const PANEL: Color = rgb(0x14_1712, 0.93);
const RAISED: Color = rgb(0x24_291F, 1.0);
const WELL: Color = rgb(0x0C_0E0B, 0.45);
const LINE: Color = rgb(0x3A_4133, 1.0);
const LEMON: Color = rgb(0xFF_DD33, 1.0);
const LEAF: Color = rgb(0x6F_B544, 1.0);
const INK: Color = rgb(0x1A_1A0E, 1.0);
const TEXT: Color = rgb(0xF4_F5EC, 1.0);
const MUTED: Color = rgb(0xA9_B09D, 1.0);
const WARN: Color = rgb(0xFF_9E66, 1.0);

#[derive(Clone, Copy)]
struct Font {
    size: f32,
    weight: i32,
}
const TITLE: Font = Font { size: 27.0, weight: 800 };
const BODY: Font = Font { size: 18.0, weight: 500 };
const STRONG: Font = Font { size: 18.0, weight: 700 };
const SMALL: Font = Font { size: 16.0, weight: 500 };
const TAB: Font = Font { size: 16.0, weight: 700 };

/// A bitmap GDI can draw in and Windows can show. Premultiplied, as layered windows want it.
pub struct Canvas {
    pub width: i32,
    pub height: i32,
    /// The picture, selected in `dc`.
    pub dc: HDC,
    bitmap: HBITMAP,
    bits: *mut u32,
    /// Text is drawn here first, white on black, and read back as coverage.
    ink_dc: HDC,
    ink_bitmap: HBITMAP,
    ink: *mut u32,
    stock: [HGDIOBJ; 2],
    scale: f32,
}

fn dib(width: i32, height: i32) -> (HDC, HBITMAP, *mut u32, HGDIOBJ) {
    let mut info: BITMAPINFO = unsafe { std::mem::zeroed() };
    info.bmiHeader = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: width,
        // Top row first.
        biHeight: -height,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        ..unsafe { std::mem::zeroed() }
    };
    let mut bits = std::ptr::null_mut();
    // SAFETY: plain GDI object creation; the results are checked.
    unsafe {
        let dc = CreateCompatibleDC(std::ptr::null_mut());
        let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
        assert!(!dc.is_null() && !bitmap.is_null() && !bits.is_null(), "no bitmap of {width}x{height}");
        (dc, bitmap, bits.cast(), SelectObject(dc, bitmap))
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        // SAFETY: made in `new`, freed once.
        unsafe {
            SelectObject(self.dc, self.stock[0]);
            SelectObject(self.ink_dc, self.stock[1]);
            DeleteObject(self.bitmap);
            DeleteObject(self.ink_bitmap);
            DeleteDC(self.dc);
            DeleteDC(self.ink_dc);
        }
    }
}

impl Canvas {
    /// `width` and `height` are in units of the design; `scale` makes them pixels.
    fn new(width: f32, height: f32, scale: f32) -> Self {
        let (width, height) = ((width * scale).ceil() as i32, (height * scale).ceil() as i32);
        let (dc, bitmap, bits, old) = dib(width, height);
        let (ink_dc, ink_bitmap, ink, old_ink) = dib(width, height);
        // SAFETY: a device context of ours.
        unsafe {
            SetBkMode(ink_dc, TRANSPARENT as i32);
            SetTextColor(ink_dc, 0x00FF_FFFF);
        }
        Self { width, height, dc, bitmap, bits, ink_dc, ink_bitmap, ink, stock: [old, old_ink], scale }
    }

    /// The picture as premultiplied `0xAARRGGBB`, row by row.
    pub fn pixels(&self) -> &[u32] {
        // SAFETY: the bitmap's memory, as long as the canvas lives; GDI is done with it.
        unsafe {
            GdiFlush();
            std::slice::from_raw_parts(self.bits, (self.width * self.height) as usize)
        }
    }

    fn blend(&mut self, x: i32, y: i32, c: Color, coverage: f32) {
        let a = c[3] * coverage.clamp(0.0, 1.0);
        if a <= 0.0 || x < 0 || y < 0 || x >= self.width || y >= self.height {
            return;
        }
        // SAFETY: inside the bitmap, as just checked.
        let p = unsafe { &mut *self.bits.add((y * self.width + x) as usize) };
        let under = |shift: u32| ((*p >> shift) & 0xFF) as f32;
        let mix = |over: f32, shift: u32| ((over * a + under(shift) * (1.0 - a)).round() as u32).min(255) << shift;
        *p = mix(c[0], 16) | mix(c[1], 8) | mix(c[2], 0) | mix(255.0, 24);
    }

    /// Fills where `distance` (in pixels, negative inside) says, with a smooth edge.
    fn shape(&mut self, [x, y, w, h]: [f32; 4], c: Color, distance: impl Fn(f32, f32) -> f32) {
        for py in (y.floor() as i32 - 1)..=((y + h).ceil() as i32) {
            for px in (x.floor() as i32 - 1)..=((x + w).ceil() as i32) {
                self.blend(px, py, c, 0.5 - distance(px as f32 + 0.5, py as f32 + 0.5));
            }
        }
    }

    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, c: Color) {
        let [x, y, w, h, r] = [x, y, w, h, radius].map(|v| v * self.scale);
        let (cx, cy) = (x + w / 2.0, y + h / 2.0);
        self.shape([x, y, w, h], c, |px, py| {
            let (dx, dy) = ((px - cx).abs() - w / 2.0 + r, (py - cy).abs() - h / 2.0 + r);
            dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - r
        });
    }

    fn circle(&mut self, x: f32, y: f32, radius: f32, c: Color) {
        self.rect(x - radius, y - radius, radius * 2.0, radius * 2.0, radius, c);
    }

    /// An ellipse turned by `turn` radians.
    fn ellipse(&mut self, x: f32, y: f32, rx: f32, ry: f32, turn: f32, c: Color) {
        let [x, y, rx, ry] = [x, y, rx, ry].map(|v| v * self.scale);
        let (sin, cos) = turn.sin_cos();
        let r = rx.max(ry);
        self.shape([x - r, y - r, r * 2.0, r * 2.0], c, |px, py| {
            let (dx, dy) = (px - x, py - y);
            let (u, v) = ((dx * cos + dy * sin) / rx, (dy * cos - dx * sin) / ry);
            (u.hypot(v) - 1.0) * rx.min(ry)
        });
    }

    fn lemon(&mut self, x: f32, y: f32, r: f32) {
        const TILT: f32 = -0.5;
        let (sin, cos) = TILT.sin_cos();
        for side in [-1.0, 1.0] {
            self.circle(x + side * r * 1.08 * cos, y + side * r * 1.08 * sin, r * 0.24, LEMON);
        }
        self.ellipse(x, y, r * 1.12, r * 0.84, TILT, LEMON);
        self.ellipse(x - r * 0.3, y - r * 0.2, r * 0.38, r * 0.16, TILT, rgb(0xFF_F6C2, 0.8));
        self.ellipse(x + r * 0.62, y - r * 0.98, r * 0.44, r * 0.2, -0.25, LEAF);
    }

    fn with_font<T>(&mut self, font: Font, f: impl FnOnce(HDC) -> T) -> T {
        let name: Vec<u16> = "Segoe UI\0".encode_utf16().collect();
        // SAFETY: a font made, selected, put back and freed here.
        unsafe {
            let made: HFONT = CreateFontW(
                -(font.size * self.scale).round() as i32, 0, 0, 0, font.weight, 0, 0, 0, u32::from(DEFAULT_CHARSET),
                u32::from(OUT_DEFAULT_PRECIS), u32::from(CLIP_DEFAULT_PRECIS), u32::from(ANTIALIASED_QUALITY), 0, name.as_ptr(),
            );
            let old = SelectObject(self.ink_dc, made);
            let result = f(self.ink_dc);
            SelectObject(self.ink_dc, old);
            DeleteObject(made);
            result
        }
    }

    fn text_width(&mut self, text: &str, font: Font) -> f32 {
        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut size = SIZE { cx: 0, cy: 0 };
        // SAFETY: a string with its length.
        self.with_font(font, |dc| unsafe { GetTextExtentPoint32W(dc, wide.as_ptr(), wide.len() as i32, &mut size) });
        size.cx as f32 / self.scale
    }

    /// Text in a box `w` wide, broken into lines, from the top; its height comes back.
    fn text(&mut self, x: f32, y: f32, w: f32, text: &str, font: Font, c: Color) -> f32 {
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        let s = self.scale;
        let mut r = RECT { left: (x * s) as i32, top: (y * s) as i32, right: ((x + w) * s).ceil() as i32, bottom: 0 };
        let flags = DT_NOPREFIX | DT_WORDBREAK;
        let n = wide.len() as i32;
        // SAFETY: a string with its length and a rectangle; GDI clips to the bitmap.
        self.with_font(font, |dc| unsafe {
            DrawTextW(dc, wide.as_mut_ptr(), n, &mut r, flags | DT_CALCRECT);
            DrawTextW(dc, wide.as_mut_ptr(), n, &mut r, flags);
            GdiFlush();
        });
        for py in r.top.max(0)..r.bottom.min(self.height) {
            // Some letters reach a little out of their box.
            for px in (r.left - 2).max(0)..(r.right + 4).min(self.width) {
                // SAFETY: inside the bitmap; read as coverage and cleared for the next text.
                let dot = unsafe { std::mem::take(&mut *self.ink.add((py * self.width + px) as usize)) };
                if dot & 0xFF != 0 {
                    self.blend(px, py, c, (dot & 0xFF) as f32 / 255.0);
                }
            }
        }
        (r.bottom - r.top) as f32 / s
    }

    fn text_right(&mut self, right: f32, y: f32, text: &str, font: Font, c: Color) {
        let w = self.text_width(text, font);
        self.text(right - w, y, w + 4.0, text, font, c);
    }

    fn text_center(&mut self, x: f32, y: f32, w: f32, text: &str, font: Font, c: Color) {
        let tw = self.text_width(text, font);
        self.text(x + (w - tw) / 2.0, y, tw + 4.0, text, font, c);
    }
}

const PAD: f32 = 20.0;
const COLUMN: f32 = 290.0;
const GAP: f32 = 12.0;
const WIDTH: f32 = PAD * 2.0 + COLUMN * COLUMNS.len() as f32 + GAP * (COLUMNS.len() - 1) as f32;
const ROW: f32 = 35.0;
/// The line that says "More", among the rows.
const MORE: f32 = 30.0;
/// Where the columns begin, where their rows do, and what is below them.
const HEAD: f32 = 72.0;
const TOP: f32 = HEAD + 46.0;
const BOTTOM: f32 = 90.0;

fn rows_height(column: usize) -> f32 {
    let n = rows(column).len();
    n as f32 * ROW + if n > COLUMNS[column].before_more { MORE } else { 0.0 }
}

/// The name of a key or button in a small box; its width comes back.
fn key_cap(c: &mut Canvas, x: f32, y: f32, text: &str) -> f32 {
    let w = c.text_width(text, TAB) + 14.0;
    c.rect(x, y, w, 24.0, 6.0, LINE);
    c.text_center(x, y + 1.0, w, text, TAB, TEXT);
    w
}

/// The whole menu.
pub fn draw_menu(menu: &Menu, status: Status, key: &str, scale: f32) -> Canvas {
    let most = (0..COLUMNS.len()).map(rows_height).fold(0.0, f32::max);
    let height = TOP + most + 10.0 + BOTTOM;
    let mut c = Canvas::new(WIDTH, height, scale);
    c.rect(0.0, 0.0, WIDTH, height, 16.0, PANEL);

    c.lemon(PAD + 20.0, 37.0, 17.0);
    c.text(PAD + 52.0, 18.0, 300.0, "Lemonade", TITLE, TEXT);
    let on = state::active_count();
    if on > 0 {
        c.text_right(WIDTH - PAD, 27.0, &format!("{on} on"), TAB, LEMON);
    }

    let ready = status == Status::Ready;
    for (i, column) in COLUMNS.iter().enumerate() {
        let x = PAD + i as f32 * (COLUMN + GAP);
        let here = i == menu.column;
        c.rect(x, HEAD, COLUMN, TOP - HEAD + most + 6.0, 12.0, WELL);
        c.rect(x, HEAD, COLUMN, 36.0, 12.0, if here { LEMON } else { RAISED });
        c.text_center(x, HEAD + 7.0, COLUMN, column.name, TAB, if here { INK } else { MUTED });

        let mut y = TOP;
        for (j, entry) in rows(i).enumerate() {
            if j == column.before_more {
                c.text(x + 14.0, y + 6.0, 80.0, "More", SMALL, MUTED);
                c.rect(x + 60.0, y + 18.0, COLUMN - 74.0, 1.0, 0.0, LINE);
                y += MORE;
            }
            let chosen = here && j == menu.row();
            if chosen {
                c.rect(x + 5.0, y, COLUMN - 10.0, ROW - 2.0, 8.0, RAISED);
                c.rect(x + 5.0, y + 8.0, 4.0, ROW - 18.0, 2.0, LEMON);
            }
            let color = if ready && here { TEXT } else { MUTED };
            c.text(x + 16.0, y + 4.0, COLUMN - 20.0, entry.label, if chosen { STRONG } else { BODY }, color);
            if let CheatKind::Toggle(t) = entry.kind {
                let on = state::get(t);
                let (x, y) = (x + COLUMN - 54.0, y + 6.5);
                c.rect(x, y, 38.0, 20.0, 10.0, if on { LEMON } else { LINE });
                c.circle(if on { x + 28.0 } else { x + 10.0 }, y + 10.0, 7.0, if on { INK } else { MUTED });
            }
            y += ROW;
        }
    }

    let y = height - BOTTOM + 12.0;
    let (about, color) = match (status, menu.note) {
        (Status::Waiting, _) => ("Waiting for the game to load.".to_owned(), WARN),
        (Status::OtherBuild, _) => ("This version of the game is not supported, so the cheats stay off.".to_owned(), WARN),
        (Status::Failed, _) => ("The cheats could not start. lemonade.log in the mods folder says why.".to_owned(), WARN),
        (Status::Ready, Some(note)) => (format!("Done: {note}"), LEMON),
        (Status::Ready, None) => (menu.entry().about.to_owned(), TEXT),
    };
    c.text(PAD, y, WIDTH - PAD * 2.0, &about, SMALL, color);
    let hints: &[(&str, &str)] = if menu.pad {
        &[("LB", ""), ("RB", "Column"), ("D-pad", "Move"), ("A", "Use"), ("B", "Close")]
    } else {
        &[("Left", ""), ("Right", "Column"), ("Up", ""), ("Down", "Move"), ("Enter", "Use"), (key, "Close")]
    };
    let (mut x, y) = (PAD, height - 38.0);
    for (cap, does) in hints {
        x += key_cap(&mut c, x, y, cap) + 6.0;
        if !does.is_empty() {
            c.text(x, y + 1.0, 100.0, does, SMALL, MUTED);
            x += c.text_width(does, SMALL) + 18.0;
        }
    }
    c
}

/// A message at the top of the screen.
pub fn draw_message(title: &str, body: &str, scale: f32) -> Canvas {
    let mut probe = Canvas::new(1.0, 1.0, scale);
    let w = probe.text_width(title, STRONG).max(probe.text_width(body, SMALL)).clamp(200.0, 640.0);
    let width = w + 92.0;
    let mut c = Canvas::new(width, 76.0, scale);
    c.rect(0.0, 0.0, width, 76.0, 14.0, PANEL);
    c.lemon(38.0, 40.0, 17.0);
    c.text(70.0, 13.0, w + 6.0, title, STRONG, TEXT);
    c.text(70.0, 40.0, w + 6.0, body, SMALL, MUTED);
    c
}
