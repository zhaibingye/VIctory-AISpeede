//! The F1 settings menu. F1 shows and hides it while our window has the
//! focus; Up/Down pick a setting, Left/Right change it, Enter runs the line
//! picked (save, save and restart, reset, close), Esc closes. While it is
//! shown the title sees no keyboard (`crate::SETTINGS_MENU_OPEN`, read by the
//! input module); a pad still works.
//!
//! `play` loads the settings file named by `VICTORY_MENU_FILE` at startup.
//! Language and other live controls also take effect immediately. Save writes
//! changed tokens back to the same file; "SAVE AND RESTART" asks the title
//! lifecycle to restart after saving. The `VICTORY_MENU_...` settings are the launcher's own choices
//! (upscaler, quality, frame generation, frame rate, console), which it
//! turns into the layer's switches; the others are the switches themselves.
//!
//! In every build, as the stats panel is. Drawn as
//! that panel is: white text on a black box, copied onto the swap chain's
//! buffer, in the middle of the picture.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_DOWN, VK_ESCAPE, VK_F1, VK_LEFT, VK_RETURN, VK_RIGHT, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

mod raster;
mod text;

use self::raster::Layout;
use self::text::{
    ACTIONS, FG_TIMES, FG_TYPE, ITEMS, Item, LANGUAGE_KEY, Language, QUALITY, Text, UPSCALER,
};
use super::font::{colours, glyph};
use super::{Host, HostList, transition};
use windows::core::Interface;

const GLYPH: (u32, u32) = (5, 7);
const CELL: (u32, u32) = (6, 9);
const FPS_COLUMNS: u32 = 32;
const ROWS: usize = 20;
const RIM: u32 = 4;
const UPLOADS: usize = 4;

type Restart<'a> = dyn Fn() + Send + Sync + 'a;
static RESTART: OnceLock<Box<Restart<'static>>> = OnceLock::new();

/// Installs the process's settings-restart callback before the title starts.
/// The callback requests a restart; it must not wait for shutdown on this thread.
pub fn install_settings_restart(request: impl Fn() + Send + Sync + 'static) {
    assert!(RESTART.set(Box::new(request)).is_ok(), "restart callback already installed");
}

fn get(var: &str) -> String {
    std::env::var(var).unwrap_or_default()
}

/// Sampled under the presenter's lock: the proxy in this run, not a preference.
fn live_fg_backend() -> Option<&'static str> {
    if crate::streamline::fsr::live_swap_chain() {
        Some("fsr")
    } else if crate::streamline::framegen_live() {
        Some("dlss")
    } else {
        None
    }
}

fn row(key: &str) -> usize {
    ITEMS
        .iter()
        .position(|item| item.var == key)
        .expect("menu item")
}

/// Whether the frame-rate line is shown at the top while the menu is closed
/// (`VICTORY_FPS_LINE=0`: not; the menu changes it).
fn fps_line_on() -> &'static AtomicBool {
    static ON: OnceLock<AtomicBool> = OnceLock::new();
    ON.get_or_init(|| {
        AtomicBool::new(std::env::var_os("VICTORY_FPS_LINE").is_none_or(|v| v != "0"))
    })
}

/// That line: the frames rendered a second and, while frame generation shows more, those shown.
fn fps_line() -> Option<String> {
    if !fps_line_on().load(Ordering::Relaxed) {
        return None;
    }
    // The stats panel has that corner (F3), and says the same.
    if super::panel::shown().load(Ordering::Relaxed) {
        return None;
    }
    let fps = f64::from(super::METER_FPS_TENTHS.load(Ordering::Relaxed)) / 10.0;
    if fps <= 0.0 {
        return None;
    }
    Some(fps_text(fps, crate::streamline::fg_feedback()))
}

fn fps_text(fps: f64, feedback: crate::streamline::FgFeedback) -> String {
    use crate::streamline::FgFeedback::*;
    match feedback {
        Last(0 | 1) => format!("FPS: {fps:.1}"),
        Last(per) => format!("FPS: {fps:.1}  EST SHOWN: {:.1}", fps * f64::from(per)),
        FsrEstimated(shown) => format!("FPS: {fps:.1}  FSR EST: {shown:.1}"),
        FsrNoExtra => format!("FPS: {fps:.1}  FSR: 0 EXTRA"),
        FsrOff => format!("FPS: {fps:.1}  FSR: OFF"),
    }
}

/// The index of `value` among the item's values (an unknown value: shown as
/// itself, at the end).
fn index_of(item: &Item, value: &str) -> Option<usize> {
    item.values.iter().position(|(v, _)| *v == value)
}

/// Keys pressed, gathered on a thread of their own every 10 ms: a frame
/// lasts 50 ms and more, and a short press would fall between two frames.
fn keys() -> &'static Mutex<Vec<u16>> {
    static KEYS: OnceLock<Mutex<Vec<u16>>> = OnceLock::new();
    KEYS.get_or_init(|| {
        let _ = std::thread::Builder::new()
            .name("settings menu keys".into())
            .spawn(|| {
                const WATCHED: [u16; 7] = [
                    VK_F1, VK_UP, VK_DOWN, VK_LEFT, VK_RIGHT, VK_RETURN, VK_ESCAPE,
                ];
                let mut was = [false; WATCHED.len()];
                loop {
                    std::thread::sleep(Duration::from_millis(10));
                    let mut process = 0;
                    // SAFETY: plain queries; room for the answer.
                    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut process) };
                    let ours = process == std::process::id();
                    for (i, &vk) in WATCHED.iter().enumerate() {
                        // SAFETY: a plain query.
                        let down = ours && unsafe { GetAsyncKeyState(i32::from(vk)) } < 0;
                        if down && !was[i] {
                            keys().lock().unwrap_or_else(|e| e.into_inner()).push(vk);
                        }
                        was[i] = down;
                    }
                }
            });
        Mutex::new(Vec::new())
    })
}

/// The FPS strip keeps its original ASCII glyphs, size and corner placement.
/// Its upload footprint is one line, never the full Unicode menu.
const fn fps_size(scale: u32) -> (u32, u32) {
    (
        (FPS_COLUMNS * CELL.0 + 2 * RIM) * scale,
        (CELL.1 + 2 * RIM) * scale,
    )
}

/// Reconstruct the expected active strip from CPU glyphs in the base-pixel
/// fixture. Do not hide it, ignore the corner, or sample the GPU output as its own oracle.
#[cfg(all(test, feature = "diagnostics"))]
pub(super) fn fixture_fps_strip(width: u32, height: u32) -> (usize, usize, Vec<u8>) {
    assert!(!Menu::open() && !super::panel::shown().load(Ordering::Relaxed));
    let line = fps_line().expect("fixture requested a real FPS line");
    let scale = (height / 540).clamp(1, 4);
    let w = width.min(((line.len() as u32).min(FPS_COLUMNS) * CELL.0 + 2 * RIM) * scale);
    let h = height.min(fps_size(scale).1);
    let rgba = (0..h).flat_map(|y| (0..w).flat_map({ let line = &line; move |x| {
        if lit(line, x / scale, y / scale) { [255; 4] } else { [0, 0, 0, 255] }
    }})).collect();
    (w as usize,h as usize,rgba)
}

fn lit(line: &str, x: u32, y: u32) -> bool {
    let (Some(x), Some(y)) = (x.checked_sub(RIM), y.checked_sub(RIM)) else {
        return false;
    };
    if x % CELL.0 >= GLYPH.0
        || y % CELL.1 >= GLYPH.1
        || y / CELL.1 != 0
        || x / CELL.0 >= FPS_COLUMNS
    {
        return false;
    }
    let Some(&c) = line.as_bytes().get((x / CELL.0) as usize) else {
        return false;
    };
    (glyph(c.to_ascii_uppercase())[(y % CELL.1) as usize] >> (GLYPH.0 - 1 - x % CELL.0)) & 1 != 0
}

fn painted_fps(line: &str, scale: u32, colours: [&[u8]; 2], pitch: usize) -> Vec<u8> {
    let (width, height) = fps_size(scale);
    let bytes = colours[0].len();
    let mut out = vec![0; pitch * height as usize];
    for y in 0..height / scale {
        let top = pitch * (y * scale) as usize;
        for x in 0..width / scale {
            let colour = colours[usize::from(lit(line, x, y))];
            for i in 0..scale {
                let at = top + (x * scale + i) as usize * bytes;
                out[at..at + bytes].copy_from_slice(colour);
            }
        }
        for i in 1..scale as usize {
            out.copy_within(top..top + pitch, top + i * pitch);
        }
    }
    out
}

struct Buffers {
    format: DXGI_FORMAT,
    size: (u32, u32),
    pitch: u32,
    // Present lists are reset only after their previous flight has completed.
    // Cache staging by list identity, not an assumed number of frames in flight.
    uploads: Vec<(usize, ID3D12Resource, *mut u8)>,
    card: ID3D12Resource,
    /// The card's buffer was copied into before (it is in the copy-source state;
    /// at first it is in the common state, promoted by the first copy).
    used: bool,
}

// SAFETY: free-threaded resources, and memory only written under the presenter's lock.
unsafe impl Send for Buffers {}

impl Buffers {
    fn new(host: &Host, format: DXGI_FORMAT, size: (u32, u32)) -> Option<Buffers> {
        let (width, height) = size;
        let pitch = (width * colours(format)?[0].len() as u32).next_multiple_of(256);
        let bytes = u64::from(pitch) * u64::from(height);
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            ..Default::default()
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: bytes,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let mut card: Option<ID3D12Resource> = None;
        // SAFETY: plain creation of a buffer.
        unsafe {
            host.device
                .CreateCommittedResource(
                    &heap,
                    D3D12_HEAP_FLAG_NONE,
                    &desc,
                    D3D12_RESOURCE_STATE_COMMON,
                    None,
                    &mut card,
                )
                .ok()?;
        }
        Some(Buffers {
            format,
            size,
            pitch,
            uploads: Vec::new(),
            card: card?,
            used: false,
        })
    }

    fn write(
        &mut self,
        host: &Host,
        list: &HostList,
        picture: &[u8],
        cache_limit: usize,
    ) -> Option<()> {
        let bytes = self.pitch as usize * self.size.1 as usize;
        assert_eq!(picture.len(), bytes);
        let owner = list.list.as_raw() as usize;
        let idx = match self.uploads.iter().position(|(id, _, _)| *id == owner) {
            Some(i) => i,
            None => {
                let (res, mapped) = host.upload_buffer(bytes as u64)?;
                if self.uploads.len() == cache_limit {
                    // An evicted upload is still held by its recording list.
                    self.uploads.remove(0);
                }
                self.uploads.push((owner, res, mapped));
                self.uploads.len() - 1
            }
        };
        let (_, upload, mapped) = &self.uploads[idx];
        list.keep(upload);
        // SAFETY: a mapped upload of exactly this size. No other present list
        // has written or can still read this staging slot.
        unsafe {
            std::ptr::copy_nonoverlapping(picture.as_ptr(), *mapped, bytes);
            if std::mem::replace(&mut self.used, true) {
                list.list.ResourceBarrier(&[transition(
                    &self.card,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                )]);
            }
            list.list.CopyResource(&self.card, upload);
            list.list.ResourceBarrier(&[transition(
                &self.card,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
        }
        Some(())
    }
}

/// The menu of a presenter.
pub(super) struct Menu {
    /// The values chosen, by item (as at start until changed).
    values: Vec<String>,
    /// Dirty-check baseline: launch values until the first save, then last saved values.
    baseline: Vec<String>,
    /// Saving doesn't replace the running proxy. Keep its original preference for live edits.
    launch_fg_type: String,
    /// The line picked: an item, or an action after them.
    at: usize,
    note: Option<Text>,
    changed: bool,
    /// Last FPS text (if any). Menu and FPS buffers are allocated lazily and independently.
    painted: Option<String>,
    buffers: [Option<Buffers>; 2],
    failed: [bool; 2],
}

impl Menu {
    pub(super) fn new() -> Menu {
        // Start the key thread now: F1 must be seen while the menu is closed.
        let _ = keys();
        // `VICTORY_MENU_OPEN=1`: shown from the start (to look at it in a run nobody presses keys in).
        if std::env::var_os("VICTORY_MENU_OPEN").is_some_and(|v| v == "1") {
            crate::SETTINGS_MENU_OPEN.store(true, Ordering::Relaxed);
        }
        Self::from_settings(get)
    }

    fn from_settings(read: impl Fn(&str) -> String) -> Self {
        let values: Vec<_> = ITEMS
            .iter()
            .map(|item| {
                let value = read(item.var);
                match (item.var, value.as_str()) {
                    (LANGUAGE_KEY, v) => Language::parse(v).token().to_owned(),
                    (UPSCALER | FG_TYPE, "") => "auto".into(),
                    (QUALITY, "") => "quality".into(),
                    (FG_TIMES, "") => "0".into(),
                    ("VICTORY_BVH_BUILDER", "0") => String::new(), // historical F1 OFF token
                    _ => value,
                }
            })
            .collect();
        Self {
            launch_fg_type: values[row(FG_TYPE)].clone(),
            baseline: values.clone(),
            values,
            at: 0,
            note: None,
            changed: true,
            painted: None,
            buffers: [None, None],
            failed: [false; 2],
        }
    }

    fn open() -> bool {
        crate::SETTINGS_MENU_OPEN.load(Ordering::Relaxed)
    }

    fn live(&self, i: usize, fg_backend: Option<&str>) -> bool {
        let item = &ITEMS[i];
        if item.var != FG_TIMES {
            return item.live;
        }
        let selected = self.values[row(FG_TYPE)].as_str();
        // A backend edit targets the next launch, even after "save". Don't send its
        // multiplier to the old proxy, or claim a high multiplier is live on FSR.
        selected == self.launch_fg_type
            && match fg_backend {
                Some("dlss") => matches!(selected, "auto" | "dlss"),
                Some("fsr") => {
                    matches!(selected, "auto" | "fsr")
                        && matches!(self.values[i].as_str(), "0" | "2")
                }
                _ => false,
            }
    }

    fn lines(&self, rows: usize) -> Vec<String> {
        self.lines_for(rows, live_fg_backend())
    }

    fn lines_for(&self, rows: usize, fg_backend: Option<&str>) -> Vec<String> {
        let lang = Language::parse(&self.values[0]);
        let total = ITEMS.len() + ACTIONS.len();
        let first = self
            .at
            .saturating_sub(rows / 2)
            .min(total.saturating_sub(rows));
        let mut out = vec![
            lang.show(text::TITLE).into(),
            lang.show(text::HELP).into(),
            lang.show(text::FG_INFO).into(),
        ];
        for row in first..(first + rows).min(total) {
            let cursor = if row == self.at { '>' } else { ' ' };
            let line = if let Some(item) = ITEMS.get(row) {
                let value = &self.values[row];
                let shown = match index_of(item, value) {
                    Some(i) => lang.show(item.values[i].1),
                    None if value.is_empty() => lang.show(text::DEFAULT),
                    None => value, // Unknown/custom tokens are never translated or saved as labels.
                };
                let mark = if *value != self.baseline[row] {
                    " *"
                } else {
                    ""
                };
                let live = match (item.var, self.live(row, fg_backend)) {
                    (FG_TIMES, true) => lang.show(text::LIVE_REQUEST),
                    (FG_TIMES, false) => lang.show(text::AFTER_RESTART),
                    (_, true) => lang.show(text::LIVE),
                    (_, false) => "",
                };
                format!(
                    "{cursor} {}   < {shown:.64} >{mark} {live}",
                    lang.show(item.label)
                )
            } else {
                format!("{cursor} {}", lang.show(ACTIONS[row - ITEMS.len()]))
            };
            out.push(line);
        }
        out.push(String::new());
        out.push(lang.show(self.note.unwrap_or(text::LEGEND)).into());
        out
    }

    /// Changes item `i` by `step` (+1 / -1) through its values.
    fn change(&mut self, i: usize, step: isize) {
        let item = &ITEMS[i];
        let n = item.values.len() as isize;
        let now = index_of(item, &self.values[i]).map_or(-1, |x| x as isize);
        let next = if now < 0 {
            if step > 0 { 0 } else { n - 1 }
        } else {
            (now + step).rem_euclid(n)
        };
        self.values[i] = item.values[next as usize].0.to_owned();
        // Language is sampled directly from this menu at each repaint.
        self.note = if item.var == LANGUAGE_KEY {
            Some(text::LANGUAGE_CHANGED)
        } else {
            if self.live(i, live_fg_backend()) {
                self.apply_live(i);
            }
            None
        };
    }

    /// A setting the build reads at each use: changed in this run's environment at once.
    fn apply_live(&self, i: usize) {
        let (var, value) = (ITEMS[i].var, &self.values[i]);
        // SAFETY: the variables changed here are read by this build with
        // std::env::var at each use; Windows' environment block is locked by
        // the process heap's routines, and std holds its own lock.
        unsafe {
            if value.is_empty() {
                std::env::remove_var(var);
            } else {
                std::env::set_var(var, value);
            }
        }
        match var {
            // A request only. The overlays count only backend-confirmed extra frames.
            FG_TIMES => crate::streamline::set_framegen(value.parse().unwrap_or(0)),
            "VICTORY_FPS_LINE" => fps_line_on().store(value != "0", Ordering::Relaxed),
            "VICTORY_PANEL" => super::panel::shown().store(value == "1", Ordering::Relaxed),
            _ => {}
        }
    }

    /// Writes the changed values over those in the settings file.
    fn save(&mut self) -> bool {
        let path = std::env::var_os("VICTORY_MENU_FILE");
        self.save_to(path.as_deref().map(std::path::Path::new))
    }

    fn save_to(&mut self, path: Option<&std::path::Path>) -> bool {
        let Some(path) = path else {
            self.note = Some(text::NO_FILE);
            return false;
        };
        let saved = match std::fs::read_to_string(path) {
            Ok(saved) => saved,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => {
                tracing::warn!(error = %e, "settings menu: could not read the previous settings");
                self.note = Some(text::SAVE_FAILED);
                return false;
            }
        };
        let mut kept: Vec<(String, String)> = saved.lines()
            .filter_map(|l| {
                l.split_once('=')
                    .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
            })
            .filter(|(k, _)| k.starts_with("VICTORY_"))
            .collect();
        // In an old file a lone MENU_DLSS quality explicitly selected NVIDIA. Pair
        // the first quality edit with our backend unless the file already has one.
        // Don't overwrite an independent saved preference with a CLI override.
        let quality = row(QUALITY);
        let bootstrap_backend = self.values[quality] != self.baseline[quality]
            && kept
                .iter()
                .rev()
                .find(|(k, _)| k == UPSCALER)
                .and_then(|(_, v)| index_of(&ITEMS[row(UPSCALER)], v))
                .is_none();
        for (i, item) in ITEMS.iter().enumerate() {
            if self.values[i] == self.baseline[i] && !(item.var == UPSCALER && bootstrap_backend) {
                continue;
            }
            kept.retain(|(k, _)| k != item.var);
            kept.push((item.var.to_owned(), self.values[i].clone()));
        }
        let mut text = String::from(
            "# Saved by the F1 menu; applied over the play settings at every start (an empty value: unset).\r\n",
        );
        for (k, v) in &kept {
            text.push_str(&format!("{k}={v}\r\n"));
        }
        match victory_core::atomic_file::replace(path, text.as_bytes()) {
            Ok(()) => {
                tracing::info!(path = %path.display(), "settings menu: saved");
                self.baseline.clone_from(&self.values);
                self.note = Some(text::SAVED);
                true
            }
            Err(e) => {
                tracing::warn!(error = %e, "settings menu: not saved");
                self.note = Some(text::SAVE_FAILED);
                false
            }
        }
    }

    fn restart(&mut self, request: Option<&Restart<'_>>) {
        match request {
            Some(request) => {
                self.note = Some(text::RESTARTING);
                request();
            }
            None => self.note = Some(text::MANUAL_RESTART),
        }
    }

    /// Removes the settings file: the launcher's own settings at the next start.
    fn reset(&mut self) {
        self.note = Some(
            match std::env::var_os("VICTORY_MENU_FILE").map(std::fs::remove_file) {
                Some(Ok(())) => text::RESET,
                Some(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => text::RESET,
                Some(Err(_)) => text::RESET_FAILED,
                None => text::NO_FILE,
            },
        );
    }

    /// A frame was presented: the keys pressed since the last one.
    pub(super) fn frame(&mut self) {
        let pressed = std::mem::take(&mut *keys().lock().unwrap_or_else(|e| e.into_inner()));
        if pressed.is_empty() {
            return;
        }
        let total = ITEMS.len() + ACTIONS.len();
        for vk in pressed {
            let open = Self::open();
            if vk == VK_F1 || (open && vk == VK_ESCAPE) {
                crate::SETTINGS_MENU_OPEN.store(!open && vk == VK_F1, Ordering::Relaxed);
                self.note = None;
                self.changed = true;
                continue;
            }
            if !open {
                continue;
            }
            match vk {
                VK_UP => self.at = (self.at + total - 1) % total,
                VK_DOWN => self.at = (self.at + 1) % total,
                VK_LEFT if self.at < ITEMS.len() => self.change(self.at, -1),
                VK_RIGHT if self.at < ITEMS.len() => self.change(self.at, 1),
                VK_RETURN if self.at < ITEMS.len() => self.change(self.at, 1),
                VK_RETURN => match self.at - ITEMS.len() {
                    0 => {
                        if self.save() {
                            self.restart(RESTART.get().map(Box::as_ref));
                        }
                    }
                    1 => {
                        self.save();
                    }
                    2 => self.reset(),
                    _ => crate::SETTINGS_MENU_OPEN.store(false, Ordering::Relaxed),
                },
                _ => {}
            }
            self.changed = true;
        }
    }

    /// Records the copy of the box onto `back` (in the copy-destination state).
    pub(super) fn draw(
        &mut self,
        host: &Host,
        list: &HostList,
        backs: &[&ID3D12Resource],
        (width, height): (u32, u32),
        format: DXGI_FORMAT,
    ) {
        // Closed: the frame-rate line in the top left corner, if there is a rate.
        let open = Self::open();
        let slot = usize::from(open);
        if self.failed[slot] {
            return;
        }
        let line = if open { None } else { fps_line() };
        if !open && line.is_none() {
            return;
        }
        // Our own copies are not part of a recorded frame (the recorder is in diagnostics builds).
        #[cfg(feature = "diagnostics")]
        let _ours = crate::replay::record::unrecorded();
        let scale = (height / 540).clamp(1, 4);
        let layout = Layout::fit(width, height);
        let size = if open { layout.size() } else { fps_size(scale) };
        if self.buffers[slot]
            .as_ref()
            .is_none_or(|b| (b.format, b.size) != (format, size))
        {
            // The presenter settles previous flights before changing its swap-chain size/format.
            self.buffers[slot] = Buffers::new(host, format, size);
            if self.buffers[slot].is_none() {
                self.failed[slot] = true;
                return;
            }
            self.changed = true;
        }
        if self.changed || self.painted != line {
            let buffers = self.buffers[slot].as_ref().unwrap();
            let colours = colours(format).unwrap(); // validated by Buffers::new
            let pitch = buffers.pitch as usize;
            let picture = match &line {
                Some(l) => Some(painted_fps(l, scale, colours, pitch)),
                None => raster::paint(layout, &self.lines(layout.rows), colours, pitch),
            };
            // F1 edits are infrequent: retain at most one menu-sized staging buffer.
            let cache = if open { 1 } else { UPLOADS };
            if picture
                .and_then(|p| self.buffers[slot].as_mut()?.write(host, list, &p, cache))
                .is_none()
            {
                tracing::warn!(open, "could not paint the settings overlay");
                self.failed[slot] = true;
                return;
            }
            self.changed = false;
            self.painted.clone_from(&line);
        }
        let buffers = self.buffers[slot].as_ref().unwrap();
        let (w, h) = match &line {
            Some(l) => (
                ((l.len() as u32).min(FPS_COLUMNS) * CELL.0 + 2 * RIM) * scale,
                size.1,
            ),
            None => size,
        };
        let (w, h) = (w.min(width), h.min(height));
        let (x, y) = if line.is_some() {
            (0, 0)
        } else {
            ((width - w) / 2, (height - h) / 2)
        };
        // The UI may replace this surface on resize. A closed but not yet
        // retired list must still own its copy source, even on a cache hit.
        list.keep(&buffers.card);
        let list = &list.list;
        // SAFETY: an open list and live resources; the box lies within both.
        unsafe {
            let from = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&buffers.card),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                            Format: format,
                            Width: size.0,
                            Height: size.1,
                            Depth: 1,
                            RowPitch: buffers.pitch,
                        },
                    },
                },
            };
            let part = D3D12_BOX {
                left: 0,
                top: 0,
                front: 0,
                right: w,
                bottom: h,
                back: 1,
            };
            super::paint_region(list, backs, &from, &part, (x, y));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // No present, keyboard thread, process environment mutation or real save files.
    fn menu(language: &str) -> Menu {
        Menu::from_settings(|key| if key == LANGUAGE_KEY { language } else { "" }.into())
    }

    #[test]
    fn switch_on_first_row_localizes_current_page_actions_and_feedback() {
        let mut m = menu("");
        assert_eq!(ITEMS[m.at].var, LANGUAGE_KEY);
        let zh = m.lines(ROWS);
        assert!(zh[0].contains("设置") && zh[1].contains("上下键"));
        assert!(zh[3].starts_with("> 语言 / Language") && zh[3].contains("简体中文"));
        assert!(zh[2].contains("不提高实际渲染 FPS") && zh[2].contains("FSR 帧生成最高 2×"));
        assert!(
            zh.iter()
                .any(|s| s.contains("超分后端（需重启）") && s.contains("自动"))
        );
        assert!(
            zh.iter()
                .any(|s| s.contains("超分质量 / 模式") && s.contains("< 质量 >"))
        );
        assert!(
            zh.iter()
                .any(|s| s.contains("帧生成后端（需重启）") && s.contains("自动"))
        );
        assert_eq!(m.values[0], "zh-CN");

        let unchanged = m.values[1..].to_vec();
        m.change(0, 1);
        let en = m.lines(ROWS);
        assert!(en[0].contains("SETTINGS") && en[1].contains("UP/DOWN"));
        assert!(en[3].contains("English") && en[3].contains("* LIVE"));
        assert!(en[2].contains("not rendered FPS") && en[2].contains("FSR FG: 2× max"));
        assert!(
            en.iter()
                .any(|s| s.contains("UPSCALER BACKEND (RESTART)") && s.contains("AUTO"))
        );
        assert!(
            en.iter()
                .any(|s| s.contains("UPSCALE QUALITY / MODE") && s.contains("< QUALITY >"))
        );
        assert!(
            en.iter()
                .any(|s| s.contains("FRAME GEN BACKEND (RESTART)") && s.contains("AUTO"))
        );
        assert!(en.last().unwrap().contains("SAVE"));
        m.at = ITEMS.len();
        assert!(m.lines(ROWS).iter().any(|s| s == "> SAVE AND RESTART NOW"));
        m.change(0, -1);
        assert!(m.lines(ROWS).iter().any(|s| s == "> 保存并立即重启"));
        assert!(m.lines(ROWS).last().unwrap().contains("语言已切换"));
        assert_eq!(m.values[1..], unchanged);
        assert_eq!(menu("invalid").values[0], "zh-CN");
    }

    #[test]
    fn bvh_is_a_restart_only_opt_in_with_the_same_saved_tokens() {
        let key = "VICTORY_BVH_BUILDER";
        let i = row(key);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.txt");

        let mut m = menu("");
        assert_eq!(m.values[i], "");
        assert!(!m.live(i, None));
        m.change(i, 1);
        assert!(m.save_to(Some(&path)));
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.lines().any(|l| l == "VICTORY_BVH_BUILDER=1"));

        let mut m = Menu::from_settings(|k| if k == key { "1" } else { "" }.into());
        assert_eq!(m.values[i], "1");
        m.change(i, 1);
        assert!(m.save_to(Some(&path)));
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.lines().any(|l| l == "VICTORY_BVH_BUILDER="));

        let m = Menu::from_settings(|k| if k == key { "0" } else { "" }.into());
        assert_eq!(m.values[i], "");
    }

    #[test]
    fn sr_and_fg_backends_do_not_switch_quality_or_multiplier() {
        let mut m = menu("");
        for (key, expected) in [
            (UPSCALER, &["auto", "dlss", "fsr", "off"][..]),
            (FG_TYPE, &["auto", "dlss", "fsr"][..]),
            (QUALITY, &["quality", "balanced", "performance", "dlaa"][..]),
        ] {
            let i = row(key);
            let before = m.values.clone();
            for token in expected {
                assert_eq!(&m.values[i], token);
                m.change(i, 1);
            }
            assert_eq!(m.values, before);
        }
    }

    #[test]
    fn quality_only_save_pairs_backend_without_overwriting_an_existing_preference() {
        let dir = tempfile::tempdir().unwrap();
        for (i, (launch, previous, expected)) in [
            ("auto", "", "auto"),
            ("fsr", "", "fsr"),
            ("off", "VICTORY_MENU_DLSS=off", "off"),
            ("fsr", "VICTORY_MENU_UPSCALER=auto", "auto"),
        ]
        .iter()
        .enumerate()
        {
            let path = dir.path().join(i.to_string());
            if !previous.is_empty() {
                std::fs::write(&path, previous).unwrap();
            }
            let mut m = Menu::from_settings(|k| if k == UPSCALER { *launch } else { "" }.into());
            m.change(row(QUALITY), 1);
            assert!(m.save_to(Some(&path)));
            let saved = std::fs::read_to_string(&path).unwrap();
            let pairs: Vec<_> = saved.lines().filter_map(|l| l.split_once('=')).collect();
            assert_eq!(pairs.len(), 2);
            assert!(
                pairs.contains(&(UPSCALER, *expected)) && pairs.contains(&(QUALITY, "balanced"))
            );
        }
    }

    #[test]
    fn fg_live_requests_respect_actual_proxy_cap_and_pending_backend_even_after_save() {
        let mut m = menu("en");
        let (kind, times) = (row(FG_TYPE), row(FG_TIMES));
        for (backend, value, live) in [
            (None, "2", false),
            (Some("dlss"), "6", true),
            (Some("fsr"), "0", true),
            (Some("fsr"), "2", true),
            (Some("fsr"), "6", false),
        ] {
            m.values[times] = value.into();
            assert_eq!(m.live(times, backend), live);
            let line = &m.lines_for(ROWS, backend)[times + 3];
            assert!(line.contains(if live {
                "LIVE REQUEST"
            } else {
                "AFTER RESTART"
            }));
        }

        m.change(kind, -1); // Auto -> FSR: not a live switch of the running proxy.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f1.txt");
        assert!(m.save_to(Some(&path)));
        let saved = std::fs::read_to_string(path).unwrap();
        assert!(saved.lines().any(|l| l == "VICTORY_MENU_FG_TYPE=fsr"));
        assert!(saved.lines().any(|l| l == "VICTORY_MENU_FRAMEGEN=6")); // preference, not 2
        m.values[times] = "2".into();
        assert!(!m.live(times, Some("dlss")) && !m.live(times, Some("fsr")));

        // The explicit DLSS preference may have fallen back to an AMD proxy at launch.
        let mut fallback = Menu::from_settings(|k| if k == FG_TYPE { "dlss" } else { "" }.into());
        fallback.values[times] = "2".into();
        assert!(!fallback.live(times, Some("fsr")));
    }

    #[test]
    fn fps_strip_distinguishes_render_rate_and_backend_feedback() {
        // The last reported ratio is the only FG input: even with a 6× preference a
        // plain present reports 1, and a confirmed FSR present reports at most 2.
        use crate::streamline::FgFeedback::*;
        assert_eq!(fps_text(27.5, FsrEstimated(40.2)), "FPS: 27.5  FSR EST: 40.2");
        assert_eq!(fps_text(27.5, FsrNoExtra), "FPS: 27.5  FSR: 0 EXTRA");
        assert_eq!(fps_text(27.5, FsrOff), "FPS: 27.5  FSR: OFF");
        assert_eq!(fps_text(27.5, Last(1)), "FPS: 27.5");
        assert_eq!(fps_text(27.5, Last(2)), "FPS: 27.5  EST SHOWN: 55.0");
        assert_eq!(fps_text(27.5, Last(6)), "FPS: 27.5  EST SHOWN: 165.0");
        assert!(fps_text(1000.0, Last(6)).len() <= FPS_COLUMNS as usize);
    }

    #[test]
    fn restart_requests_the_installed_lifecycle_and_reports_when_unavailable() {
        let mut menu = menu("en");
        menu.restart(None);
        assert!(menu.lines(ROWS).last().unwrap().contains("PLEASE RESTART"));
        let requested = AtomicBool::new(false);
        menu.restart(Some(&|| requested.store(true, Ordering::Relaxed)));
        assert!(requested.load(Ordering::Relaxed));
        assert!(menu.lines(ROWS).last().unwrap().contains("RESTARTING"));
    }

    #[test]
    fn saving_does_not_overwrite_unreadable_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("victory-settings.txt");
        let invalid_utf8 = b"VICTORY_CUSTOM=\xff";
        std::fs::write(&path, invalid_utf8).unwrap();
        let mut menu = menu("zh-CN");
        menu.change(0, 1);

        assert!(!menu.save_to(Some(&path)));
        assert_eq!(std::fs::read(&path).unwrap(), invalid_utf8);
    }

    #[test]
    fn save_persists_language_token_without_translating_other_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("victory-settings.txt");
        std::fs::write(
            &path,
            "VICTORY_MENU_DLSS=quality\nVICTORY_CUSTOM=unchanged\n",
        )
        .unwrap();
        let mut m = menu("zh-CN");
        m.change(0, 1);
        assert!(m.save_to(Some(&path)));
        assert!(m.lines(ROWS).last().unwrap().contains("SAVED"));
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.lines().any(|l| l == "VICTORY_F1_LANGUAGE=en"));
        assert!(saved.lines().any(|l| l == "VICTORY_MENU_DLSS=quality"));
        assert!(saved.lines().any(|l| l == "VICTORY_CUSTOM=unchanged"));
        assert!(
            !saved.contains(UPSCALER),
            "language alone must not migrate a legacy DLSS choice"
        );
        // play forwards non-VICTORY_MENU_* pairs as ordinary environment keys.
        let mut restarted = Menu::from_settings(|key| {
            saved
                .lines()
                .filter_map(|l| l.split_once('='))
                .find_map(|(k, v)| (k == key).then(|| v.to_owned()))
                .unwrap_or_default()
        });
        assert!(restarted.lines(ROWS)[0].contains("SETTINGS"));
        restarted.change(0, 1);
        assert!(!restarted.save_to(None));
        assert!(
            restarted
                .lines(ROWS)
                .last()
                .unwrap()
                .contains("未指定设置文件")
        );
        assert!(restarted.save_to(Some(&path)));
        assert!(restarted.lines(ROWS).last().unwrap().contains("设置已保存"));
        let saved = std::fs::read_to_string(path).unwrap();
        assert_eq!(
            saved
                .lines()
                .filter(|l| l.starts_with(LANGUAGE_KEY))
                .collect::<Vec<_>>(),
            ["VICTORY_F1_LANGUAGE=zh-CN"]
        );
    }
}
