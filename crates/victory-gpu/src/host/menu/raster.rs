//! A small top-down Windows DIB, not a swap-chain-sized GDI surface. GDI's
//! font mapper can substitute an installed Simplified Chinese face for YaHei.
//! The closed-menu FPS path never initializes this cache or calls GDI.

use std::cell::RefCell;
use std::ptr::null_mut;
use windows_sys::Win32::Graphics::Gdi::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Layout {
    font: u32,
    width: u32,
    pub(super) rows: usize,
}

impl Layout {
    pub(super) fn fit(width: u32, height: u32) -> Self {
        let font = if width >= 850 && height >= 800 {
            20
        } else {
            16
        };
        let mut layout = Self {
            font,
            width: width.clamp(1, 41 * font),
            rows: 0,
        };
        // Title, keys, FG hint, spacer and footer; scroll the items on small windows.
        let lines = height.saturating_sub(2 * layout.rim()) / layout.step();
        layout.rows = (lines.saturating_sub(5) as usize).clamp(1, super::ROWS);
        layout
    }

    fn rim(self) -> u32 {
        self.font / 2
    }
    fn step(self) -> u32 {
        self.font + self.font / 3
    }

    pub(super) fn size(self) -> (u32, u32) {
        (
            self.width,
            (self.rows as u32 + 5) * self.step() + 2 * self.rim(),
        )
    }
}

struct Surface {
    layout: Layout,
    dc: HDC,
    bitmap: HBITMAP,
    font: HFONT,
    pixels: *mut u32,
}

impl Surface {
    fn new(layout: Layout) -> Option<Self> {
        let (width, height) = layout.size();
        // SAFETY: the memory DC stays on this thread. Surface owns even the
        // partially constructed handles, so every failure follows the same cleanup.
        unsafe {
            let mut s = Self {
                layout,
                dc: CreateCompatibleDC(null_mut()),
                bitmap: null_mut(),
                font: null_mut(),
                pixels: null_mut(),
            };
            if s.dc.is_null() {
                return None;
            }
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width as i32,
                    biHeight: -(height as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = null_mut();
            s.bitmap = CreateDIBSection(s.dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            s.pixels = bits.cast();
            if s.pixels.is_null() || s.bitmap.is_null() || SelectObject(s.dc, s.bitmap).is_null() {
                return None;
            }
            s.font = CreateFontW(
                -(layout.font as i32),
                0,
                0,
                0,
                FW_NORMAL as i32,
                0,
                0,
                0,
                GB2312_CHARSET.into(),
                OUT_DEFAULT_PRECIS.into(),
                CLIP_DEFAULT_PRECIS.into(),
                NONANTIALIASED_QUALITY.into(),
                DEFAULT_PITCH.into(),
                windows_sys::w!("Microsoft YaHei UI"),
            );
            if s.font.is_null() || SelectObject(s.dc, s.font).is_null() {
                return None;
            }
            SetBkMode(s.dc, TRANSPARENT as i32);
            SetTextColor(s.dc, 0x00ff_ffff);
            Some(s)
        }
    }

    fn paint(&self, lines: &[String], colours: [&[u8]; 2], pitch: usize) -> Option<Vec<u8>> {
        let (width, height) = self.layout.size();
        let rim = self.layout.rim();
        let bytes = colours[0].len();
        let mut out = vec![0; pitch * height as usize];
        // SAFETY: only this thread uses the DC; GdiFlush completes all GDI
        // writes before the bits are read. A 32bpp DIB has no row padding.
        unsafe {
            if PatBlt(self.dc, 0, 0, width as i32, height as i32, BLACKNESS) == 0 {
                return None;
            }
            for (i, line) in lines
                .iter()
                .enumerate()
                .filter(|(_, line)| !line.is_empty())
            {
                let wide: Vec<u16> = line.encode_utf16().collect();
                let y = rim + i as u32 * self.layout.step();
                if TextOutW(
                    self.dc,
                    rim as i32,
                    y as i32,
                    wide.as_ptr(),
                    wide.len() as i32,
                ) == 0
                {
                    return None;
                }
            }
            if GdiFlush() == 0 {
                return None;
            }
            let pixels = std::slice::from_raw_parts(self.pixels, (width * height) as usize);
            for (src, dst) in pixels
                .chunks_exact(width as usize)
                .zip(out.chunks_exact_mut(pitch))
            {
                for (&pixel, dst) in src.iter().zip(dst.chunks_exact_mut(bytes)) {
                    dst.copy_from_slice(colours[usize::from(pixel & 0x00ff_ffff != 0)]);
                }
            }
        }
        Some(out)
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: deleting our private DC deselects its font and bitmap before
        // we delete them. This also handles construction failing halfway through.
        unsafe {
            if !self.dc.is_null() {
                DeleteDC(self.dc);
            }
            if !self.font.is_null() {
                DeleteObject(self.font);
            }
            if !self.bitmap.is_null() {
                DeleteObject(self.bitmap);
            }
        }
    }
}

pub(super) fn paint(
    layout: Layout,
    lines: &[String],
    colours: [&[u8]; 2],
    pitch: usize,
) -> Option<Vec<u8>> {
    // A CreateCompatibleDC(NULL) belongs to its creating thread. Never move
    // it between presenting threads; the thread-local destructor releases it.
    thread_local! { static SURFACE: RefCell<Option<Surface>> = const { RefCell::new(None) }; }
    SURFACE.with_borrow_mut(|s| {
        if s.as_ref().is_none_or(|s| s.layout != layout) {
            *s = Surface::new(layout);
        }
        s.as_ref()?.paint(lines, colours, pitch)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chinese_characters_have_distinct_visible_pixels_in_the_upload() {
        let layout = Layout::fit(1280, 720);
        let (width, _) = layout.size();
        let pitch = (width as usize * 4).next_multiple_of(256);
        let pixels = |s: &str| {
            let image = paint(layout, &[s.into()], [&[0, 0, 0, 255], &[255; 4]], pitch).unwrap();
            // The actual foreground bits at the same origin, not the strings
            // or nonzero alpha/padding. Reject missing-glyph boxes as well.
            image
                .chunks_exact(pitch)
                .take((layout.rim() + layout.step()) as usize)
                .flat_map(|row| row[..width as usize * 4].chunks_exact(4).map(|p| p[0]))
                .collect::<Vec<_>>()
        };
        let first = pixels("设");
        let second = pixels("置");
        assert!(first.iter().filter(|&&p| p != 0).count() > 10);
        assert!(second.iter().filter(|&&p| p != 0).count() > 10);
        assert!(
            first != second,
            "Chinese characters cannot both be the fallback box"
        );
        assert!(first != pixels("?"));
    }

    #[test]
    fn both_catalogs_fit_the_menu_in_actual_font_pixels() {
        use super::super::{ACTIONS, ITEMS, LANGUAGE_KEY, Menu};
        for (w, h) in [(640, 360), (1920, 1080)] {
            let layout = Layout::fit(w, h);
            let surface = Surface::new(layout).unwrap();
            let fits = |line: &str| {
                if line.is_empty() {
                    return;
                }
                let wide: Vec<_> = line.encode_utf16().collect();
                let mut extent = Default::default();
                // SAFETY: the measured DC/font are exactly the ones used by paint.
                assert_ne!(
                    unsafe {
                        GetTextExtentPoint32W(
                            surface.dc,
                            wide.as_ptr(),
                            wide.len() as i32,
                            &mut extent,
                        )
                    },
                    0
                );
                assert!(
                    extent.cx <= (layout.width - 2 * layout.rim()) as i32,
                    "line too wide: {line}"
                );
            };
            for lang in ["zh-CN", "en"] {
                let mut menu =
                    Menu::from_settings(|k| if k == LANGUAGE_KEY { lang } else { "" }.into());
                for (row, item) in ITEMS.iter().enumerate().skip(1) {
                    menu.at = row;
                    let before = menu.values[row].clone();
                    for (token, _) in item.values {
                        menu.values[row] = (*token).into();
                        for proxy in [None, Some("dlss"), Some("fsr")] {
                            menu.lines_for(layout.rows, proxy)
                                .iter()
                                .for_each(|line| fits(line));
                        }
                    }
                    menu.values[row] = before;
                }
                menu.at = ITEMS.len() + ACTIONS.len() - 1;
                menu.lines(layout.rows).iter().for_each(|line| fits(line));
            }
        }
    }

    #[test]
    fn high_resolution_cost_is_bounded_and_small_windows_scroll() {
        assert_eq!(
            Layout::fit(16384, 16384).size(),
            Layout::fit(1920, 1080).size()
        );
        let layout = Layout::fit(640, 360);
        assert!(layout.rows < super::super::ROWS && layout.size().1 <= 360);
    }
}
