//! Texture contents the title writes itself (decision 0007, "Texture
//! memory"): streamed pages, layout-library copies, movie frames, glyph
//! atlases. Such a texture lives in console memory in its tiled layout;
//! before a submission samples its host copy, the memory is detiled into a
//! staging buffer when its content changed, and the staging buffer is
//! copied into the host texture.
//!
//! "Changed" means a page of the memory was written since the last detiling
//! ([`crate::watch`]), in write-watched memory; in physical-page views,
//! which cannot be watched, a content hash of the whole memory at every
//! submission that samples it.
//!
//! shortcut: a change detiles the whole texture, not the pages written.
//! Only textures read through descriptor tables are brought up to date
//! (directly indexed views are not known per draw); plane 0 is uploaded
//! (every mip and array slice), depth and stencil planes are not.


use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use windows::Win32::Graphics::Direct3D12::*;

use crate::host::{HostList, host};
use crate::object::This;

macro_rules! once {
    ($($arg:tt)*) => {{
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::warn!($($arg)*));
    }};
}

/// A texture's upload state: the staging buffer laid out as the host
/// texture's subresources, and what was last detiled.
pub(crate) struct Staging {
    /// A buffer of its own, or the block [`Staging::piece`] is part of.
    buffer: ID3D12Resource,
    /// Where in `buffer` it begins (the footprints count from there).
    base: u64,
    /// Returned to the pool only with the last staging owner, including lists.
    _piece: Option<crate::pool::StagingPiece>,
    /// Its bytes.
    #[cfg(feature = "diagnostics")]
    size: u64,
    data: *mut u8,
    footprints: Vec<D3D12_PLACED_SUBRESOURCE_FOOTPRINT>,
    rows: Vec<u32>,
    layout: victory_formats::texture::Layout,
    /// Mips per array slice, of the title's texture.
    mips: u32,
    /// The first of them that is read and uploaded
    /// (`crate::resource::held_only`), the one the host copy begins at, and
    /// the bytes of title memory read.
    first: u32,
    level0: u32,
    read: usize,
    /// Which host copy it uploads into, and what that is told to hold.
    serial: u64,
    /// Several staging allocations can upload to the same native copy.
    source: u64,
    holds: Arc<crate::resource::Holds>,
    /// Made by the pass over textures picked by index, for one upload
    /// ([`once`]): read when the list is submitted, and never looked at again.
    once: std::sync::atomic::AtomicBool,
    /// The staging buffer's bytes (counted in `STAGED` while it lives).
    bytes: u64,
    memory: *const u8,
    last: Mutex<Last>,
    /// Whether an upload has run (the first one needs an aliasing barrier).
    /// Not evidence that the destination still holds this staging's bytes.
    uploaded: std::sync::atomic::AtomicBool,
    /// When a list last recorded a use of it (`crate::host::moment`).
    used: std::sync::atomic::AtomicU64,
    /// Recorded for a one-shot decoration bake (`BAKING`): refresh must
    /// not skip a check because of write tracking or the partial-read throttle.
    exact: std::sync::atomic::AtomicBool,
}

/// The last writer of one native texture, in submission order. No staging
/// buffer is kept alive here. A refresh-only step can change staging but
/// cannot change the digest of bytes previously submitted to the GPU.
#[derive(Default)]
pub(crate) struct Contents {
    source: u64,
    submission: u64,
    reusable: bool,
    pub(crate) digest: Option<(u32, Digest)>,
}

impl Contents {
    fn matches(&self, source: u64) -> bool {
        self.source == source && self.reusable
    }

    fn copying(&mut self, source: u64, submission: u64, first: u32, last: &Last) {
        *self = Self { source, submission, ..Self::default() };
        // Batch::texture_due may have already refreshed this staging for
        // another list in this submission and will not refresh it twice.
        self.refreshed(source, submission, first, last);
    }

    fn refreshed(&mut self, source: u64, submission: u64, first: u32, last: &Last) {
        // Wide refreshes may run after a different staging or a GPU alias
        // has already been selected as the final writer.
        if self.source == source && self.submission == submission {
            let checked = last.checked == Some(submission);
            // Keep scheduling a copy for a texture changing on consecutive
            // submissions. Otherwise a refresh-only step would show every
            // other update a submission late.
            self.reusable = checked && last.changed != Some(submission);
            self.digest = last.hash.filter(|_| checked).map(|hash| (first, hash));
        }
    }

    fn staging_changed(&mut self, source: u64) {
        if self.source == source {
            self.reusable = false;
        }
    }
}

/// What a texture's staging buffer holds: the hash of the memory detiled
/// (memory not watched), or the write-watch asking it was detiled after.
#[derive(Default)]
struct Last {
    /// Last submission in which all parts were successfully prepared.
    checked: Option<u64>,
    /// Submission that last had to rewrite staging (not just check it).
    changed: Option<u64>,
    hash: Option<Digest>,
    asked: u64,
    /// The frame a partly mapped texture was last read in.
    partial: Option<u64>,
    /// Until this frame a guarded texture is hashed at every check: its
    /// first checks, and after the hash found a change the guard had not
    /// seen ([`hot_textures`]). 0: not checked under the guard yet.
    hot_until: u64,
}

impl Last {
    fn detiled(&mut self, hash: Option<Digest>, success: bool) {
        if success {
            // A write-watched refresh does not compute a hash. In particular
            // it must not retain an earlier hash from a different mapping.
            self.hash = hash;
            self.checked = Some(crate::host::submissions().0);
            self.changed = self.checked;
        } else {
            // A failed part invalidates the entire staging, including the
            // watch cursor and partial-read throttle; the next check retries.
            *self = Self::default();
        }
    }
}

/// Frames a guarded texture is hashed at every check from its first check,
/// and after the hash found a change the guard did not see.
const HOT_FRAMES: u64 = 64;

/// Whether a guarded texture whose memory the hash found changed although
/// the guard saw no write is hashed at every check for a while
/// ([`HOT_FRAMES`]), not every eighth frame. A title that writes such a
/// texture through another view of its pages (the guard sees none of it)
/// every frame, a video's frames in a ring of three, showed each one up
/// to eight frames late and in turns: the boot logo video and the loading
/// animation flickered between old and new pictures (fx-flicker run 1441:
/// the presented picture cycled through three, a new one every eight
/// frames). A texture also starts hot, for the ones written that way from
/// the start (the six-star screen of the first seconds, which the hash
/// never caught changing). `VICTORY_TEXTURE_HOT=0`: every eighth frame
/// only, as before.
fn hot_textures() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_TEXTURE_HOT").is_none_or(|v| v != "0"))
}

// SAFETY: the staging mapping is written only at submission, under
// `last`'s lock; the title memory is only read.
unsafe impl Send for Staging {}
// SAFETY: as above.
unsafe impl Sync for Staging {}

static STAGING: Mutex<Option<HashMap<usize, Arc<Staging>>>> = Mutex::new(None);

/// An alias transfer plan for the two host copies selected at recording.
struct Through {
    versions: [u64; 2],
    bytes: u64,
    parts: Vec<(
        D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
        D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    )>,
}

/// At most a cube of nine levels.
const ALIAS_PARTS: u32 = 54;

#[derive(Default)]
struct AliasCopies {
    /// One plan per placed view, replaced when either native copy changes.
    plans: HashMap<usize, Arc<Through>>,
    /// The copies and all three scratch transitions execute on the host's
    /// one Direct queue. No scratch bytes survive one such transfer.
    scratch: Option<Arc<AliasScratch>>,
}

static THROUGH: Mutex<Option<AliasCopies>> = Mutex::new(None);
static ALIAS_BYTES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Count committed allocations still owned by a cache or a command list,
/// including superseded scratch in flight. Not a measure of DXGI residency.
pub(crate) struct AliasScratch {
    buffer: ID3D12Resource,
    capacity: u64,
    allocation: u64,
}

impl AliasScratch {
    fn new(host: &crate::host::Host, capacity: u64) -> Option<Arc<Self>> {
        let buffer = host.uav_buffer(capacity)?;
        // SAFETY: query the allocation size of the descriptor just created.
        let allocation = unsafe { host.device.GetResourceAllocationInfo(0, &[buffer.GetDesc()]) }.SizeInBytes;
        let allocation = if allocation == u64::MAX { 0 } else { allocation };
        ALIAS_BYTES.fetch_add(allocation, std::sync::atomic::Ordering::Relaxed);
        Some(Arc::new(Self { buffer, capacity, allocation }))
    }
}

impl Drop for AliasScratch {
    fn drop(&mut self) {
        ALIAS_BYTES.fetch_sub(self.allocation, std::sync::atomic::Ordering::Relaxed);
    }
}

pub(crate) fn alias_scratch_bytes() -> u64 {
    ALIAS_BYTES.load(std::sync::atomic::Ordering::Relaxed)
}

pub(crate) fn alias_scratch_line() {
    let bytes = alias_scratch_bytes();
    if bytes != 0 {
        tracing::info!(owned_allocation_bytes = bytes, "shared Direct texture alias scratch");
    }
}

impl AliasCopies {
    fn scratch(&mut self, host: &crate::host::Host, bytes: u64) -> Option<Arc<AliasScratch>> {
        let previous_bytes = match &self.scratch {
            Some(scratch) if scratch.capacity >= bytes => return Some(scratch.clone()),
            Some(scratch) => scratch.capacity,
            None => 0,
        };
        // Geometric growth limits the number of superseded allocations.
        // If rounding fails under pressure, try just the requested bytes.
        let rounded = bytes.checked_next_power_of_two().unwrap_or(bytes).max(64 << 10);
        let scratch = AliasScratch::new(host, rounded).or_else(|| {
            if rounded == bytes { None } else { AliasScratch::new(host, bytes) }
        })?;
        let capacity = scratch.capacity;
        crate::host::name(&scratch.buffer, || format!("Direct alias scratch ({capacity} bytes)"));
        tracing::info!(previous_bytes, capacity, required_bytes = bytes, "shared alias scratch grew");
        self.scratch = Some(scratch.clone());
        Some(scratch)
    }
}

impl Through {
    fn new(
        host: &crate::host::Host,
        placed: This,
        from: &crate::resource::HostTexture,
        to: &crate::resource::HostTexture,
        previous: Option<&Self>,
    ) -> Option<Self> {
        // SAFETY: the owners of both live textures are held by the caller.
        let descs = unsafe { [from.texture.GetDesc(), to.texture.GetDesc()] };
        let count = |d: &D3D12_RESOURCE_DESC| {
            let layers = if d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D {
                1
            } else {
                u32::from(d.DepthOrArraySize)
            };
            u32::from(d.MipLevels) * layers
        };
        let parts = count(&descs[0]);
        if parts == 0 || parts > ALIAS_PARTS || parts != count(&descs[1]) {
            return None;
        }
        let mut rows = [(); 2].map(|()| vec![D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); parts as usize]);
        let mut bytes = [0u64; 2];
        for i in 0..2 {
            // SAFETY: the output holds `parts` layouts from this description.
            unsafe {
                host.device.GetCopyableFootprints(
                    &descs[i], 0, parts, 0, Some(rows[i].as_mut_ptr()), None, None, Some(&mut bytes[i]),
                );
            }
        }
        let alike = rows[0].iter().zip(&rows[1]).all(|(a, b)| {
            let (fa, fb) = (a.Footprint, b.Footprint);
            a.Offset == b.Offset
                && (fa.Width, fa.Height, fa.Depth, fa.RowPitch)
                    == (fb.Width, fb.Height, fb.Depth, fb.RowPitch)
        });
        if bytes[0] == 0 || bytes[0] == u64::MAX || bytes[0] != bytes[1] || !alike {
            return None;
        }
        tracing::info!(
            view = ?placed,
            texture = from.serial,
            destination = to.serial,
            source_reselected = previous.is_some_and(|old| old.versions[0] != from.serial),
            destination_remade = previous.is_some_and(|old| old.versions[1] != to.serial),
            footprint_bytes = bytes[0],
            width = descs[0].Width,
            height = descs[0].Height,
            parts,
            written_as = descs[0].Format.0,
            read_as = descs[1].Format.0,
            "a view placed in the memory of a texture the host writes, in another format: read from that texture by a copy on the host"
        );
        let [written, read] = rows;
        Some(Self {
            versions: [from.serial, to.serial],
            bytes: bytes[0],
            parts: written.into_iter().zip(read).collect(),
        })
    }
}

/// Propagates the GPU author's bytes to a placed view without CPU readback.
/// Returns false when the existing title-memory fallback must be used.
pub(crate) fn alias(list: &HostList, placed: This) -> bool {
    const TARGET_OR_UNORDERED: u32 = 0x4 | 0x8;
    const COPY_DEST: u32 = 0x400;
    const COPY_SOURCE: u32 = 0x800;
    let Some(from) = crate::resource::alias_source(placed) else { return false };
    // The alias is copied level by level, from the first level.
    crate::resource::want_level(placed, 0);
    let Some(to) = crate::resource::host_copy(placed) else { return false };
    let Some(host) = host() else { return false };
    let versions = [from.serial, to.serial];
    let (through, scratch) = {
        let mut copies = THROUGH.lock().unwrap_or_else(|e| e.into_inner());
        let copies = copies.get_or_insert_with(AliasCopies::default);
        let through = match copies.plans.entry(placed as usize) {
            std::collections::hash_map::Entry::Occupied(mut entry) => {
                if entry.get().versions != versions {
                    let Some(next) = Through::new(host, placed, &from, &to, Some(entry.get())) else { return false };
                    entry.insert(Arc::new(next));
                }
                entry.get().clone()
            }
            std::collections::hash_map::Entry::Vacant(entry) => {
                let Some(next) = Through::new(host, placed, &from, &to, None) else { return false };
                entry.insert(Arc::new(next)).clone()
            }
        };
        let Some(scratch) = copies.scratch(host, through.bytes) else { return false };
        (through, scratch)
    };
    // Source state changes still force refresh. First use of a different
    // source need not emit a transition here, so identities matter as well.
    let first = list.alias_changed(placed as usize, &to, from.serial);
    let before = list.transition_copy(&from, COPY_SOURCE);
    if !first && before.is_none() {
        return true;
    }
    list.transition_copy(&to, COPY_DEST);
    let part = |texture: &ID3D12Resource, index: usize| D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: a borrowed pointer the location never releases.
        pResource: unsafe { std::mem::transmute_copy(texture) },
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            SubresourceIndex: index as u32,
        },
    };
    let buffer = &scratch.buffer;
    let rows = |row: &D3D12_PLACED_SUBRESOURCE_FOOTPRINT| D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: as above.
        pResource: unsafe { std::mem::transmute_copy(buffer) },
        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            PlacedFootprint: *row,
        },
    };
    let (common, read, written) = (
        D3D12_RESOURCE_STATE_COMMON,
        D3D12_RESOURCE_STATE_COPY_SOURCE,
        D3D12_RESOURCE_STATE_COPY_DEST,
    );
    #[cfg(feature = "diagnostics")]
    list.note_op(|| format!("alias copy of host {} into {placed:?}", from.serial));
    // SAFETY: an open Direct list and live resources. Every scratch use
    // transitions the same subresource COMMON -> DEST -> SOURCE -> COMMON
    // around the whole transfer. Distinct lists can be recorded in any
    // order: their scratch dependencies follow execution on the same queue.
    unsafe {
        list.list
            .ResourceBarrier(&[crate::host::transition(buffer, common, written)]);
        for (index, (of_written, _)) in through.parts.iter().enumerate() {
            list.list
                .CopyTextureRegion(&rows(of_written), 0, 0, 0, &part(&from.texture, index), None);
        }
        list.list
            .ResourceBarrier(&[crate::host::transition(buffer, written, read)]);
        for (index, (_, of_read)) in through.parts.iter().enumerate() {
            list.list
                .CopyTextureRegion(&part(&to.texture, index), 0, 0, 0, &rows(of_read), None);
        }
        list.list
            .ResourceBarrier(&[crate::host::transition(buffer, read, common)]);
    }
    // Growth may replace the global reference before this list is submitted.
    list.keep_alias_scratch(scratch);
    list.note_texture_alias_copy(to.serial);
    // Invalidate across lists too, in execution rather than recording
    // order. A discarded list never overwrites the native allocation.
    let holds = to.holds.clone();
    list.defer_host(move || *holds.lock().unwrap_or_else(|e| e.into_inner()) = Contents::default());
    // A draw that also writes the source (a view of it handled before
    // this one) needs it in that state again; the next read of the alias
    // then copies once more, as it must after a write.
    if let Some(before) = before
        && before & TARGET_OR_UNORDERED != 0
    {
        list.transition_copy(&from, before);
    }
    true
}

/// Since the last frame-rate line, exact refreshes (for a bake) that found
/// the runtime remapping title memory ([`exact_unlocked`]): read whole
/// through the kernel without waiting, and those that had to wait (a page
/// was not there).
pub(crate) static EXACT_UNLOCKED: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// Whether an exact refresh (the uploads before a bake, `BAKING`) that
/// finds the runtime remapping title memory first reads the texture whole
/// through the kernel, and waits for the remapping to end only if a page of
/// it is not there (`VICTORY_EXACT_NO_WAIT=0`: it always waits, as before).
/// A read through the kernel that succeeds got every byte as title memory
/// holds it at that moment, which is what waiting gave; it fails, rather
/// than reading something else, where a page is away. Waiting made the
/// texture refreshes of a cutscene second 866 ms a frame, 808 of them
/// waiting for title memory to hold still (diag run of 2026-11-26 15:58).
fn exact_unlocked() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_EXACT_NO_WAIT").is_none_or(|v| v != "0"))
}

/// Since the last frame-rate line, of texture refreshes on every thread, in
/// microseconds: waiting for the texture's own lock (another thread is
/// refreshing the same texture), asking the write watch and the guards,
/// waiting for title memory to hold still (the lock the runtime takes
/// alone while it remaps, `crate::watch::title_memory_reading`), and the
/// refreshes in all.
///
/// While the world streams in, the frame line's "textures" is seconds a
/// frame in some runs and tenths in others for the same megabytes (2,566
/// ms for 110 MB in run 93, 314 ms for 132 MB in run 91; before these
/// counters, runs 81, 83, 85 and 94 each had lines of 1.5-2.9 s), and the
/// submitting thread is not running while it lasts (run 93: 240-310 ms of
/// its own time a frame beside 1,100-1,800 ms of "textures"): it waits.
/// These say for what.
pub(crate) static REFRESH_WAITS: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// `f`'s result, its time added to [`REFRESH_WAITS`]' place `slot`.
fn waited<T>(slot: usize, f: impl FnOnce() -> T) -> T {
    let started = std::time::Instant::now();
    let out = f();
    REFRESH_WAITS[slot].fetch_add(started.elapsed().as_micros() as u64, std::sync::atomic::Ordering::Relaxed);
    out
}

thread_local! {
    /// Room to read a texture's memory into: one buffer per submitting
    /// thread. Each texture kept its own, a second copy in memory of every
    /// write-watched or partly mapped texture ever sampled, for the run.
    static READ: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Calls `f` with `size` bytes of this thread's read buffer (their
/// contents are whatever the last texture left).
fn with_read<R>(size: usize, f: impl FnOnce(&mut [u8]) -> R) -> R {
    READ.with(|read| {
        let mut read = read.borrow_mut();
        if read.len() < size {
            read.resize(size, 0);
        }
        f(&mut read[..size])
    })
}

/// Calls `f` with the `size` bytes of title memory at `memory`, read
/// through the kernel into this thread's read buffer; pages that are not
/// there read as zeros. The bytes are those a read in place would see.
#[cfg(test)]
fn with_title<R>(memory: *const u8, size: usize, f: impl FnOnce(&[u8]) -> R) -> R {
    with_read(size, |read| {
        crate::host::copy_mapped(read.as_mut_ptr(), memory, size, false);
        f(read)
    })
}

/// Staging buffers alive (also those only a list still holds) and their
/// bytes.
static STAGED: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

pub(crate) fn live_staging_bytes() -> u64 {
    STAGED[1].load(std::sync::atomic::Ordering::Relaxed)
}

impl Drop for Staging {
    fn drop(&mut self) {
        use std::sync::atomic::Ordering::Relaxed;
        STAGED[0].fetch_sub(1, Relaxed);
        STAGED[1].fetch_sub(self.bytes, Relaxed);
    }
}

/// For the memory line: staging buffers alive, their bytes, and how many
/// of them their texture still has (the others wait for a list's reset).
#[cfg(feature = "diagnostics")]
pub(crate) fn memory() -> [u64; 3] {
    use std::sync::atomic::Ordering::Relaxed;
    let kept = STAGING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map_or(0, |map| map.len() as u64);
    [STAGED[0].load(Relaxed), STAGED[1].load(Relaxed), kept]
}

/// Staging buffers let go as idle since the start, and their bytes.
static LET_GO: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// For the memory line: staging buffers let go as idle, and their bytes.
#[cfg(feature = "diagnostics")]
pub(crate) fn let_go() -> [u64; 2] {
    use std::sync::atomic::Ordering::Relaxed;
    [LET_GO[0].load(Relaxed), LET_GO[1].load(Relaxed)]
}

/// Lets go of the staging buffers no list recorded a use of for `IDLE_MS`
/// and `IDLE_FRAMES` frames and no list holds: a staging buffer is system memory the size of its
/// texture, kept so that an unchanged texture is not uploaded again, and
/// those of textures no longer sampled were kept for the run (2,246 of
/// them, 2.1 GB, at the end of run 24). The next list that samples such a
/// texture makes a staging buffer anew, detiles and uploads once more.
/// Called before a submission starts, by the thread that submits.
pub(crate) fn let_go_idle() {
    use std::sync::atomic::Ordering::Relaxed;
    const IDLE_FRAMES: u64 = 4;
    let mut map = STAGING.lock().unwrap_or_else(|e| e.into_inner());
    let Some(map) = map.as_mut() else {
        return;
    };
    if map.is_empty() {
        return;
    }
    let idle_ms = crate::host::ram_idle_ms(crate::residency::headroom());
    // A list that recorded an upload or a check holds the staging until it
    // is reset: one only the table holds is named by no list, recorded or
    // running.
    let (mut went, mut bytes) = (0u64, 0u64);
    map.retain(|_, s| {
        let keep = Arc::strong_count(s) > 1
            || !crate::host::long_ago(s.used.load(Relaxed), idle_ms, IDLE_FRAMES);
        if !keep {
            LET_GO[0].fetch_add(1, Relaxed);
            LET_GO[1].fetch_add(s.bytes, Relaxed);
            went += 1;
            bytes += s.bytes;
        }
        keep
    });
    if went > 0 {
        crate::host::trail(|| format!("sweep: {went} staging buffers of textures let go ({} KiB), held by no list", bytes >> 10));
    }
}

/// Textures the host GPU wrote by a copy or resolve: their contents are on
/// the host, not in title memory, which stays as it was.
static HOST_WRITTEN: Mutex<Option<std::collections::HashSet<usize>>> = Mutex::new(None);

/// A host copy or resolve writes `resource`.
pub(crate) fn host_written(resource: This) {
    let new = {
        let mut set = HOST_WRITTEN.lock().unwrap_or_else(|e| e.into_inner());
        set.get_or_insert_with(Default::default).insert(resource as usize)
    };
    // Diagnostics (run 177): where its title memory is, for placed views
    // the title reads that memory through ([`placed_in_host_written`]).
    if new && let Some((at, desc)) = crate::resource::texture_memory(resource) {
        // SAFETY: 56 bytes in the description's layout.
        let words = unsafe { std::ptr::from_ref(&desc).cast::<[u32; 14]>().read_unaligned() };
        let bytes = crate::resource::placed_bytes(&words).unwrap_or(0);
        if !at.is_null() && bytes > 0 {
            HOST_WRITTEN_AT
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(at as u64, (bytes, words[4], words[6], words[7], words[8], resource as usize));
        }
    }
}

/// The title memory of textures the host copied into, by address: bytes
/// and description words 4, 6, 7 and 8 (width, height, layers and levels,
/// format).
static HOST_WRITTEN_AT: Mutex<std::collections::BTreeMap<u64, (u64, u32, u32, u32, u32, usize)>> =
    Mutex::new(std::collections::BTreeMap::new());

/// A texture the title placed at `address` (description words `desc`) was
/// made: says so once if it lies in the memory of a texture the host
/// copied into ([`host_written`]). Its own host copy is filled from title
/// memory, which the copy never reached: the copied texels are on the
/// card in the other texture, where no shader that reads this view finds
/// them.
pub(crate) fn placed_in_host_written(address: u64, desc: &[u32; 14]) {
    let hit = {
        let map = HOST_WRITTEN_AT.lock().unwrap_or_else(|e| e.into_inner());
        map.range(..=address)
            .next_back()
            .filter(|(at, d)| address < **at + d.0)
            .map(|(at, d)| (*at, *d))
    };
    if let Some((at, (bytes, width, height, layers_levels, format, _))) = hit {
        static SAID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        if SAID.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 200 {
            tracing::warn!(
                view_address = format_args!("{address:#x}"),
                view_offset = address - at,
                view_width = desc[4],
                view_height = desc[6],
                view_layers_levels = format_args!("{:#x}", desc[7]),
                view_format = desc[8],
                copied_address = format_args!("{at:#x}"),
                copied_bytes = bytes,
                copied_width = width,
                copied_height = height,
                copied_layers_levels = format_args!("{layers_levels:#x}"),
                copied_format = format,
                "HERO LEAD: a placed texture view lies in the memory of a texture the host copied into: it is filled from title memory, which the copy never reached"
            );
        }
    }
}

/// Whether the host GPU wrote `resource` by a copy or resolve
/// ([`host_written`]): its host copy cannot be made again from title
/// memory.
pub(crate) fn host_wrote(resource: usize) -> bool {
    HOST_WRITTEN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|set| set.contains(&resource))
}

/// The title released a resource.
pub(crate) fn forget(resource: usize) {
    let mut map = STAGING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(map) = map.as_mut() {
        map.remove(&resource);
    }
    let mut set = HOST_WRITTEN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(set) = set.as_mut() {
        set.remove(&resource);
    }
    // Its memory may be given to other textures now (run 177: most of the
    // "HERO LEAD" lines were views in memory a released texture had held).
    HOST_WRITTEN_AT.lock().unwrap_or_else(|e| e.into_inner()).retain(|_, d| d.5 != resource);
    let mut through = THROUGH.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(through) = through.as_mut() {
        through.plans.remove(&resource);
    }
}

/// Whether `resource`'s host copy takes its contents from title memory:
/// a texture the host GPU does not render to or write.
pub(crate) fn title_written(texture: &ID3D12Resource) -> bool {
    const TARGET_DEPTH_UNORDERED: i32 = 0x7;
    // SAFETY: a live resource.
    unsafe { texture.GetDesc() }.Flags.0 & TARGET_DEPTH_UNORDERED == 0
}

/// Records, once per list, the copy of `resource`'s staging buffer into
/// its host copy, and the detiling that refreshes the staging buffer at
/// submission if the memory changed. Leaves the texture in the copy
/// destination state.
pub(crate) fn upload(list: &HostList, resource: This, _texture: &ID3D12Resource) {
    upload_from(list, resource, 0);
}

thread_local! {
    /// The thread records uploads for a draw that bakes from them.
    pub(crate) static BAKING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether the thread is recording an upload for a texture picked by
    /// index (`Some` while active, carrying the draw caller's mapping estimate).
    pub(crate) static PICKING: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// Whether a staging buffer made for one upload of a texture picked by index
/// is filled without asking the write watch and the guards
/// (`VICTORY_TEXTURE_ONCE=0`: with, as before). What they say is for the next
/// refresh, and there is none: the buffer goes with the upload. Asking guards
/// the texture's blocks (a change of protection, under the lock every other
/// refresh wants), and the title's next write there faults to open them.
fn once() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_TEXTURE_ONCE").is_none_or(|v| v != "0"))
}

/// A 128-bit digest of `bytes`, to tell a texture's memory changed: four
/// lanes of folded multiplications over 64 bytes at a time. (Not a
/// cryptographic one, which took 0.27 ms a megabyte, four times the detiling
/// it was to spare; nobody makes up textures to collide.)
pub(crate) fn digest(bytes: &[u8]) -> Digest {
    const K: [u64; 8] = [
        0xa076_1d64_78bd_642f,
        0xe703_7ed1_a0b4_28db,
        0x8ebc_6af0_9c88_c6e3,
        0x5899_65cc_7537_4cc3,
        0x1d8e_4e27_c47d_124f,
        0xeb44_acca_b455_d165,
        0x9e37_79b9_7f4a_7c15,
        0xc2b2_ae3d_27d4_eb4f,
    ];
    let fold = |a: u64, b: u64| {
        let p = u128::from(a) * u128::from(b);
        p as u64 ^ (p >> 64) as u64
    };
    let word = |b: &[u8]| {
        let mut w = [0; 8];
        w[..b.len()].copy_from_slice(b);
        u64::from_le_bytes(w)
    };
    let mut lanes = [K[0], K[1], K[2], K[3]];
    let mut step = |block: &[u8; 64]| {
        for (i, lane) in lanes.iter_mut().enumerate() {
            let a = word(&block[16 * i..16 * i + 8]);
            let b = word(&block[16 * i + 8..16 * i + 16]);
            // (What went in is added again: a product with a factor of zero
            // forgets neither the lane nor the block.)
            *lane = fold(a ^ K[4 + i], b ^ *lane).wrapping_add(a.rotate_left(23) ^ lane.rotate_left(41)) ^ b;
        }
    };
    let mut blocks = bytes.chunks_exact(64);
    for block in &mut blocks {
        step(block.try_into().unwrap_or(&[0; 64]));
    }
    let rest = blocks.remainder();
    let mut last = [0u8; 64];
    last[..rest.len()].copy_from_slice(rest);
    step(&last);
    let len = bytes.len() as u64;
    let low = fold(lanes[0] ^ K[1], lanes[1] ^ len) ^ fold(lanes[2] ^ K[3], lanes[3] ^ K[5]);
    let high = fold(lanes[0].rotate_left(32) ^ K[6], lanes[2] ^ len) ^ fold(lanes[1].rotate_left(32) ^ K[7], lanes[3] ^ K[2]);
    Digest(u128::from(low) << 64 | u128::from(high))
}

/// See [`digest`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Digest(u128);

/// Mip suffixes prepared by one recording for one native allocation.
/// A deferred refresh is not a copy, and neither is a GPU completion receipt.
pub(crate) struct UploadCoverage {
    checked_from: u32,
    copied_from: u32,
}

impl Default for UploadCoverage {
    fn default() -> Self {
        Self { checked_from: u32::MAX, copied_from: u32::MAX }
    }
}

impl UploadCoverage {
    pub(crate) fn covers(&self, first: u32, needs_copy: bool) -> bool {
        let covered = if needs_copy { self.copied_from } else { self.checked_from };
        covered != u32::MAX && covered <= first
    }

    pub(crate) fn include(&mut self, first: u32, copied: bool) {
        self.checked_from = self.checked_from.min(first);
        if copied {
            self.copied_from = self.copied_from.min(first);
        }
    }
}

/// Whether `list` scheduled a copy of the requested mip suffix to the
/// texture's current native allocation. A newer staging entry proves nothing.
pub(crate) fn upload_listed(list: &HostList, resource: This, first: u32) -> bool {
    let first = if crate::resource::held_only() { first } else { 0 };
    crate::resource::made_copy(resource).is_some_and(|copy| {
        copy.base <= first && list.texture_upload_covers(copy.serial, first, true)
    })
}

pub(crate) fn upload_from(list: &HostList, resource: This, first: u32) {
    let first = if crate::resource::held_only() { first } else { 0 };
    let host_written = HOST_WRITTEN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|set| set.contains(&(resource as usize)));
    // shortcut: a texture the host copied into keeps the host's contents
    // even if the title later writes its memory too.
    if host_written {
        return;
    }
    // The generic use marker still informs partial-copy initialization even
    // when staging fails. It cannot certify work for a later sampling draw.
    let _ = list.first_use(resource as usize);
    let Some(copy) = crate::resource::host_copy(resource) else {
        return;
    };
    let baking = BAKING.get();
    if list.texture_upload_covers(copy.serial, first.max(copy.base), baking) {
        return;
    }
    let Some(staging) = staging(resource, &copy, first) else {
        return;
    };
    let uploaded_first = staging.first;
    use std::sync::atomic::Ordering::Relaxed;
    if baking {
        staging.exact.store(true, Relaxed);
    }
    if PICKING.get().is_none() {
        // A draw samples it through a table: kept and checked from here on.
        staging.once.store(false, Relaxed);
    }
    staging.used.store(crate::host::moment(), Relaxed);
    // The video decoder cycles CPU-written linear plane buffers. Keep a
    // dedicated per-list upload buffer through the list's GPU fence so
    // concurrent frames never overwrite each other or stall on staging hashes.
    if staging.movie_plane() {
        let (at, len) = staging.memory();
        let footprint = staging.footprints[0].Footprint;
        let pitch = footprint.RowPitch as usize;
        let bytes = pitch * staging.rows[0] as usize;
        let plane = staging.clone();
        let Some(source) = list.plane_upload(bytes as u64, (at, len), move |dst| {
            fill_plane(&plane.layout, at, len, dst, bytes, pitch);
        }) else {
            crate::residency::note_staging_deferred();
            once!("no upload buffer for a CPU-written movie plane");
            return;
        };
        record_upload(list, resource, &copy, &staging, &source, 0);
        staging.uploaded.store(true, Relaxed);
        list.note_texture_upload(copy.serial, uploaded_first, true);
        return;
    }
    // The host texture has the staging buffer's contents: only the check
    // at submission is left, and what it finds changed the next list that
    // samples the texture uploads (a frame late where every list of the
    // frame was recorded before that check). During a one-shot bake we
    // always record the copy so any change found at submission lands in
    // VRAM before the bake draw executes.
    if !baking && staging.current() && !list.texture_alias_listed(copy.serial) {
        #[cfg(feature = "diagnostics")]
        crate::copystat::add(crate::copystat::C::TexSkipped, 1);
        list.defer_texture(staging);
        list.note_texture_upload(copy.serial, uploaded_first, false);
        return;
    }
    #[cfg(feature = "diagnostics")]
    crate::copystat::add(crate::copystat::C::TexUploads, 1);
    record_upload(list, resource, &copy, &staging, &staging.buffer, staging.base);
    // The host serializes submission preparation. Mark the writer in list
    // order, but publish its digest only with this submission's refresh.
    let writing = staging.clone();
    list.defer_host(move || writing.copying());
    // A host copy that took the place of one with fewer levels: the slots
    // that show that one are made again once this upload has run.
    if staging.first == staging.level0 && copy.grown.load(Relaxed) {
        let start = staging.memory as u64;
        let grown = copy.clone();
        list.defer_host(move || {
            if grown.grown.swap(false, Relaxed) {
                crate::descriptor::host::texture_grown_after(start, grown.serial);
            }
        });
    }
    // Once per submission however many of its lists sample the texture.
    list.defer_texture(staging);
    list.note_texture_upload(copy.serial, uploaded_first, true);
}

fn record_upload(
    list: &HostList,
    _resource: This,
    copy: &Arc<crate::resource::HostTexture>,
    staging: &Staging,
    source: &ID3D12Resource,
    base: u64,
) {
    use std::sync::atomic::Ordering::Relaxed;
    const COPY_DEST: u32 = 0x400;
    let texture = &copy.texture;
    // A texture cut from a block may lie where another did: what the card
    // holds of that one is done with before the first upload into this one.
    if crate::pool::on() && !staging.uploaded.load(Relaxed) {
        let aliasing = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_ALIASING,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Aliasing: std::mem::ManuallyDrop::new(D3D12_RESOURCE_ALIASING_BARRIER {
                    pResourceBefore: std::mem::ManuallyDrop::new(None),
                    // SAFETY: a borrowed pointer the barrier never releases.
                    pResourceAfter: unsafe { std::mem::transmute_copy(texture) },
                }),
            },
        };
        // SAFETY: an open list and a live texture.
        unsafe { list.list.ResourceBarrier(&[aliasing]) };
    }
    // Transition and retain the same native allocation the staging describes.
    let _before = list.transition_copy(copy, COPY_DEST);
    #[cfg(feature = "diagnostics")]
    if _before.is_some() {
        list.mark_between(crate::host::between::OUR_BARRIER);
    }
    // The staging/plane upload buffer lives until the list is reset.
    for (i, footprint) in staging.footprints.iter().enumerate() {
        #[cfg(feature = "diagnostics")]
        {
            let f = footprint.Footprint;
            // SAFETY: live resources.
            let (gpu, d) = unsafe { (source.GetGPUVirtualAddress(), texture.GetDesc()) };
            let len = u64::from(f.RowPitch) * u64::from(staging.rows[i]) * u64::from(f.Depth);
            list.note_read(
                || {
                    format!(
                        "texture upload {_resource:?} ({}x{}x{} f{} mips {}) sub {i} of {} from staging {gpu:#x}+{:#x}: offset {:#x} {}x{}x{} pitch {}",
                        d.Width,
                        d.Height,
                        d.DepthOrArraySize,
                        d.Format.0,
                        d.MipLevels,
                        staging.footprints.len(),
                        staging.size,
                        base + footprint.Offset,
                        f.Width,
                        f.Height,
                        f.Depth,
                        f.RowPitch
                    )
                },
                (gpu + base + footprint.Offset, len),
            );
        }
        let to = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: a borrowed pointer the location never releases.
            pResource: unsafe { std::mem::transmute_copy(texture) },
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                SubresourceIndex: staging.first - staging.level0 + i as u32,
            },
        };
        let from = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: as above.
            pResource: unsafe { std::mem::transmute_copy(source) },
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: base + footprint.Offset,
                    ..*footprint
                },
            },
        };
        // SAFETY: an open list; both locations name live resources.
        unsafe { list.list.CopyTextureRegion(&to, 0, 0, 0, &from, None) };
    }
}

fn fill_plane(
    layout: &victory_formats::texture::Layout,
    at: usize,
    len: usize,
    dst: usize,
    bytes: usize,
    pitch: usize,
) {
    let _pin = crate::watch::title_memory_reading();
    // SAFETY: the list owns this full upload allocation until its GPU work completes.
    let out = unsafe { std::slice::from_raw_parts_mut(dst as *mut u8, bytes) };
    let mip = &layout.mips[0];
    if mip.offset == 0
        && mip.pitch as usize * layout.desc.element_bytes as usize == pitch
        && bytes <= len
        && crate::host::read_into(at as *const _, out)
    {
        return;
    }
    with_read(len, |read| {
        crate::host::copy_mapped(read.as_mut_ptr(), at as *const u8, len, false);
        if let Err(error) = layout.detile(read, 0, 0, out, pitch, bytes) {
            out.fill(0);
            once!("could not copy the linear plane into the list's upload buffer: {error:?}");
        }
    });
}

/// Records copies of zeros into every subresource of `texture`, which is in
/// the copy destination state.
pub(crate) fn zeros(list: &HostList, host: &crate::host::Host, texture: &ID3D12Resource) {
    // SAFETY: a live resource.
    let d = unsafe { texture.GetDesc() };
    let layers = if d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D { 1 } else { u32::from(d.DepthOrArraySize) };
    let count = u32::from(d.MipLevels) * layers;
    let mut footprints = vec![D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); count as usize];
    let mut bytes = 0u64;
    // SAFETY: outputs for `count` subresources.
    unsafe {
        host.device
            .GetCopyableFootprints(&d, 0, count, 0, Some(footprints.as_mut_ptr()), None, None, Some(&mut bytes));
    }
    if bytes == 0 || bytes == u64::MAX {
        return;
    }
    let Some((buffer, data)) = list.upload(host, bytes) else {
        return;
    };
    // SAFETY: a mapped buffer of `bytes` bytes, just made.
    unsafe { std::ptr::write_bytes(data, 0, bytes as usize) };
    for (i, footprint) in footprints.iter().enumerate() {
        let to = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: a borrowed pointer the location never releases.
            pResource: unsafe { std::mem::transmute_copy(texture) },
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: i as u32 },
        };
        let from = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: as above; the list holds the buffer until it is reset.
            pResource: unsafe { std::mem::transmute_copy(&buffer) },
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: *footprint },
        };
        // SAFETY: an open list; both locations name live resources.
        unsafe { list.list.CopyTextureRegion(&to, 0, 0, 0, &from, None) };
    }
}

impl Staging {
    /// The title memory the texture is read from: address and bytes.
    pub(crate) fn memory(&self) -> (usize, usize) {
        (self.memory as usize, self.read)
    }

    /// The title's level and the array slice of the staging buffer's part
    /// `i`.
    fn part(&self, i: usize) -> (u32, u32) {
        let mips = self.mips - self.first;
        (self.first + i as u32 % mips, i as u32 / mips)
    }

    fn current(&self) -> bool {
        self.holds.lock().unwrap_or_else(|e| e.into_inner()).matches(self.source)
    }

    fn copying(&self) {
        self.uploaded.store(true, std::sync::atomic::Ordering::Relaxed);
        let last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        self.holds.lock().unwrap_or_else(|e| e.into_inner())
            .copying(self.source, crate::host::submissions().0, self.first, &last);
    }

    /// Detiles the texture memory into the staging buffer if it changed
    /// since the last time (and is mapped at all).
    pub(crate) fn refresh(&self) {
        use std::sync::atomic::Ordering::Relaxed;
        let started = std::time::Instant::now();
        let _texture = crate::timeline::span("a texture's refresh");
        let read = self.refresh_now();
        let preparing = &crate::host::PREPARING;
        preparing[2].fetch_add(started.elapsed().as_micros() as u64, Relaxed);
        preparing[3].fetch_add(read as u64, Relaxed);
    }

    fn movie_plane(&self) -> bool {
        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8_UNORM;
        let desc = &self.layout.desc;
        desc.dimension == victory_formats::texture::Dimension::Tex2d
            && desc.swizzle.0 == 0
            && desc.depth == 1
            && desc.mips == 1
            && desc.samples == 1
            && self.footprints.len() == 1
            && self.footprints[0].Offset == 0
            && self.footprints[0].Footprint.Format == DXGI_FORMAT_R8_UNORM
    }

    /// Returns the bytes of title memory read.
    fn refresh_now(&self) -> usize {
        let whole = std::time::Instant::now();
        let mut last = waited(0, || self.last.lock().unwrap_or_else(|e| e.into_inner()));
        let read = self.refresh_timed(&mut last);
        // A successful unchanged check is also valid in this submission.
        let submission = crate::host::submissions().0;
        if last.checked.is_some() {
            last.checked = Some(submission);
        }
        self.holds.lock().unwrap_or_else(|e| e.into_inner())
            .refreshed(self.source, submission, self.first, &last);
        REFRESH_WAITS[3].fetch_add(whole.elapsed().as_micros() as u64, std::sync::atomic::Ordering::Relaxed);
        read
    }

    fn refresh_timed(&self, last: &mut Last) -> usize {
        let size = self.read;
        let start = self.memory as usize;
        let exact = self.exact.swap(false, std::sync::atomic::Ordering::Relaxed);
        let alone = self.once.load(std::sync::atomic::Ordering::Relaxed);
        if alone && !exact && last.hash.is_some() {
            return 0;
        }
        if !alone && let Some((now, written)) = waited(1, || crate::watch::writes(start, start + size, false)) {
            if !exact && last.asked != 0 && written.iter().all(|&(_, w)| w <= last.asked) {
                return 0;
            }
            last.asked = now;
            // Read through the copy, which stands unmapped pages: memory of
            // big pools is too slow to ask page by page.
            with_read(size, |read| {
                crate::host::copy_mapped(read.as_mut_ptr(), self.memory, size, false);
                self.detile(last, read, None);
            });
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::TexWatched, size as u64);
            return size;
        }
        // View memory has no write-watch, and a texture there was hashed
        // whole at every check: 229 MB and 51 ms a frame in a gameplay view
        // where two textures change (run 58). It is guarded now, as buffers
        // in view memory are: a write of the title's to it faults once and
        // is noted, a mapping is announced by the runtime. While neither
        // happened the texture is as it was. What the guard cannot see (a
        // write to the same pages through another view) is still found by
        // the hash, which is taken every eighth frame only, by the
        // texture's address, so the textures take turns.
        // `VICTORY_TEXTURE_GUARD=0` hashes at every check, as before.
        static GUARD: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        // The guard saw no write: a change the hash finds came another way.
        let mut blind = false;
        if !alone
            && *GUARD.get_or_init(|| std::env::var_os("VICTORY_TEXTURE_GUARD").is_none_or(|v| v != "0"))
            && let Some((now, written)) = waited(1, || crate::watch::writes(start, start + size, true))
        {
            const HASH_EVERY: u64 = 8;
            let unwritten = last.asked != 0 && written.iter().all(|&(_, w)| w <= last.asked);
            last.asked = now;
            let frame = crate::frame::current();
            let turn = frame
                .wrapping_add((start >> 16) as u64)
                .is_multiple_of(HASH_EVERY);
            // A texture starts hot: one written that way from its first
            // frames on changes before the hash has ever caught it.
            if last.hot_until == 0 {
                last.hot_until = frame + HOT_FRAMES;
            }
            let hot = hot_textures() && frame < last.hot_until;
            if !exact && unwritten && !turn && !hot {
                return 0;
            }
            blind = unwritten;
        }
        // A change the guard did not see: hashed at every check for a while.
        let found_blind = |last: &mut Last| {
            if blind && hot_textures() {
                last.hot_until = crate::frame::current() + HOT_FRAMES;
                #[cfg(feature = "diagnostics")]
                crate::copystat::add(crate::copystat::C::TexHot, 1);
            }
        };
        // From here on the texture's memory may be read in place. Held until
        // that read is done: the runtime changes what title memory shows
        // only with this taken alone, so what `committed` finds mapped
        // stays mapped (see `crate::watch::title_memory_reading`; without
        // it a page went between the asking and the read in runs 71 and
        // 74).
        let _mapped = if exact && exact_unlocked() {
            match crate::watch::title_memory_reading_now() {
                Some(mapped) => mapped,
                None => match self.refresh_exact_unlocked(last, size) {
                    Some(read) => {
                        if read {
                            found_blind(last);
                        }
                        return size;
                    }
                    None => waited(2, crate::watch::title_memory_reading),
                },
            }
        } else {
            waited(2, crate::watch::title_memory_reading)
        };
        if !committed(self.memory, size) {
            // Partly mapped: a streamed texture with only some mips' pages
            // there, the usual state while it streams in. Read through the
            // copy, which stands unmapped pages (zeros), and upload what
            // is there; nothing at all mapped changes nothing.
            // shortcut: read again at most every 30 frames (reading around
            // unmapped pages is slow, and nothing tells us when pages
            // arrive): a mip that streams in shows up to 30 frames late.
            let frame = crate::frame::current();
            if !exact && last.partial.is_some_and(|at| frame < at + 30) {
                return 0;
            }
            last.partial = Some(frame);
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::TexHashed, size as u64);
            let changed = with_read(size, |read| {
                // A mapped zero page is data, not a hole. Never certify a
                // zero hash while leaving old nonzero texels in staging.
                if crate::host::read_there(self.memory, read) == 0 {
                    return false;
                }
                let hash = digest(read);
                if last.hash == Some(hash) {
                    return false;
                }
                self.detile(last, read, Some(hash));
                true
            });
            #[cfg(feature = "diagnostics")]
            if changed {
                crate::copystat::add(crate::copystat::C::TexChanged, size as u64);
            }
            if changed {
                found_blind(last);
            }
            return size;
        }
        // SAFETY: committed memory of the texture's layout size, and it
        // stays committed while `_mapped` is held.
        let tiled = unsafe { std::slice::from_raw_parts(self.memory, size) };
        let hash = digest(tiled);
        #[cfg(feature = "diagnostics")]
        crate::copystat::add(crate::copystat::C::TexHashed, size as u64);
        if last.hash == Some(hash) {
            return size;
        }
        found_blind(last);
        self.detile(last, tiled, Some(hash));
        #[cfg(feature = "diagnostics")]
        crate::copystat::add(crate::copystat::C::TexChanged, size as u64);
        size
    }

    /// An exact refresh (for a bake) that finds the runtime remapping
    /// title memory ([`exact_unlocked`]): the texture is read whole through
    /// the kernel, which needs no lock and fails if a page of it is not
    /// there; read, it is what title memory holds now, as a read under the
    /// lock would be. `Some(changed)` if read (and detiled if it changed),
    /// `None` if a page was missing: then the refresh waits for the lock
    /// as before.
    fn refresh_exact_unlocked(&self, last: &mut Last, size: usize) -> Option<bool> {
        use std::sync::atomic::Ordering::Relaxed;
        let mut changed = false;
        let read = with_read(size, |read| {
            if !crate::host::read_into(self.memory, read) {
                return false;
            }
            let hash = digest(read);
            if last.hash != Some(hash) {
                self.detile(last, read, Some(hash));
                changed = true;
            }
            true
        });
        EXACT_UNLOCKED[usize::from(!read)].fetch_add(1, Relaxed);
        read.then_some(changed)
    }

    /// Detiles `tiled` (the texture's memory) into the staging buffer.
    fn detile(&self, last: &mut Last, tiled: &[u8], hash: Option<Digest>) {
        self.holds.lock().unwrap_or_else(|e| e.into_inner()).staging_changed(self.source);
        #[cfg(feature = "diagnostics")]
        if tiled.iter().all(|&b| b == 0) {
            tracing::debug!(
                memory = ?self.memory,
                desc = ?self.layout.desc,
                "a sampled texture's memory is all zero (not streamed yet, or a failed BCPack read)"
            );
        }
        for (i, (footprint, &rows)) in self.footprints.iter().zip(&self.rows).enumerate() {
            let (mip, slice) = self.part(i);
            let f = footprint.Footprint;
            let pitch = f.RowPitch as usize;
            // The last row of the last subresource is not padded to its pitch
            // (VIctory 4fc9d70): to the end of the buffer at most, where a
            // block of the pool goes on with another texture's.
            let len = (pitch * rows as usize * f.Depth as usize)
                .min(self.bytes.saturating_sub(footprint.Offset) as usize);
            // SAFETY: the subresource's part of the mapped staging buffer.
            let linear = unsafe {
                std::slice::from_raw_parts_mut(self.data.add(footprint.Offset as usize), len)
            };
            if let Err(e) =
                self.layout
                    .detile(tiled, mip, slice, linear, pitch, pitch * rows as usize)
            {
                tracing::warn!(?e, mip, slice, "texture not detiled");
                last.detiled(None, false);
                return;
            }
        }
        last.detiled(hash, true);
    }
}

/// Lets go of a title texture's staging buffer (lists that recorded an
/// upload from it hold it until they have run); the next upload makes one
/// anew.
pub(crate) fn unstage(resource: This) {
    let mut map = STAGING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(map) = map.as_mut() {
        map.remove(&(resource as usize));
    }
}

/// Where a staged title texture's memory is: address and bytes.
pub(crate) fn staged_memory(resource: This) -> Option<(u64, u64)> {
    let map = STAGING.lock().unwrap_or_else(|e| e.into_inner());
    let (at, len) = map.as_ref()?.get(&(resource as usize))?.memory();
    Some((at as u64, len as u64))
}

const FINGERPRINT_WINDOW: usize = 16 << 10;

/// Use identical windows for a live recheck and its baseline. Small
/// textures are hashed whole; larger ones contribute three windows.
fn fingerprint_windows(len: usize, mut window: impl FnMut(usize, usize) -> Digest) -> u64 {
    let size = FINGERPRINT_WINDOW;
    let mut print = 0u128;
    let mut take = |from, bytes| {
        print = print.rotate_left(37) ^ window(from, bytes).0;
    };
    if len <= 3 * size {
        take(0, len);
    } else {
        take(0, size);
        take((len / 2) & !0xfff, size);
        take(len - size, size);
    }
    (print as u64 ^ (print >> 64) as u64) | 1
}

/// A fingerprint of title memory (missing pages count as zeros).
pub(crate) fn fingerprint(at: u64, len: u64) -> u64 {
    thread_local! {
        static WINDOWS: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    WINDOWS.with(|buffer| {
        let mut buffer = buffer.borrow_mut();
        buffer.resize(3 * FINGERPRINT_WINDOW, 0);
        fingerprint_windows(len as usize, |from, bytes| {
            let window = &mut buffer[..bytes];
            window.fill(0);
            crate::host::copy_mapped(window.as_mut_ptr(), (at as usize + from) as *const u8, bytes, false);
            digest(window)
        })
    })
}

/// Whether a title texture has a staging buffer: a list recorded its
/// upload, and the lists that sample it check it at submission.
/// For the frame listing: whether a list has uploaded `resource`'s staging
/// buffer, and whether it was detiled since. None: it has none.
#[cfg(feature = "diagnostics")]
pub(crate) fn staged_state(resource: This) -> Option<(bool, bool)> {
    use std::sync::atomic::Ordering::Relaxed;
    let map = STAGING.lock().unwrap_or_else(|e| e.into_inner());
    let staging = map.as_ref()?.get(&(resource as usize))?;
    Some((staging.uploaded.load(Relaxed), !staging.current()))
}

/// An upload would bring nothing new, according to the host copy's digest.
pub(crate) fn unchanged(resource: This, first: u32) -> bool {
    compare_held(resource, first, false).is_some()
}

pub(crate) struct Unchanged {
    /// Address, length and fingerprint of the bytes compared, when required.
    pub(crate) recheck: Option<(u64, u64, u64)>,
}

/// Compare to the recorded digest. If a recheck is required, its baseline
/// must come from the same read: a second read could see an unuploaded write.
/// Missing bytes or insufficient mip coverage cannot supply a baseline.
pub(crate) fn compare_held(resource: This, first: u32, recheck: bool) -> Option<Unchanged> {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| std::env::var_os("VICTORY_TEXTURE_SAME").is_none_or(|v| v != "0")) {
        return None;
    }
    let copy = crate::resource::made_copy(resource)?;
    let (from, held) = copy.holds.lock().unwrap_or_else(|e| e.into_inner()).digest?;
    let (memory, desc) = crate::resource::texture_memory(resource)?;
    let tiled = crate::resource::texture_layout(&desc)?;
    let layout = &tiled.planes[0].layout;
    let first = crate::resource::read_from(layout, first);
    if from > first || copy.base > first {
        return None;
    }
    let size = layout.bytes_from(from) as usize;
    with_read(size, |read| {
        let got = crate::host::read_there(memory, read);
        if got == 0 || digest(read) != held {
            return None;
        }
        let recheck = if recheck {
            if got != size {
                return None;
            }
            let bytes = read.get(..layout.bytes_from(first) as usize)?;
            let print = fingerprint_windows(bytes.len(), |from, n| digest(&bytes[from..from + n]));
            Some((memory as u64, bytes.len() as u64, print))
        } else {
            None
        };
        Some(Unchanged { recheck })
    })
}

pub(crate) fn is_staged(resource: This) -> bool {
    let map = STAGING.lock().unwrap_or_else(|e| e.into_inner());
    map.as_ref().is_some_and(|map| map.contains_key(&(resource as usize)))
}

/// The bytes of a title texture's memory, and whether all of it is mapped,
/// if the texture has been staged for upload.
/// (Whether it is mapped is asked only if `ask`; else it counts as mapped.)
/// Only of a texture at an address the title mapped
/// ([`crate::resource::at_title_address`]): the memory of any other is all
/// there while it lives. The pass over textures picked by index asked it of
/// every texture object it took, 20,000-57,000 every 5 seconds, most of them
/// read through tables (a question per 256 pages: 18-111 us for 1-16 MB,
/// milliseconds when the pages had left the working set, and each such page
/// read back into it), for 66 found not all there in a whole run
/// (coolfox-20261126-223059); the pass's unattributed time went with their
/// count, 13 us each. Of one at a title address, the runtime's views of
/// physical pages answer where they cover the memory ([`all_there`]: one
/// look, under a microsecond), as they do for placed textures
/// ([`mapped_bytes`]).
pub(crate) fn staged(resource: This, ask: bool) -> Option<(u64, bool)> {
    let s = {
        let map = STAGING.lock().unwrap_or_else(|e| e.into_inner());
        // Pin the same entry while asking about title memory; neither the
        // staging buffer nor its upload mapping is used or returned here.
        map.as_ref()?.get(&(resource as usize))?.clone()
    };
    let whole = !ask || !crate::resource::at_title_address(resource) || all_there(s.memory, s.read);
    Some((s.read as u64, whole))
}

/// Whether all of `[at, at + len)` is mapped: by the runtime's views of
/// physical pages where any lies there (as [`mapped_bytes`] asks), else by
/// asking Windows ([`committed`]).
fn all_there(at: *const u8, len: usize) -> bool {
    match by_views().then(|| crate::inplace::shown_bytes(at as usize, len)).flatten() {
        Some(there) => there >= len as u64,
        None => committed(at, len),
    }
}

/// Whether how much of title memory is mapped is asked of the runtime's
/// views of physical pages first (`VICTORY_MAPPED_BY_VIEWS=0`: of Windows).
fn by_views() -> bool {
    static BY_VIEWS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *BY_VIEWS.get_or_init(|| std::env::var_os("VICTORY_MAPPED_BY_VIEWS").is_none_or(|v| v != "0"))
}

/// Whether `[at, at + len)` is committed memory (streamed textures may be
/// unmapped until their pages arrive).
pub(crate) fn committed(at: *const u8, len: usize) -> bool {
    len == 0 || readable(at as usize, len)
}

/// Checks that the kernel's pages covering `[at, at + len)` are readable
/// (`len > 0`), stopping at the first unreadable page. One question to the kernel for up to 256 pages at once
/// (`QueryWorkingSetEx`: the state of each page asked about, no walk); a
/// page not in the working set may still be there (never touched, or
/// trimmed), and a one-byte read through the kernel says.
/// A page that is committed and may not be read counts as not there, which
/// is what the callers ask for: they read or write the memory next.
fn readable(at: usize, len: usize) -> bool {
    use windows_sys::Win32::System::ProcessStatus::{K32QueryWorkingSetEx, PSAPI_WORKING_SET_EX_INFORMATION};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    const KERNEL_PAGE: usize = 4096;
    let (first, last) = (at / KERNEL_PAGE, at.saturating_add(len - 1) / KERNEL_PAGE);
    // SAFETY: plain data.
    let mut info: [PSAPI_WORKING_SET_EX_INFORMATION; 256] = unsafe { std::mem::zeroed() };
    let mut page = first;
    while page <= last {
        let n = (last - page + 1).min(info.len());
        for (i, entry) in info[..n].iter_mut().enumerate() {
            entry.VirtualAddress = ((page + i) * KERNEL_PAGE) as *mut _;
        }
        // SAFETY: `n` entries of the size given; our own process.
        let asked = unsafe {
            K32QueryWorkingSetEx(
                GetCurrentProcess(),
                info.as_mut_ptr().cast(),
                (n * size_of::<PSAPI_WORKING_SET_EX_INFORMATION>()) as u32,
            )
        } != 0;
        for (i, entry) in info[..n].iter().enumerate() {
            // Bit 0 of the answer: the page is in the working set.
            // SAFETY: plain data the query filled in.
            let valid = asked && unsafe { entry.VirtualAttributes.Flags } & 1 != 0;
            let mut byte = [0u8];
            if !valid && !crate::host::read_into(((page + i) * KERNEL_PAGE) as *const u8, &mut byte) {
                return false;
            }
        }
        page += n;
    }
    true
}

/// How many bytes of `[at, at + len)` are committed memory: all of a
/// texture that is there, some of one streaming in (its smaller mips lie
/// at the start of its memory, and their pages are mapped first), none of
/// one not there. With neither the first nor the last page committed the
/// answer is none without a look at the pages between (two queries for the
/// slots whose texture is away, which are asked again and again).
pub(crate) fn mapped_bytes(at: *const u8, len: usize) -> u64 {
    if len == 0 {
        return 0;
    }
    let start = at as usize;
    let end = start.saturating_add(len);
    // Streamed textures lie in views of physical pages, of which the runtime
    // knows which are there: one look, where the host was asked for every
    // 64 KiB of the texture (and once more for each that is not there).
    // `VICTORY_MAPPED_BY_VIEWS=0`: the host is asked, as before.
    if by_views()
        && let Some(there) = crate::inplace::shown_bytes(start, len)
    {
        return there;
    }
    if !committed(at, 1) && !committed((end - 1) as *const u8, 1) {
        return 0;
    }
    // One page checked per 64 KiB title mapping block. This estimates
    // how much arrived, not whether every byte can be read by a CPU load.
    const BLOCK: usize = 64 << 10;
    let mut there = 0;
    let mut block = start & !(BLOCK - 1);
    while block < end {
        let (lo, hi) = (block.max(start), block.saturating_add(BLOCK).min(end));
        if readable(lo, 1) {
            there += (hi - lo) as u64;
        }
        block = block.saturating_add(BLOCK);
    }
    there
}

fn staging(resource: This, copy: &crate::resource::HostTexture, first: u32) -> Option<Arc<Staging>> {
    let texture = &copy.texture;
    let mut map = STAGING.lock().unwrap_or_else(|e| e.into_inner());
    let map = map.get_or_insert_with(HashMap::new);
    if let Some(s) = map.get(&(resource as usize))
        && s.first <= first.max(copy.base)
        && s.serial == copy.serial
    {
        return Some(s.clone());
    }
    let (memory, desc) = crate::resource::texture_memory(resource)?;
    let Some(layout) = crate::resource::texture_layout(&desc).map(|t| t.planes[0].layout.clone())
    else {
        once!(
            ?desc,
            "texture contents without a console layout not uploaded"
        );
        return None;
    };
    if layout.desc.swizzle.xor() {
        once!(?desc, "texture contents in an XOR mode not uploaded");
        return None;
    }
    let host = host()?;
    // SAFETY: a live resource.
    let d = unsafe { texture.GetDesc() };
    let level0 = copy.base;
    let mips = level0 + u32::from(d.MipLevels);
    let first = crate::resource::read_from(&layout, first).max(level0).min(mips - 1);
    let read = layout.bytes_from(first) as usize;
    let count = if d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D {
        mips - first
    } else {
        (mips - first) * u32::from(d.DepthOrArraySize)
    };
    let mut footprints = vec![D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); count as usize];
    let mut rows = vec![0u32; count as usize];
    let mut total = 0;
    // SAFETY: outputs for `count` subresources.
    unsafe {
        host.device.GetCopyableFootprints(
            &d,
            first - level0,
            count,
            0,
            Some(footprints.as_mut_ptr()),
            Some(rows.as_mut_ptr()),
            None,
            Some(&mut total),
        );
    }
    // GetCopyableFootprints reports invalid input as UINT64_MAX. Never
    // round a failed query to a pool piece or map an empty range.
    if total == 0 || total > isize::MAX as u64 {
        return None;
    }
    let (piece, buffer, base, data) = match crate::pool::staging(host, total) {
        Some((piece, buffer, base, data)) => (Some(piece), buffer, base, data),
        None => {
            let speculative = PICKING.get().is_some() && !BAKING.get();
            if crate::residency::upload_refused()
                || (speculative && !crate::residency::allow_staging_growth(false))
            {
                crate::residency::note_staging_deferred();
                return None;
            }
            let Some((buffer, data)) = host.upload_buffer(total) else {
                crate::residency::note_staging_deferred();
                return None;
            };
            crate::host::name(&buffer, || {
                format!(
                    "staging of {resource:?} {}x{}x{} f{}",
                    d.Width, d.Height, d.DepthOrArraySize, d.Format.0
                )
            });
            (None, buffer, 0, data)
        }
    };
    tracing::debug!(?desc, total, "texture contents uploaded from title memory");
    STAGED[0].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    STAGED[1].fetch_add(total, std::sync::atomic::Ordering::Relaxed);
    static SOURCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let s = Arc::new(Staging {
        buffer,
        base,
        _piece: piece,
        #[cfg(feature = "diagnostics")]
        size: total,
        data,
        footprints,
        rows,
        layout,
        mips,
        first,
        level0,
        read,
        serial: copy.serial,
        source: SOURCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        holds: copy.holds.clone(),
        once: std::sync::atomic::AtomicBool::new(once() && PICKING.get().is_some()),
        bytes: total,
        memory,
        last: Mutex::default(),
        uploaded: std::sync::atomic::AtomicBool::new(false),
        used: std::sync::atomic::AtomicU64::new(crate::host::moment()),
        exact: std::sync::atomic::AtomicBool::new(BAKING.get()),
    });
    if !copy.replaced.load(std::sync::atomic::Ordering::Relaxed) {
        map.insert(resource as usize, s.clone());
    }
    Some(s)
}

#[cfg(test)]
mod upload_tests {
    use super::*;

    #[test]
    fn gfx_stage1_uploads_follow_the_last_submitted_writer() {
        let mut held = Contents::default();
        let a = Last { checked: Some(1), hash: Some(Digest(10)), ..Last::default() };
        let mut b = Last { checked: Some(2), changed: Some(2), hash: Some(Digest(20)), ..Last::default() };

        // Step::Host runs before Batch::flush: do not publish the previous digest.
        held.copying(7, 2, 3, &a);
        assert_eq!(held.digest, None);
        assert!(!held.matches(7));
        held.refreshed(7, 2, 3, &b);
        assert_eq!(held.digest, Some((3, Digest(20))));
        assert!(!held.matches(7), "keep copying a changing texture on the next list");
        b.changed = Some(1);

        // The refresh for this source already ran; a deduplicated copy
        // cannot rely on there being another refresh to publish its bytes.
        held.copying(8, 2, 0, &b);
        held.refreshed(7, 2, 3, &b);
        assert!(held.matches(8));
        assert!(!held.matches(7));
        assert_eq!(held.digest, Some((0, Digest(20))));

        // A later check without a copy updates staging alone.
        held.staging_changed(8);
        let c = Last { checked: Some(3), hash: Some(Digest(30)), ..Last::default() };
        held.refreshed(8, 3, 0, &c);
        assert!(!held.matches(8));
        assert_eq!(held.digest, Some((0, Digest(20))));
    }

    #[test]
    fn gfx_stage1_failed_part_and_watch_change_cannot_reuse_a_digest() {
        let mut last = Last {
            hash: Some(Digest(8)), asked: 9, partial: Some(10), checked: Some(11), ..Last::default()
        };
        last.detiled(None, true);
        assert_eq!(last.hash, None, "an unhashed watch refresh replaced the old bytes");
        last.detiled(Some(Digest(12)), false);
        assert_eq!((last.hash, last.asked, last.partial, last.checked), (None, 0, None, None));
        let mut held = Contents::default();
        held.copying(4, 11, 0, &last);
        assert!(!held.matches(4));
        assert_eq!(held.digest, None);
    }

    #[test]
    fn gfx_stage1_sparse_zero_data_replaces_all_array_parts() {
        use crate::resource::{host_copy, placed_bytes, texture_at};
        use std::sync::atomic::Ordering::Relaxed;
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_DECOMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree,
        };
        static TITLE: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
        let desc = [3, 0, 0, 0, 128, 0, 128, 0x3_0002, 28, 1, 0, 0x105, 0, 0];
        let title = TITLE.get_or_init(|| vec![0x59; placed_bytes(&desc).unwrap() as usize]);
        let view = texture_at(title.as_ptr() as u64, &desc).unwrap();
        let copy = host_copy(view).expect("D3D12 device required");
        let mut stage = staging(view, &copy, 1).unwrap();
        unstage(view);
        let stage = Arc::get_mut(&mut stage).unwrap();
        assert_eq!((stage.first, stage.footprints.len(), stage.part(3)), (0, 6, (0, 1)));
        stage.once.store(true, Relaxed);
        stage.refresh_now();
        // SAFETY: the staging mapping is ours alone. The temporary read
        // source has a committed zero page and a reserved tail.
        unsafe {
            for part in &stage.footprints {
                assert_eq!(*stage.data.add(part.Offset as usize), 0x59);
            }
            let base = VirtualAlloc(std::ptr::null(), stage.read, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            assert!(!base.is_null());
            let head = 64 << 10;
            assert!(stage.read > head);
            assert_ne!(VirtualFree(base.cast::<u8>().add(head).cast(), stage.read - head, MEM_DECOMMIT), 0);
            stage.memory = base.cast();
            stage.exact.store(true, Relaxed);
            stage.refresh_now();
            for part in &stage.footprints {
                assert_eq!(*stage.data.add(part.Offset as usize), 0);
            }
            stage.memory = title.as_ptr();
            assert_ne!(VirtualFree(base, 0, MEM_RELEASE), 0);
        }
    }

    #[test]
    fn gfx_stage1_retired_staging_cannot_replace_a_wider_native_copy() {
        use crate::resource::{host_copy, placed_bytes, texture_at, want_level};
        // The placed-view cache keeps the title resource, so give it static storage.
        static TITLE: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
        let desc = [3, 0, 0, 0, 256, 0, 256, 0x9_0001, 28, 1, 0, 0x105, 0, 0];
        let title = TITLE.get_or_init(|| vec![0x53; placed_bytes(&desc).unwrap() as usize]);
        let view = texture_at(title.as_ptr() as u64, &desc).unwrap();
        want_level(view, 2);
        let old = host_copy(view).expect("D3D12 device and held mip levels required");
        assert_eq!(old.base, 2);
        let previous = staging(view, &old, 2).unwrap();
        old.holds.lock().unwrap().digest = Some((previous.first, digest(&title[..previous.read])));
        assert!(unchanged(view, 2));
        assert!(!unchanged(view, 0), "a matching suffix cannot prove larger mips are present");
        want_level(view, 0);
        let new = host_copy(view).unwrap();
        assert_ne!(old.serial, new.serial);
        let current = staging(view, &new, 0).unwrap();
        // A recorder acquired the old Arc before want_level but entered
        // staging only after the new recorder had published its buffer.
        let late = staging(view, &old, 2).unwrap();
        assert_eq!(late.serial, previous.serial);
        assert!(Arc::ptr_eq(&current, &staging(view, &new, 0).unwrap()));

        let discarded = host().unwrap().new_list().unwrap();
        upload_from(&discarded, view, 0);
        assert!(upload_listed(&discarded, view, 0));
        discarded.close();
        drop(discarded);
        assert!(new.grown.load(std::sync::atomic::Ordering::Relaxed), "not submitted");
        unstage(view);
    }
}

#[cfg(test)]
mod title_memory_tests {
    use super::with_title;

    /// Whether memory is all there is answered by the runtime's views of
    /// physical pages where they lie, and by Windows where none does.
    #[test]
    fn all_there_asks_the_views_where_they_lie() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree};
        const BLOCK: usize = 64 << 10;
        // SAFETY: a reservation of our own, its first two blocks committed.
        let at = unsafe {
            let at = VirtualAlloc(std::ptr::null(), 4 * BLOCK, MEM_RESERVE, PAGE_READWRITE);
            VirtualAlloc(at, 2 * BLOCK, MEM_COMMIT, PAGE_READWRITE);
            at as usize
        };
        let there = |len| super::all_there(at as *const u8, len);
        assert!(there(2 * BLOCK));
        assert!(!there(3 * BLOCK));
        // The runtime's views of the first two blocks answer for them.
        for block in 0..2 {
            crate::title_memory_view(at + block * BLOCK, BLOCK, 9, 0);
        }
        assert!(there(2 * BLOCK));
        assert!(!there(3 * BLOCK));
        crate::inplace::views_gone(at, 4 * BLOCK);
        // SAFETY: our reservation, released whole.
        unsafe { VirtualFree(at as *mut _, 0, MEM_RELEASE) };
    }

    /// Title memory whose tail is reserved and not committed reads through
    /// the copy as its bytes and then zeros, without a fault; so does
    /// memory a page of which is taken away between two reads, and the
    /// zeros are zeros whatever the read buffer held before.
    #[test]
    fn an_uncommitted_tail_reads_as_zeros() {
        use windows_sys::Win32::System::Memory::*;
        const HEAD: usize = 0xb_0000;
        const SIZE: usize = 0x20_0000;
        // SAFETY: a private reservation of our own; only committed pages
        // are written in place, and nothing else reads them in place.
        unsafe {
            // The read buffer holds something else first.
            let other = vec![0x77u8; SIZE];
            with_title(other.as_ptr(), SIZE, |bytes| assert!(bytes.iter().all(|&b| b == 0x77)));
            let base = VirtualAlloc(std::ptr::null(), SIZE, MEM_RESERVE, PAGE_NOACCESS).cast::<u8>();
            assert!(!base.is_null());
            assert_eq!(VirtualAlloc(base.cast(), HEAD, MEM_COMMIT, PAGE_READWRITE), base.cast());
            base.write_bytes(0x5a, HEAD);
            with_title(base, SIZE, |bytes| {
                assert!(bytes[..HEAD].iter().all(|&b| b == 0x5a), "what is mapped");
                assert!(bytes[HEAD..].iter().all(|&b| b == 0), "what is not: zeros");
            });
            // The title takes a page in the middle away: zeros from then
            // on, the rest as before.
            assert_ne!(VirtualFree(base.add(0x4_0000).cast(), 0x1_0000, MEM_DECOMMIT), 0);
            with_title(base, SIZE, |bytes| {
                assert!(bytes[..0x4_0000].iter().all(|&b| b == 0x5a));
                assert!(bytes[0x4_0000..0x5_0000].iter().all(|&b| b == 0));
                assert!(bytes[0x5_0000..HEAD].iter().all(|&b| b == 0x5a));
                assert!(bytes[HEAD..].iter().all(|&b| b == 0));
            });
            assert_ne!(VirtualFree(base.cast(), 0, MEM_RELEASE), 0);
        }
    }

    /// The texture both device-loss runs named last (16 texels wide, 4 or 8
    /// high, format 10, layout 0x100, console flags 0x300000; its memory
    /// began 0x300 into a page in run 73 and 0x700 in run 72, and here also
    /// 0xf00, so that a page line runs through it): what the detiling is
    /// given and what it writes are the same read in place and read through
    /// the copy, and the rows it writes end where the staging buffer the
    /// host sizes for it ends (896 bytes for 4 rows of 128 bytes 256 apart,
    /// 1,920 for 8).
    #[test]
    fn the_small_texture_of_runs_72_and_73_detiles_the_same_both_ways() {
        use windows_sys::Win32::System::Memory::*;
        for (height, within) in [(4u32, 0x300usize), (8, 0x700), (4, 0xf00), (8, 0xf00)] {
            // The description as the log printed it, word for word.
            let words: [u32; 14] = [3, 0, 0, 0, 16, 0, height, 65537, 10, 1, 0, 256, 3_145_728, 0];
            // SAFETY: fourteen words are a resource description (56 bytes,
            // plain numbers).
            let desc: crate::resource::ResourceDesc = unsafe { std::mem::transmute(words) };
            let layout = crate::resource::texture_layout(&desc)
                .expect("a console layout")
                .planes[0]
                .layout
                .clone();
            let size = layout.size as usize;
            let (row, pitch) = (16 * 8, 256usize);
            assert!(size >= row * height as usize, "the layout holds every texel");
            // Committed pages and a reserved one after them; the texture
            // begins `within` bytes into the first, as the title placed it.
            // SAFETY: our own reservation; the committed part is written
            // and read in place, by this thread alone.
            unsafe {
                let pages = size.div_ceil(4096) + 1;
                let base = VirtualAlloc(std::ptr::null(), (pages + 1) * 4096, MEM_RESERVE, PAGE_NOACCESS).cast::<u8>();
                assert!(!base.is_null());
                assert_eq!(VirtualAlloc(base.cast(), pages * 4096, MEM_COMMIT, PAGE_READWRITE), base.cast());
                for i in 0..pages * 4096 {
                    base.add(i).write((i * 7 + i / 251) as u8);
                }
                let memory = base.add(within);
                let in_place = std::slice::from_raw_parts(memory, size);
                // The bytes: the same in place and through the copy.
                with_title(memory, size, |copied| assert_eq!(copied, in_place));
                // What the detiling writes: the same, and inside the bytes
                // the host's staging buffer for this texture has.
                let staged = (height as usize - 1) * pitch + row;
                assert_eq!(staged, if height == 4 { 896 } else { 1920 });
                let detile = |tiled: &[u8]| {
                    // The slice `Staging::detile` hands over: whole rows.
                    let mut linear = vec![0xeeu8; pitch * height as usize];
                    layout
                        .detile(tiled, 0, 0, &mut linear, pitch, pitch * height as usize)
                        .expect("detiled");
                    linear
                };
                let direct = detile(in_place);
                let through = with_title(memory, size, |copied| detile(copied));
                assert_eq!(direct, through);
                for y in 0..height as usize {
                    assert!(direct[y * pitch..][..row].iter().any(|&b| b != 0xee), "row {y} written");
                    assert!(direct[y * pitch + row..(y + 1) * pitch].iter().all(|&b| b == 0xee), "nothing past row {y}");
                }
                // A buffer of exactly the staged bytes is enough.
                let mut exact = vec![0u8; staged];
                layout
                    .detile(in_place, 0, 0, &mut exact, pitch, pitch * height as usize)
                    .expect("the staging buffer's bytes are enough");
                assert_ne!(VirtualFree(base.cast(), 0, MEM_RELEASE), 0);
            }
        }
    }
}

/// How long this PC's card takes to make the allocations a staged texture needs, for
/// `cargo test -p victory-gpu allocation_costs -- --ignored --nocapture`.
#[cfg(test)]
mod allocation_costs {
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::*;

    fn texture(size: u32) -> D3D12_RESOURCE_DESC {
        D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: u64::from(size),
            Height: size,
            DepthOrArraySize: 1,
            MipLevels: 0,
            Format: DXGI_FORMAT_BC7_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        }
    }

    fn buffer(size: u64) -> D3D12_RESOURCE_DESC {
        D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: size,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        }
    }

    fn committed(device: &ID3D12Device, kind: D3D12_HEAP_TYPE, flags: D3D12_HEAP_FLAGS, desc: &D3D12_RESOURCE_DESC) -> ID3D12Resource {
        let heap = D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() };
        let state = if kind == D3D12_HEAP_TYPE_UPLOAD { D3D12_RESOURCE_STATE_GENERIC_READ } else { D3D12_RESOURCE_STATE_COMMON };
        let mut out = None;
        // SAFETY: plain creation.
        unsafe { device.CreateCommittedResource(&heap, flags, desc, state, None, &mut out) }.expect("committed");
        out.unwrap()
    }

    fn timed(what: &str, n: usize, threads: usize, make: &(dyn Fn(usize) -> ID3D12Resource + Sync)) {
        let began = std::time::Instant::now();
        let all: Vec<_> = std::thread::scope(|s| {
            (0..threads)
                .map(|t| s.spawn(move || (t..n).step_by(threads).map(make).collect::<Vec<_>>()))
                .collect::<Vec<_>>()
                .into_iter()
                .flat_map(|h| h.join().unwrap())
                .collect()
        });
        let took = began.elapsed().as_secs_f64() * 1e3;
        println!("{what}, {threads} thread(s): {n} in {took:.1} ms, {:.0} us each", took * 1e3 / n as f64);
        drop(all);
    }

    /// What a look at how much of a texture is there costs: by questions to
    /// the host, and by the runtime's record of its views.
    #[test]
    #[ignore = "a measurement, not a check"]
    fn look_costs() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
        const BLOCK: usize = 64 << 10;
        for (name, blocks, there) in [("350 KB, all there", 6, 6), ("22 MB, all there", 350, 350), ("22 MB, 1 MB there", 350, 16)] {
            let make = || {
                // SAFETY: a reservation of our own, of which the first part
                // is committed and touched.
                unsafe {
                    let at = VirtualAlloc(std::ptr::null(), blocks * BLOCK, MEM_RESERVE, PAGE_READWRITE);
                    VirtualAlloc(at, there * BLOCK, MEM_COMMIT, PAGE_READWRITE);
                    std::ptr::write_bytes(at.cast::<u8>(), 1, there * BLOCK);
                    at as usize
                }
            };
            let (asked, noted) = (make(), make());
            for block in 0..there {
                crate::title_memory_view(noted + block * BLOCK, BLOCK, 9, 0);
            }
            for (how, at) in [("asking the host", asked), ("by the views", noted)] {
                const N: u32 = 200;
                let began = std::time::Instant::now();
                for _ in 0..N {
                    assert_eq!(super::mapped_bytes(at as *const u8, blocks * BLOCK), (there * BLOCK) as u64);
                }
                println!("{name}, {how}: {:.1} us a look", began.elapsed().as_secs_f64() * 1e6 / f64::from(N));
            }
            crate::inplace::views_gone(noted, blocks * BLOCK);
        }
    }

    /// What the pass over textures picked by index pays per slot outside its
    /// timed parts (2026-11-26): asking whether a staged texture's memory is
    /// all there (`staged(_, true)`, a question per 256 pages), and the
    /// fingerprint of 48 KiB made after each upload and each texture found
    /// the same. For `cargo test -p victory-gpu --release --lib pass_costs --
    /// --ignored --nocapture`.
    #[test]
    #[ignore = "a measurement, not a check"]
    fn pass_costs() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
        use windows_sys::Win32::System::ProcessStatus::K32EmptyWorkingSet;
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        for mb in [1usize, 4, 16] {
            let len = mb << 20;
            // SAFETY: memory of our own, committed and touched.
            let at = unsafe {
                let at = VirtualAlloc(std::ptr::null(), len, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
                std::ptr::write_bytes(at.cast::<u8>(), 1, len);
                at as usize
            };
            const N: u32 = 200;
            let began = std::time::Instant::now();
            for _ in 0..N {
                assert!(super::committed(at as *const u8, len));
            }
            println!("{mb} MB, all in the working set: whether it is all there, {:.1} us", began.elapsed().as_secs_f64() * 1e6 / f64::from(N));
            // Pages out of the working set (trimmed, as Windows does to a
            // process under pressure) are asked again by a read of a byte.
            let mut worst = 0f64;
            for _ in 0..5 {
                // SAFETY: our own process.
                unsafe { K32EmptyWorkingSet(GetCurrentProcess()) };
                let began = std::time::Instant::now();
                assert!(super::committed(at as *const u8, len));
                worst = worst.max(began.elapsed().as_secs_f64() * 1e6);
            }
            println!("{mb} MB, just trimmed from the working set: {worst:.1} us");
            let began = std::time::Instant::now();
            for _ in 0..N {
                std::hint::black_box(super::fingerprint(at as u64, len as u64));
            }
            println!("{mb} MB: a fingerprint, {:.1} us", began.elapsed().as_secs_f64() * 1e6 / f64::from(N));
        }
    }

    /// The digest tells every length and every changed byte apart, zeros
    /// among them.
    #[test]
    fn a_digest_tells_bytes_apart() {
        use super::digest;
        let zeros = [0u8; 400];
        let mut seen: Vec<super::Digest> = (0..400).map(|n| digest(&zeros[..n])).collect();
        for at in 0..400 {
            for value in [1u8, 0x80, 0xff] {
                let mut bytes = zeros;
                bytes[at] = value;
                seen.push(digest(&bytes));
            }
        }
        let text: Vec<u8> = (0..400u32).map(|i| (i * 37 >> 2) as u8).collect();
        for at in 0..399 {
            let mut bytes = text.clone();
            bytes.swap(at, at + 1);
            if bytes != text {
                seen.push(digest(&bytes));
            }
        }
        seen.push(digest(&text));
        let n = seen.len();
        seen.sort_unstable_by_key(|d| d.0);
        seen.dedup();
        assert_eq!(seen.len(), n);
        assert_eq!(digest(&text), digest(&text.clone()));
    }

    /// What a texture met for the first time costs, by step, in
    /// milliseconds a megabyte on one thread: for whether a store of
    /// detiled copies on disk could be worth it (its key is a hash of the
    /// title's bytes, so reading and hashing them stay; `VICTORY_BENCH_FILE`
    /// is a big file to read past the system's cache).
    #[test]
    #[ignore = "a measurement, not a check"]
    fn cold_texture_costs() {
        let Some(host) = crate::host::host() else { return };
        let desc = [3u32, 0, 0, 0, 1024, 0, 1024, 0xb_0001, 98, 1, 0, 0x105, 0, 0];
        // SAFETY: 56 bytes in the description's layout.
        let desc = unsafe { desc.as_ptr().cast::<crate::resource::ResourceDesc>().read_unaligned() };
        let layout = crate::resource::texture_layout(&desc).unwrap().planes[0].layout.clone();
        let size = layout.size as usize;
        let title: Vec<u8> = (0..size).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
        let (_buffer, up) = host.upload_buffer(2 * layout.size).unwrap();
        // SAFETY: the mapping.
        let up = unsafe { std::slice::from_raw_parts_mut(up, 2 * size) };
        let mut read = vec![0u8; size];
        const N: u32 = 200;
        let per_mb = |t: std::time::Duration| t.as_secs_f64() * 1e3 / (f64::from(N) * size as f64 / 1e6);
        let timed = |what: &str, f: &mut dyn FnMut()| {
            f();
            let started = std::time::Instant::now();
            (0..N).for_each(|_| f());
            println!("{what}: {:.3} ms/MB", per_mb(started.elapsed()));
        };
        timed("read through the kernel or a safe copy", &mut || {
            std::hint::black_box(crate::host::read_into(title.as_ptr(), &mut read));
        });
        timed("blake3", &mut || {
            std::hint::black_box(blake3::hash(&title));
        });
        timed("digest", &mut || {
            std::hint::black_box(super::digest(&title));
        });
        timed("detiled into upload memory", &mut || {
            let mut at = 0;
            for (mip, m) in layout.mips.iter().enumerate() {
                let pitch = (m.width as usize * 16).next_multiple_of(256);
                let len = pitch * m.height as usize;
                layout.detile(&title, mip as u32, 0, &mut up[at..at + len], pitch, len).unwrap();
                at += len.next_multiple_of(512);
            }
        });
        timed("copied into upload memory", &mut || up[..size].copy_from_slice(&title));
        if let Some(file) = std::env::var_os("VICTORY_BENCH_FILE") {
            use std::os::windows::fs::{FileExt, OpenOptionsExt};
            const NO_BUFFERING: u32 = 0x2000_0000;
            let file = std::fs::OpenOptions::new().read(true).custom_flags(NO_BUFFERING).open(file).unwrap();
            let len = file.metadata().unwrap().len();
            let mut block = vec![0u8; size + 4096];
            let skew = block.as_ptr().align_offset(4096);
            let n = size / 4096 * 4096;
            let mut at = 0u64;
            timed("read from the disk, one request at a time", &mut || {
                at = (at + 7919 * 4096 * 64) % (len - n as u64) / 4096 * 4096;
                file.seek_read(&mut block[skew..skew + n], at).unwrap();
            });
        }
    }

    #[test]
    #[ignore = "a measurement, not a check"]
    fn allocation_costs() {
        let Some(host) = crate::host::host() else { return };
        let device = &host.device;
        let not_zeroed = D3D12_HEAP_FLAG_CREATE_NOT_ZEROED;
        const N: usize = 1000;
        for size in [128u32, 512, 1024] {
            let (t, b) = (texture(size), buffer(u64::from(size * size) * 4 / 3 + 65536));
            println!("-- BC7 {size}x{size}");
            for threads in [1, 4, 8] {
                timed("texture committed", N, threads, &|_| committed(device, D3D12_HEAP_TYPE_DEFAULT, D3D12_HEAP_FLAG_NONE, &t));
                timed("texture committed not zeroed", N, threads, &|_| committed(device, D3D12_HEAP_TYPE_DEFAULT, not_zeroed, &t));
                let mapped = |flags| {
                    let b = &b;
                    move |_| {
                        let r = committed(device, D3D12_HEAP_TYPE_UPLOAD, flags, b);
                        let mut data = std::ptr::null_mut();
                        // SAFETY: a live upload buffer.
                        unsafe { r.Map(0, None, Some(&mut data)) }.unwrap();
                        // SAFETY: the first byte of the mapping (its first touch).
                        unsafe { data.cast::<u8>().write_volatile(1) };
                        r
                    }
                };
                timed("staging committed and mapped", N, threads, &mapped(D3D12_HEAP_FLAG_NONE));
                timed("staging committed and mapped, not zeroed", N, threads, &mapped(not_zeroed));
            }
            // SAFETY: plain query.
            let info = unsafe { device.GetResourceAllocationInfo(0, &[t]) };
            let per_heap = ((64u64 << 20) / info.SizeInBytes).max(1) as usize;
            let heaps: Vec<ID3D12Heap> = (0..N.div_ceil(per_heap))
                .map(|_| {
                    let desc = D3D12_HEAP_DESC {
                        SizeInBytes: per_heap as u64 * info.SizeInBytes,
                        Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES | not_zeroed,
                        ..Default::default()
                    };
                    let mut heap = None;
                    // SAFETY: plain creation.
                    unsafe { device.CreateHeap(&desc, &mut heap) }.expect("heap");
                    heap.unwrap()
                })
                .collect();
            let place = |i: usize| {
                let mut out: Option<ID3D12Resource> = None;
                let at = (i % per_heap) as u64 * info.SizeInBytes;
                // SAFETY: a part of a live heap no other texture has.
                unsafe { device.CreatePlacedResource(&heaps[i / per_heap], at, &t, D3D12_RESOURCE_STATE_COMMON, None, &mut out) }.expect("placed");
                out.unwrap()
            };
            timed("texture placed in 64 MB heaps", N, 1, &place);
            timed("texture placed in 64 MB heaps", N, 8, &place);
        }
    }
}
