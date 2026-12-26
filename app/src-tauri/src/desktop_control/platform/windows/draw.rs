//! What the prompt and the outline are made with: a plain window class each, a
//! font at the screen's scale, filled rectangles and text.

use ::windows::core::PCWSTR;
use ::windows::Win32::Foundation::{COLORREF, HINSTANCE, RECT};
use ::windows::Win32::Graphics::Gdi::{
    CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, FillRect, SelectObject, SetBkMode,
    SetTextColor, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DRAW_TEXT_FORMAT,
    HBRUSH, HDC, HFONT, OUT_DEFAULT_PRECIS, TRANSPARENT,
};
use ::windows::Win32::System::LibraryLoader::GetModuleHandleW;
use ::windows::Win32::UI::WindowsAndMessaging::{
    LoadCursorW, RegisterClassW, IDC_ARROW, WNDCLASSW, WNDPROC,
};

/// Shodh's red.
pub const ACCENT: COLORREF = rgb(0xC8, 0x3C, 0x32);
pub const WHITE: COLORREF = rgb(0xFF, 0xFF, 0xFF);

pub const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
}

pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// `px` at 96 dots per inch on a screen of `dpi`.
pub fn scaled(px: i32, dpi: u32) -> i32 {
    ((i64::from(px) * i64::from(dpi.max(96)) + 48) / 96) as i32
}

pub fn module() -> HINSTANCE {
    // SAFETY: the program's own module.
    unsafe { GetModuleHandleW(None) }
        .map(HINSTANCE::from)
        .unwrap_or_default()
}

/// Makes the window class, once; again it already exists and stays.
pub fn register(class: PCWSTR, procedure: WNDPROC) {
    // SAFETY: the name is static and the procedure lives as long as the program.
    unsafe {
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: procedure,
            hInstance: module(),
            hCursor: LoadCursorW(HINSTANCE::default(), IDC_ARROW).unwrap_or_default(),
            lpszClassName: class,
            ..Default::default()
        });
    }
}

/// A font, released when dropped.
pub struct Font(HFONT);

impl Font {
    pub fn new(px: i32, dpi: u32, weight: i32) -> Self {
        let face = wide("Segoe UI");
        // SAFETY: the name is nul-terminated and copied by the call.
        Self(unsafe {
            CreateFontW(
                -scaled(px, dpi),
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                u32::from(DEFAULT_CHARSET.0),
                u32::from(OUT_DEFAULT_PRECIS.0),
                u32::from(CLIP_DEFAULT_PRECIS.0),
                u32::from(CLEARTYPE_QUALITY.0),
                0,
                PCWSTR(face.as_ptr()),
            )
        })
    }
}

impl Drop for Font {
    fn drop(&mut self) {
        // SAFETY: made by `new`, selected into no device any more.
        let _ = unsafe { DeleteObject(self.0) };
    }
}

pub fn fill(dc: HDC, area: &RECT, colour: COLORREF) {
    // SAFETY: the brush lives for the call and is released after it.
    unsafe {
        let brush: HBRUSH = CreateSolidBrush(colour);
        FillRect(dc, area, brush);
        let _ = DeleteObject(brush);
    }
}

/// Draws (or, with `DT_CALCRECT`, measures) `text` in `area`.
pub fn text(
    dc: HDC,
    text: &str,
    font: &Font,
    colour: COLORREF,
    area: &mut RECT,
    format: DRAW_TEXT_FORMAT,
) {
    let mut units: Vec<u16> = text.encode_utf16().collect();
    if units.is_empty() {
        return;
    }
    // SAFETY: the text goes with its length; the old font is put back.
    unsafe {
        let before = SelectObject(dc, font.0);
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, colour);
        DrawTextW(dc, &mut units, area, format);
        SelectObject(dc, before);
    }
}
