//! Title memory by address, for translated shaders that read and write
//! through raw 40-bit addresses (`victory_shader::emit::SLOT_MEMORY`: the
//! console's ray-tracing structure builder and the programs that walk its
//! structures; the structures themselves lie in plain title memory, in no
//! buffer object).
//!
//! A 64 KiB page in a title buffer that holds all of it is in that buffer's
//! copy ([`crate::shadow`]), which every other access uses. A page outside
//! buffers has a page of its own in an **arena**: memory of ours with a copy
//! on the card ([`crate::shadow::by_address`]). The streamed structures lie
//! anywhere between other data (6.6 GB of title memory in 4 MiB windows, run
//! light-1; 8 GB in windows of 256 KiB, light-2), so a page is what is kept.
//!
//! This module keeps what a shader needs to find the pages:
//!
//! - the **directory**: per 64 KiB page of title address space the number
//!   of the copy that holds the page (0: none) and the page's byte offset
//!   in it; one for all lists. An entry goes from empty to filled, and back
//!   to empty when its page is given back.
//!   The CPU writes it in memory of its own and shaders read a copy of that
//!   on the card, brought up to date as title memory is (over the bus, every
//!   step of every ray waited for it);
//! - per view heap a run of slots with a raw unordered access view of each
//!   numbered copy (slot 0 of the run: a null view, for pages without a
//!   copy);
//! - the **faults**: the page numbers shaders found empty, read back here
//!   once a frame, so the pages are there from the next frame on. A pointer a
//!   shader takes out of memory cannot be known before it runs. The programs
//!   that walk leave theirs in the first half of the notes, the builder in
//!   the second: what the builder found empty it may store in later.
//!
//! **A page that is not there when a shader touches it is a lost access**:
//! the read gives 0, the store is dropped, and the fault note only helps
//! the next frame. For the structure builder that is the same as a dropped
//! stage, so before one of its dispatches the host makes ready what it can
//! see the dispatch name:
//!
//! - 256 KiB from each root view outside buffers, and where title memory has a
//!   packed ("dehydrated") structure there, all of it: the title ships its
//!   structures packed, and the builder's rehydration stages unpack each in
//!   place once it is streamed in;
//! - 4 MiB from each unordered access view outside buffers (structures built);
//! - the page of each pair of root constants that is a title address and of
//!   each root constant that is one in 256-byte units;
//! - the first page of every structure a list's upload memory names
//!   (a top-level build's instances).
//!
//! **What comes back to title memory**: what the builder stores in title
//! buffers of at most [`BACK`] bytes it names (the sizes the title reads to
//! make a structure smaller). Structures and scratch memory stay on the card
//! (the first whole run of the builder wrote garbage over the title's
//! objects). So an arena's page is the only place a structure is whole, and
//! title memory must not go over it: of a page the title wrote only the
//! dwords that changed since they were last taken go up. A packed structure
//! goes up whole when the builder comes to it, whatever is known of it: the
//! same bytes streamed in again do not differ from those last taken, and the
//! card holds them unpacked (run light-3: a quarter of the structures
//! unpacked a second time, into garbage all over their neighbours).
//!
//! **Stores are bounded**: a structure the builder misreads makes it store
//! anywhere. Pages of title buffers take its stores only once one of its
//! dispatches was given that buffer as an unordered access view (its scratch
//! memory, its results); what else a store reaches is an arena's.
//!
//! A packed structure is gone when title memory has no header of it any more
//! (looked at over [`SWEEP`] frames); the pages it alone has are given back.
//! A replacement at the same address keeps the intersecting pages' slots;
//! old-only pages are eligible for return in a later sweep, not at submission.
//!
//! **On the legacy path pages from faults go round**: at most [`FAULT_MB`] of arena pages are
//! held because a shader found them empty. A present page leaves no note, so
//! whether such a page is still read is not known; at the limit the oldest
//! goes for the new one, and if it was still read its note comes back in the
//! next frame and it is made again from title memory (one frame of zeros
//! there; counted, see [`Memory::report`]). Joined backing instead keeps the
//! original [`JOINED_FAULT_LIMIT`] admissions without fault-driven eviction.
//! On the recycling path a page a list names, or a packed
//! structure is unpacked in, is no longer one of these: it may hold what is
//! on the card alone. A page whose title memory is gone goes at once.
//!
//! shortcut: a page a list named is kept for the rest of the run.
//! shortcut: pages a list does not name are looked at again in turn, over
//! [`SWEEP`] frames.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::ops::Range;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};

mod arena_source;
use arena_source::PageJournal;

use victory_shader::emit::{MEMORY_FAULTS, MEMORY_PAGES, MEMORY_READ_ONLY};
use windows::Win32::Graphics::Direct3D12::*;

use crate::descriptor::host::{HostHeap, MemorySlots};
use crate::host::{HostList, host};
use crate::shadow::Shadow;
use crate::upload::Reservation;

/// Copies that can be numbered (the run of heap slots is one longer).
const COPIES: u32 = (1 << 12) - 1;
/// A directory page.
const PAGE: u64 = 1 << 16;
/// An ordinary arena's capacity. After a failed request, smaller arenas
/// can use the same layout: the directory encodes a copy and byte offset,
/// not an arena index with a fixed stride.
const ARENA: u64 = 64 << 20;
const ARENA_FALLBACK: [u64; 2] = [16 << 20, 4 << 20];

fn arena_fallback() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_ARENA_FALLBACK").is_some_and(|value| value == "1"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ArenaAddError {
    Source,
    Buffer,
    Descriptor,
}

/// Try the usual extent first. Retry a storage failure at smaller sizes,
/// not a descriptor failure: smaller buffers would still need a number.
fn grow_arena(
    available_pages: usize,
    fallback: bool,
    mut add: impl FnMut(u64) -> Result<(), ArenaAddError>,
) -> Option<u64> {
    let primary = available_pages.min((ARENA / PAGE) as usize) as u64 * PAGE;
    if primary == 0 {
        return None;
    }
    let smaller = ARENA_FALLBACK.into_iter().filter(|&len| fallback && len < primary);
    for len in std::iter::once(primary).chain(smaller) {
        match add(len) {
            Ok(()) => return Some(len),
            Err(ArenaAddError::Descriptor) => break,
            Err(ArenaAddError::Source | ArenaAddError::Buffer) => {}
        }
    }
    None
}

/// What is compared at a time.
const PIECE: usize = 4096;
/// Pages held, at most (3 GiB).
const MOST: usize = 3 << 14;
/// Pages of title memory with small title buffers in them, at most.
const WINDOWS: usize = 512;
/// The biggest packed structure taken for one.
const PACKED: u64 = 64 << 20;
/// For so many frames what a page holds may still be on its way.
const YOUNG: u64 = 4;
/// Free pages there are, at least, when a list is recorded.
const SPARE: usize = 1024;
/// A packed structure not named for so many frames is another one.
const AGAIN: u64 = 8;
/// From a root view; from one that is written (a structure being built).
const VIEW: u64 = 256 << 10;
const BUILT: u64 = 4 << 20;
/// The biggest title buffer whose builder results come back.
const BACK: u64 = 256 << 10;
/// Pages taken from the faults in one frame, at most: a ray in a structure
/// that is not right goes anywhere, and 2,048 a frame took all the pages
/// there are in the first seconds (run light-4). The world's first two
/// frames leave 3,754 to 3,903 and 2,508 to 2,902 notes (runs 405, 406; the
/// notes had 4,095 places), 256 pages are made of them and the third frame
/// leaves 4 to 10: that burst ends by itself, and of its lowest pages more
/// than half were not the title's memory (157 of 285, 222 of 350).
const FAULTS: usize = 128;
/// Arena pages held from the faults, at most, in MiB. Not a count for the
/// run any more (2,048 pages until run 403, 8,192 in runs 405 and 406: used
/// up one to three minutes into the world, and from then on every page
/// touched read zeros for the rest of the run, 81 to 2,385 a frame): what
/// rays touch follows where the player goes, so at the limit the oldest such
/// page is given back for the new one ([`Memory::give_back`]).
/// 512 is the 8,192 pages both runs came to hold from faults, with the card
/// at 9,252 MB of a budget of 10,095 MB and the texture queue 478 MB under
/// its line (run 406, 15:28:03): no more of the card than those runs took.
/// Whether it is enough the report says: pages given back and wanted again.
const FAULT_MB: usize = 512;
const FAULT_PAGES: usize = (FAULT_MB << 20) / PAGE as usize;
/// A page from a fault is not given back for so many frames after it came.
/// When more new pages are wanted than that lets through (all of
/// [`FAULT_PAGES`] in under so many frames: rays that go anywhere), the new
/// ones wait, instead of the pages in use going round at [`FAULTS`] a frame.
const FAULT_YOUNG: u64 = 128;
/// A page given back and wanted again within so many frames was still read
/// (a submission lands up to two frames late).
const FAULT_SOON: u64 = 4;
/// The joined mode retains the fault admission limit of its verified single-image path.
const JOINED_FAULT_LIMIT: usize = 2048;

pub(super) fn budget_probe() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_BVH_BUDGET_PROBE").is_some_and(|v| v == "1"))
}

/// Sample the CPU directory and the Windows mapping without calling
/// `texture::committed` or the write watch, which can materialize pages.
fn fault_bucket(page: u64, mapped_now: bool, registered: bool, fully_committed: bool) -> usize {
    if page < 0x1_0000 || page >= u64::from(MEMORY_PAGES) - 1 {
        0
    } else if mapped_now {
        1
    } else if registered {
        2
    } else if fully_committed {
        3
    } else {
        4
    }
}

/// Frames over which every page is looked at once.
const SWEEP: usize = 128;

/// [`HostList::first_use`]'s keys: the list has come to title memory by
/// address ([`ready`]); the host's ray guide has done its frame's work in
/// it ([`Memory::guide_work`]).
const LIST_READ: usize = usize::MAX - 0x6d;
const LIST_GUIDED: usize = usize::MAX - 0x6e;

/// What a draw or dispatch does with title memory by address.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Use {
    Reads,
    /// Stores by address, as the structure builder; `back`: its results in
    /// small title buffers come back.
    Builds { back: bool },
}

/// A GPU slot's identity does not include the CPU source address. A
/// directory entry is a numbered buffer and a byte offset in that buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct ArenaSlot {
    copy: usize,
    offset: usize,
}

impl ArenaSlot {
    /// CPU image at the shadow's span: either the legacy watched reservation
    /// or the joined staging image. Never encode this address in a directory entry.
    fn cpu_address(self, arena: &Shadow) -> usize {
        let (start, len) = arena.span();
        debug_assert!(self.offset.is_multiple_of(PAGE as usize));
        debug_assert!(self.offset as u64 + PAGE <= len);
        start as usize + self.offset
    }
}

/// A page of title memory in an arena.
struct Held {
    slot: ArenaSlot,
    /// The write-watch asking after which it was last taken (0: never).
    taken: u64,
    /// The frame it was last looked at in, and the one it came in.
    looked: u64,
    born: u64,
    /// Which of all holdings this is (a page given back may come again).
    serial: u64,
    /// Taken from a fault and named by no list since: 1 if the programs that
    /// walk found it empty, 2 if the builder did (0: not so).
    fault: u8,
    /// Packed structures that have bytes in it, and whether it is held for
    /// them alone.
    owners: u32,
    theirs: bool,
}

/// A packed structure the builder came to.
struct Packed {
    /// The frame it last did.
    frame: u64,
    len: u64,
    /// Its first two dwords in title memory.
    header: u64,
    /// Arena pages actually claimed, in page order. A failed admission or
    /// a page already backed by a title buffer does not add an arena claim.
    owned: Vec<u64>,
}

struct Memory {
    /// The CPU's entries (number, offset), and the copy shaders read.
    directory: (*mut u32, Arc<Shadow>),
    faults: (ID3D12Resource, *mut u32, u64),
    /// Copy `n` is `copies[n - 1]`.
    copies: Vec<Arc<Shadow>>,
    /// Places of title buffers' copies among `copies`.
    numbers: HashMap<usize, usize>,
    /// Arenas: their places in `copies`.
    arenas: Vec<usize>,
    /// By title page.
    pages: HashMap<u64, Held>,
    /// Their numbers and serials in the order they came, and where the sweep
    /// is.
    order: Vec<(u64, u64)>,
    sweep: usize,
    /// Windows of title memory itself ([`Memory::map`]).
    windows: usize,
    /// Packed structures the builder came to: the frame it last did.
    packed: HashMap<u64, Packed>,
    /// Their addresses in the order they came, and where the sweep is.
    packed_order: Vec<u64>,
    packed_sweep: usize,
    /// Old-only claims from replacements: the submission that landed them
    /// and the pages still held on its behalf, in submission order.
    replaced: VecDeque<(u64, Vec<u64>)>,
    joined: Option<Joined>,
    /// Places of pages that are free, independent of any CPU mapping.
    free: Vec<ArenaSlot>,
    /// Copies of title buffers the builder may store in.
    open: std::collections::HashSet<usize>,
    /// Pages taken from faults, in all.
    faulted: usize,
    /// Holdings so far ([`Held::serial`]).
    holdings: u64,
    /// The arena pages held from faults (the walking programs', the
    /// builder's) with their serials, in the order they came; how many of
    /// them are still so.
    fault_order: [VecDeque<(u64, u64)>; 2],
    fault_held: [usize; 2],
    /// Pages given back for others: the frame, and whether a shader was seen
    /// to want the page again within [`FAULT_SOON`] frames.
    given: HashMap<u64, (u64, bool)>,
    /// A bit per page above 4 GiB a shader found empty, in all and since the
    /// last report; how many are set.
    wanted: [Vec<u64>; 2],
    wanted_pages: [u64; 2],
    /// Whether the card has room for another arena, once asked this frame.
    room: Option<bool>,
    /// No room was found for a page from a fault this frame (not looked for
    /// again in it); the page last asked for got no place for want of room.
    full: bool,
    turned: bool,
    /// Per host view heap generation: the first slot of its run, and how
    /// many copies have their view there.
    heaps: HashMap<u64, (u32, u32)>,
    /// The frame the faults were last read in.
    frame: u64,
    /// Pages asked for this frame that are not the title's memory.
    refused: std::collections::HashSet<u64>,
    stats: Stats,
    /// What the structures are like ([`crate::raycounts`]).
    counts: crate::raycounts::Counts,
    #[cfg(feature = "diagnostics")]
    dump: dump::Dump,
    #[cfg(feature = "diagnostics")]
    trace: trace::Trace,
}

/// Since the last report.
#[derive(Default)]
struct Stats {
    from: Option<(std::time::Instant, u64)>,
    uses: [u64; 2],
    faults: u64,
    unknown: u64,
    back: u64,
    /// Pages looked at, bytes that changed, packed structures sent.
    looked: u64,
    changed: u64,
    initial_forced: u64,
    packed_forced: u64,
    packed: u64,
    packed_bytes: u64,
    gone: u64,
    /// Pages that came for an address in constants, a written view, another
    /// view, a structure named in upload memory.
    came: [u64; 4],
    micros: u64,
    /// Of the pages shaders found empty: made; left over the frame's limit,
    /// without room, not the title's; below 4 GiB; left by the builder.
    made: u64,
    left: [u64; 3],
    low: u64,
    builders: u64,
    /// Pages from faults given back for others, of them wanted again at
    /// once; gone with the title's memory; named by a list since.
    given: u64,
    again: u64,
    dead: u64,
    adopted: u64,
}

// SAFETY: the mappings are of memory the struct owns; all access is under
// the mutex.
unsafe impl Send for Memory {}

static MEMORY: Mutex<Option<Memory>> = Mutex::new(None);

/// Transient changes to the sole CPU copies, under MEMORY. The journal holds
/// pre-cut CPU values only where needed. It never stores GPU-authored values.
#[derive(Default)]
struct Joined {
    pages: BTreeMap<ArenaSlot, (u64, PageJournal)>,
    directory: BTreeSet<u64>,
    new_directory: bool,
    heaps: HashMap<usize, Weak<MemorySlots>>,
}

impl Joined {
    fn observe(&mut self, held: &Held, shadow: &Shadow, from: usize, title: &[u32], force: bool) -> usize {
        let (_, journal) = self.pages.entry(held.slot).or_insert_with(|| {
            (held.serial, PageJournal::clean(held.serial, PAGE as usize / 4))
        });
        // SAFETY: the live arena slot is mapped and aligned. Only MEMORY's
        // owner writes it. The GPU sees only the other buffer and owned sends.
        let image = unsafe { std::slice::from_raw_parts_mut(held.slot.cpu_address(shadow) as *mut u32, PAGE as usize / 4) };
        let from = from / 4;
        let changed = image[from..from + title.len()].iter().zip(title).filter(|(a, b)| a != b).count();
        assert!(journal.observe(held.serial, image, from, title, force));
        changed
    }
}

fn join_backing() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_BVH_JOINED_ARENA").is_some_and(|v| v == "1")
        && crate::host::can_join_bvh_arena())
}

/// Locked only while forming one immutable copy packet. This also covers the
/// exact CPU directory values and the descriptor runs that will see them.
pub(super) struct SendCut<'a>(MutexGuard<'a, Option<Memory>>);

pub(super) fn send_cut() -> Option<SendCut<'static>> {
    if !join_backing() {
        return None;
    }
    let memory = MEMORY.lock().unwrap_or_else(|e| e.into_inner());
    memory.as_ref()?.joined.as_ref()?;
    Some(SendCut(memory))
}

impl SendCut<'_> {
    /// Advertise ranges for the normal uploader while all images stay still.
    pub(super) fn stage(&mut self) -> bool {
        let m = self.0.as_mut().expect("live joined memory");
        let j = m.joined.as_mut().expect("joined memory");
        j.heaps.retain(|_, weak| {
            let Some(run) = weak.upgrade() else { return false };
            let start = run.installed.load(Ordering::Relaxed);
            for (i, shadow) in m.copies.iter().enumerate().skip(start) {
                run.install(i, &shadow.buffer, shadow.span().1);
            }
            run.installed.store(m.copies.len(), Ordering::Relaxed);
            true
        });
        let mut dirty = j.new_directory || !j.directory.is_empty();
        if j.new_directory {
            m.directory.1.resend(0, u64::from(MEMORY_PAGES) as usize * 8);
        } else {
            for &page in &j.directory {
                m.directory.1.resend(page as usize * 8, page as usize * 8 + 8);
            }
        }
        for (&slot, (generation, journal)) in &j.pages {
            let shadow = &m.copies[slot.copy];
            let base = slot.offset;
            let at = slot.cpu_address(shadow);
            // SAFETY: a live slot held immutable by the cut guard until the
            // packet has copied its ranges (including worker joins).
            let image = unsafe { std::slice::from_raw_parts(at as *const u32, PAGE as usize / 4) };
            for range in journal.ranges(*generation, image).expect("live slot journal") {
                shadow.resend(base + range.start * 4, base + range.end * 4);
                dirty = true;
            }
        }
        dirty
    }

    /// After the complete immutable packet has been copied, or if it was empty.
    pub(super) fn acknowledge(mut self) {
        let j = self.0.as_mut().unwrap().joined.as_mut().unwrap();
        j.pages.clear();
        j.directory.clear();
        j.new_directory = false;
    }
}

// The journal remains authoritative until the entire packet is immutable. If
// a cut was abandoned even before card_dirty() drained its advertised spans,
// retract those spans: a subsequent CPU write may revert some of their words.
impl Drop for SendCut<'_> {
    fn drop(&mut self) {
        let Some(m) = self.0.as_ref() else { return };
        let Some(j) = &m.joined else { return };
        if j.new_directory || !j.directory.is_empty() {
            m.directory.1.discard_joined_resend();
        }
        let mut last = None;
        for slot in j.pages.keys() {
            if last != Some(slot.copy) {
                m.copies[slot.copy].discard_joined_resend();
                last = Some(slot.copy);
            }
        }
    }
}

/// What a draw binds.
pub(crate) struct Ready {
    pub(crate) directory: u64,
    /// The half of the notes this draw's shader leaves its faults in.
    pub(crate) faults: u64,
    /// The view heap slot of the null view; copy `n`'s view is `n` further.
    pub(crate) base: u32,
}

/// Only failed, unpublished reservations reach this diagnostic. The caller drops
/// any allocations it acquired; no live submission names these bytes.
fn note_unpublished_backing(bytes: u64, stage: &'static str) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static FAILURES: AtomicU64 = AtomicU64::new(0);
    let count = FAILURES.fetch_add(1, Ordering::Relaxed) + 1;
    if count.is_power_of_two() {
        tracing::warn!(count, bytes, stage, "failed to admit an unpublished by-address backing");
    }
}

/// A refused number must release both sides without publishing the backing.
fn numbered_arena<B>(
    source: Option<Reservation>,
    backing: B,
    number: impl FnOnce(&B) -> Option<usize>,
    publish: impl FnOnce(B),
) -> Option<usize> {
    let n = number(&backing)?;
    if let Some(source) = source {
        source.keep();
    }
    publish(backing);
    Some(n)
}

impl Memory {
    fn new() -> Option<Memory> {
        Self::new_backing(join_backing())
    }

    fn new_backing(joined: bool) -> Option<Memory> {
        let host = host()?;
        let bytes = u64::from(MEMORY_PAGES) * 8;
        let joined = joined.then(|| Joined { new_directory: true, ..Default::default() });
        let entries = if joined.is_some() { None } else { Some(Reservation::new(bytes as usize)?) };
        let backing = match &entries {
            Some(entries) => crate::shadow::by_address(entries.address() as u64, bytes),
            None => crate::shadow::by_address_joined(bytes),
        };
        let Some(directory) = backing else {
            note_unpublished_backing(bytes, "directory buffer");
            return None;
        };
        let cpu_dir = directory.shadow().span().0 as usize;
        if joined.is_some() {
            // SAFETY: fresh staging for the directory, all entries initially empty.
            unsafe { std::ptr::write_bytes(cpu_dir as *mut u8, 0, bytes as usize) };
            tracing::info!(cpu_only = directory.shadow().private_cpu_side(), "BVH joined arena: one CPU image for each arena and its directory");
        }
        crate::host::name(&directory.shadow().buffer, || "title memory by address: directory".into());
        // Twice the notes a shader knows of: the programs that walk leave
        // theirs in the first half, the builder in the second ([`ready`]).
        let Some((faults, data)) = host.shared_buffer(u64::from(MEMORY_FAULTS) * 8) else {
            note_unpublished_backing(bytes, "fault buffer");
            return None;
        };
        crate::host::name(&faults, || "title memory by address: faults".into());
        // SAFETY: a fresh mapping of at least that many bytes.
        unsafe { std::ptr::write_bytes(data, 0, MEMORY_FAULTS as usize * 8) };
        // SAFETY: a live buffer.
        let gpu = unsafe { faults.GetGPUVirtualAddress() };
        tracing::info!("title memory by address: a shader reads or writes through raw addresses");
        if let Some(entries) = entries {
            entries.keep();
        }
        Some(Memory {
            directory: (cpu_dir as *mut u32, directory.publish()),
            joined,
            faults: (faults, data.cast::<u32>(), gpu),
            copies: Vec::new(),
            numbers: HashMap::new(),
            arenas: Vec::new(),
            pages: HashMap::new(),
            order: Vec::new(),
            sweep: 0,
            windows: 0,
            packed: HashMap::new(),
            packed_order: Vec::new(),
            packed_sweep: 0,
            replaced: Default::default(),
            free: Vec::new(),
            open: Default::default(),
            faulted: 0,
            holdings: 0,
            fault_order: Default::default(),
            fault_held: [0; 2],
            given: HashMap::new(),
            wanted: [vec![0; MEMORY_PAGES as usize / 64], vec![0; MEMORY_PAGES as usize / 64]],
            wanted_pages: [0; 2],
            room: None,
            full: false,
            turned: false,
            heaps: HashMap::new(),
            frame: u64::MAX,
            refused: Default::default(),
            stats: Stats::default(),
            counts: Default::default(),
            #[cfg(feature = "diagnostics")]
            dump: Default::default(),
            #[cfg(feature = "diagnostics")]
            trace: Default::default(),
        })
    }

    /// The directory's entry of `page`.
    fn entry(&self, page: u64) -> *mut u32 {
        debug_assert!(page < u64::from(MEMORY_PAGES));
        // SAFETY: inside the directory.
        unsafe { self.directory.0.add(page as usize * 2) }
    }

    fn set_entry(&mut self, page: u64, entry: Option<(usize, u64)>) {
        let ptr = self.entry(page);
        // SAFETY: two dwords in the live CPU directory, serialized by MEMORY.
        unsafe {
            let before = (ptr.read(), ptr.add(1).read());
            let after = entry.map_or((0, before.1), |(n, off)| (n as u32 + 1, off as u32));
            if before != after {
                ptr.add(1).write_volatile(after.1);
                ptr.write_volatile(after.0);
                if let Some(j) = &mut self.joined {
                    j.directory.insert(page);
                }
            }
        }
    }

    /// The place in `copies` of the copy that holds `page`, if one does.
    fn copy_of(&self, page: u64) -> Option<usize> {
        if page >= u64::from(MEMORY_PAGES) {
            return None;
        }
        // SAFETY: an entry of the directory.
        ((unsafe { self.entry(page).read() } & !MEMORY_READ_ONLY) as usize).checked_sub(1)
    }

    /// Where the first page of the structure at `address` is, for shaders.
    fn place_of(&self, address: u64) -> crate::raycounts::Place {
        use crate::raycounts::Place;
        match self.copy_of(address / PAGE) {
            None => Place::Nowhere,
            Some(n) if self.arenas.contains(&n) => Place::Arena,
            Some(_) => Place::Buffer,
        }
    }

    /// Whether `page` can be given a place: in the directory, not turned down
    /// this frame, and the title's GPU memory. (A shader's pointer, or a
    /// constant taken for an address, may be anything.)
    fn possible(&mut self, page: u64) -> bool {
        // Not the last entry: addresses past the directory read it, and it
        // stays empty.
        if page < 0x1_0000 || page >= u64::from(MEMORY_PAGES) - 1 || self.refused.contains(&page) {
            return false;
        }
        let at = (page * PAGE) as usize;
        let ours = crate::texture::committed(at as *const u8, PAGE as usize)
            && crate::watch::writes(at, at + PAGE as usize, true).is_some();
        if !ours {
            self.refused.insert(page);
            self.stats.unknown += 1;
        }
        ours
    }

    /// Gives a copy a number, if one is left.
    fn number(&mut self, shadow: Arc<Shadow>) -> Option<usize> {
        let key = Arc::as_ptr(&shadow) as usize;
        if let Some(&n) = self.numbers.get(&key) {
            return Some(n);
        }
        if self.copies.len() >= COPIES as usize {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| tracing::warn!(COPIES, "title memory by address: no number left for another copy; its pages read zeros"));
            return None;
        }
        // SAFETY: a live buffer.
        let flags = unsafe { shadow.buffer.GetDesc() }.Flags;
        if flags.0 & D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0 == 0 {
            return None;
        }
        self.copies.push(shadow);
        let n = self.copies.len() - 1;
        self.numbers.insert(key, n);
        Some(n)
    }

    /// Gives `page` a place for a list that names it, if it has none and the
    /// memory is the title's; whether it has one then.
    fn map(&mut self, page: u64) -> bool {
        self.map_for(page, None)
    }

    /// [`Memory::map`]; `fault`: for a page a shader found empty (whether the
    /// builder did), which takes an arena's place only within
    /// [`Memory::fault_room`].
    fn map_for(&mut self, page: u64, fault: Option<bool>) -> bool {
        if self.copy_of(page).is_some() {
            if fault.is_none() {
                self.adopt(page);
            }
            return true;
        }
        if !self.possible(page) {
            return false;
        }
        let start = page * PAGE;
        if crate::shadow::in_buffer(start, PAGE).is_some() {
            let Some(shadow) = crate::shadow::find(start, PAGE) else {
                return false;
            };
            let fresh = !self.numbers.contains_key(&(Arc::as_ptr(&shadow) as usize));
            let Some(n) = self.number(shadow.clone()) else {
                return false;
            };
            // Every page the copy holds whole, not only the one asked for.
            // shortcut: a page of a title buffer inside this one that has a
            // copy of its own is given this copy too.
            if fresh {
                let (first, len) = shadow.span();
                let mut at = first.next_multiple_of(PAGE);
                while at + PAGE <= first + len && at / PAGE < u64::from(MEMORY_PAGES) - 1 {
                    let entry = self.entry(at / PAGE);
                    // SAFETY: an entry of the directory.
                    if unsafe { entry.read() } == 0 {
                        self.set_entry(at / PAGE, Some((n | MEMORY_READ_ONLY as usize, at - first)));
                    }
                    at += PAGE;
                }
            }
            // SAFETY: as above.
            if unsafe { self.entry(page).read() } == 0 {
                self.set_entry(page, Some((n | MEMORY_READ_ONLY as usize, start - shadow.span().0)));
            }
            return true;
        }
        // Small title buffers in it: what the builder stores in them comes
        // back, so title memory itself.
        if self.windows < WINDOWS && crate::shadow::small_buffer_in(start, PAGE, BACK) {
            if let Some(backing) = crate::shadow::by_address(start, PAGE)
                && let Some(n) = self.number(backing.shadow().clone())
            {
                drop(backing.publish());
                self.windows += 1;
                self.set_entry(page, Some((n, 0)));
                return true;
            }
            return false;
        }
        if fault.is_some() && (self.full || !self.fault_room()) {
            (self.full, self.turned) = (true, true);
            return false;
        }
        if self.pages.len() >= MOST {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| tracing::warn!(MOST, "title memory by address: no more pages are taken; others read zeros"));
            return false;
        }
        if self.free.is_empty() && !self.another() {
            return false;
        }
        let Some(slot) = self.free.pop() else {
            return false;
        };
        self.hold(page, slot);
        if let Some(builds) = fault
            && let Some(held) = self.pages.get_mut(&page)
        {
            let kind = usize::from(builds);
            held.fault = kind as u8 + 1;
            self.fault_order[kind].push_back((page, held.serial));
            self.fault_held[kind] += 1;
        }
        true
    }

    /// A list names `page`, or a packed structure is unpacked in it: if it
    /// was held from a fault it is not given back any more (it may hold what
    /// is on the card alone, as any page a list names).
    fn adopt(&mut self, page: u64) {
        if self.fault_held == [0, 0] {
            return;
        }
        if let Some(held) = self.pages.get_mut(&page)
            && held.fault != 0
        {
            self.fault_held[usize::from(held.fault) - 1] -= 1;
            held.fault = 0;
            self.stats.adopted += 1;
        }
    }

    /// Whether the card has room for another arena, by the rule its copy is
    /// made by ([`crate::shadow::by_address`], `crate::resource::by_address_room`:
    /// under 97 hundredths of the budget with the render targets still to
    /// come; past it the arena lies in the PC's memory and every step of
    /// every ray crosses the bus). Asked once a frame.
    fn card_room(&mut self) -> bool {
        *self.room.get_or_insert_with(|| {
            host()
                .and_then(|h| h.video_memory())
                .is_none_or(|[budget, used, ..]| crate::resource::by_address_room(budget, used, ARENA + crate::guide::reserve()))
        })
    }

    /// Room for one more page from a fault: under [`FAULT_PAGES`], while the
    /// card has room for the arena it may come to take; else the place of
    /// the oldest such page.
    fn fault_room(&mut self) -> bool {
        (self.fault_held[0] + self.fault_held[1] < FAULT_PAGES && self.card_room()) || self.give_back()
    }

    /// Gives back the oldest page held from a fault, unless it is younger
    /// than [`FAULT_YOUNG`] frames. Whether it is still read is not known (a
    /// present page leaves no note): if it is, its note comes back with the
    /// next frame and [`Memory::take_faults`] makes it again, first.
    fn give_back(&mut self) -> bool {
        let kind = goes_first(self.fault_held);
        while let Some(&(page, serial)) = self.fault_order[kind].front() {
            let Some(born) = self.pages.get(&page).filter(|h| h.serial == serial && h.fault != 0).map(|h| h.born) else {
                // Named by a list since, or gone.
                self.fault_order[kind].pop_front();
                continue;
            };
            if self.frame.wrapping_sub(born) < FAULT_YOUNG {
                return false;
            }
            self.fault_order[kind].pop_front();
            self.let_go(page);
            self.given.insert(page, (self.frame, false));
            self.stats.given += 1;
            return true;
        }
        false
    }

    /// `page`, held from a fault, is given up: its place is free and shaders
    /// find it empty again.
    fn let_go(&mut self, page: u64) {
        let Some(held) = self.pages.remove(&page) else { return };
        if held.fault != 0 {
            self.fault_held[usize::from(held.fault) - 1] -= 1;
        }
        if let Some(j) = &mut self.joined {
            j.pages.remove(&held.slot);
        }
        self.set_entry(page, None);
        self.free.push(held.slot);
    }

    /// The age in frames of the oldest page held from a fault.
    fn oldest(&mut self) -> u64 {
        let mut age = 0;
        for kind in 0..2 {
            while let Some(&(page, serial)) = self.fault_order[kind].front() {
                match self.pages.get(&page) {
                    Some(h) if h.serial == serial && h.fault != 0 => {
                        age = age.max(self.frame.wrapping_sub(h.born));
                        break;
                    }
                    _ => {
                        self.fault_order[kind].pop_front();
                    }
                }
            }
        }
        age
    }

    /// Another arena's pages. Older arenas never move and a new arena is
    /// not made visible until all its allocations and its number exist.
    fn another(&mut self) -> bool {
        let remaining = MOST.saturating_sub(self.pages.len() + self.free.len());
        let fallback = arena_fallback();
        let mut attempts = 0;
        let added = grow_arena(remaining, fallback, |len| {
            attempts += 1;
            self.add_arena(len)
        });
        if let Some(len) = added
            && attempts > 1
        {
            tracing::info!(bytes = len, attempts, free_pages = self.free.len(), "title memory by address: smaller arena published after allocation failure");
        }
        added.is_some()
    }

    fn add_arena(&mut self, len: u64) -> Result<(), ArenaAddError> {
        debug_assert!(len > 0 && len <= ARENA && len.is_multiple_of(PAGE));
        let source = if self.joined.is_some() {
            None
        } else {
            Some(Reservation::new(len as usize).ok_or_else(|| {
                note_unpublished_backing(len, "arena source allocation");
                ArenaAddError::Source
            })?)
        };
        let backing = match &source {
            Some(source) => crate::shadow::by_address(source.address() as u64, len),
            None => crate::shadow::by_address_joined(len),
        }.ok_or_else(|| {
            note_unpublished_backing(len, "arena buffer");
            ArenaAddError::Buffer
        })?;
        let n = numbered_arena(source, backing, |b| self.number(b.shadow().clone()), |b| drop(b.publish()))
            .ok_or_else(|| {
                note_unpublished_backing(len, "arena descriptor");
                ArenaAddError::Descriptor
            })?;
        self.arenas.push(n);
        // The lowest first, exactly the pages physically allocated.
        self.free.extend((0..(len / PAGE) as usize).rev().map(|i| ArenaSlot { copy: n, offset: i * PAGE as usize }));
        Ok(())
    }

    /// Bind `page` to a slot that was taken from the free list.
    fn hold(&mut self, page: u64, slot: ArenaSlot) {
        self.holdings = self.holdings.checked_add(1).expect("by-address slot generation exhausted");
        let serial = self.holdings;
        if let Some(j) = &mut self.joined {
            // The new owner initializes *every* dword before its directory entry can be frozen.
            let cpu = slot.cpu_address(&self.copies[slot.copy]);
            crate::host::copy_mapped(cpu as *mut u8, (page * PAGE) as *const u8, PAGE as usize, false);
            j.pages.insert(slot, (serial, PageJournal::whole(serial, PAGE as usize / 4)));
            self.stats.initial_forced += PAGE;
        }
        self.pages.insert(
            page,
            Held { slot, taken: 0, looked: u64::MAX, born: self.frame, serial, fault: 0, owners: 0, theirs: false },
        );
        self.order.push((page, serial));
        self.set_entry(page, Some((slot.copy, slot.offset as u64)));
    }

    /// Where the arena page `page` of title memory lies on the card: the
    /// arena's buffer and the byte in it.
    fn card_page(&self, page: u64) -> Option<(ID3D12Resource, u64)> {
        let held = self.pages.get(&page)?;
        let shadow = self.copies.get(held.slot.copy)?;
        Some((shadow.buffer.clone(), held.slot.offset as u64))
    }

    /// The host's ray guide does its frame's work in `list`
    /// ([`crate::guide::work`]), once a list: the copies back of static
    /// structures need the arenas as every list finds them, before the list
    /// uses them itself.
    fn guide_work(&self, list: &HostList) {
        if crate::guide::level() >= 2 && list.first_use(LIST_GUIDED) {
            crate::guide::work(list, crate::frame::current(), &|page| self.card_page(page));
        }
    }

    /// `heap`'s run of slots with a view of each numbered copy, made or
    /// brought up to the copies there are ([`ready`] does the same): the
    /// slot of its null view.
    fn run(&mut self, list: &HostList, heap: &HostHeap) -> Option<u32> {
        if let Some(joined) = &mut self.joined {
            let run = heap.memory_slots(COPIES)?;
            let key = Arc::as_ptr(run) as usize;
            if list.first_use(key) {
                joined.heaps.insert(key, Arc::downgrade(run));
                list.hold_memory_slots(run.clone());
            }
            return Some(run.base);
        }
        let key = heap.id();
        let (base, made) = match self.heaps.get(&key) {
            Some(&run) => run,
            None => {
                let base = heap.dynamic(COPIES + 1)?;
                for n in 0..=COPIES {
                    heap.null_raw_uav_at(base + n);
                }
                (base, 0)
            }
        };
        for (n, shadow) in self.copies.iter().enumerate().skip(made as usize) {
            let (_, len) = shadow.span();
            heap.raw_uav_at(base + 1 + n as u32, &shadow.buffer, 0, len);
        }
        self.heaps.insert(key, (base, self.copies.len() as u32));
        Some(base)
    }

    /// Drop exactly the claim this packed structure acquired. Last release
    /// cancels any unfrozen journal together with its old directory mapping.
    fn release_packed(&mut self, page: u64) {
        let held = self.pages.get_mut(&page).expect("a packed claim has an arena page");
        held.owners -= 1;
        if held.owners == 0 && held.theirs {
            self.let_go(page);
        }
    }

    /// The packed structure at this position in the sweep is gone.
    fn gone(&mut self, index: usize) {
        let address = self.packed_order.swap_remove(index);
        let packed = self.packed.remove(&address).expect("packed order contains only live addresses");
        crate::guide::went(address);
        for page in packed.owned {
            self.release_packed(page);
        }
        self.stats.gone += 1;
    }

    /// Whether the packed structure at `address` is still in title memory.
    fn there(&self, address: u64) -> bool {
        let mut header = [0u8; 8];
        crate::texture::committed(address as *const u8, 8) && {
            crate::host::copy_mapped(header.as_mut_ptr(), address as *const u8, 8, false);
            self.packed.get(&address).is_some_and(|p| p.header == u64::from_le_bytes(header))
        }
    }

    /// Looks at some of the pages and packed structures again.
    fn look_again(&mut self) {
        for _ in 0..self.order.len().div_ceil(SWEEP) {
            self.sweep = (self.sweep + 1) % self.order.len();
            let (page, serial) = self.order[self.sweep];
            let fault = self.pages.get(&page).filter(|h| h.serial == serial).map(|h| h.fault);
            // The title's memory under a page from a fault is gone: so is
            // what was read there. (A question to the system: put for a
            // page every fourth time the sweep comes to it.)
            let dead = fault.is_some_and(|f| f != 0)
                && (self.frame / SWEEP as u64 + page).is_multiple_of(4)
                && !crate::texture::committed((page * PAGE) as *const u8, PAGE as usize);
            if dead {
                self.let_go(page);
                self.stats.dead += 1;
            }
            if fault.is_some() && !dead {
                self.bring(page, page + 1);
            } else {
                self.order.swap_remove(self.sweep);
                if self.order.is_empty() {
                    break;
                }
            }
        }
        self.sweep_packed(crate::host::submissions().1);
    }

    fn sweep_packed(&mut self, finished: u64) {
        // Do not return an old slot while the submission that replaced its
        // owner may still see the old directory. From here we rely on the
        // same directory refresh and lifetime assumptions as ordinary gone.
        while self.replaced.front().is_some_and(|(submission, _)| *submission <= finished) {
            let (_, pages) = self.replaced.pop_front().unwrap();
            for page in pages {
                self.release_packed(page);
            }
        }
        for _ in 0..self.packed_order.len().div_ceil(SWEEP) {
            let index = self.packed_sweep % self.packed_order.len();
            if self.there(self.packed_order[index]) {
                self.packed_sweep = index + 1;
            } else {
                self.gone(index);
                self.packed_sweep = index;
                if self.packed_order.is_empty() {
                    break;
                }
            }
        }
    }

    /// A dispatch of the builder was given `address` to write: if it is in a
    /// title buffer's copy, stores by address reach that from here on.
    fn opens(&mut self, address: u64) {
        let Some(n) = self.map(address / PAGE).then(|| self.copy_of(address / PAGE)).flatten() else {
            return;
        };
        if self.pages.contains_key(&(address / PAGE)) || !self.open.insert(n) {
            return;
        }
        // (Its pages hold what the CPU writes beside the builder's scratch.)
        self.copies[n].keep_stores();
        let (first, len) = self.copies[n].span();
        tracing::info!(
            start = format_args!("{first:#x}"),
            len,
            "title memory by address: the structure builder may store in a title buffer"
        );
        for page in first.div_ceil(PAGE)..(first + len) / PAGE {
            if self.copy_of(page) == Some(n) {
                self.set_entry(page, Some((n, page * PAGE - first)));
            }
        }
    }

    /// [`Memory::map`] of the pages of `[address, address + len)`, up to the
    /// first that is not the title's, and what the title wrote there since
    /// they were taken goes into the arenas.
    fn ready(&mut self, address: u64, len: u64) {
        let first = address / PAGE;
        let mut end = first;
        while end * PAGE < address + len && self.map(end) {
            end += 1;
        }
        self.bring(first, end);
    }

    /// Takes the pages `[first, end)` that are in arenas from title memory
    /// where it wrote them.
    fn bring(&mut self, first: u64, end: u64) {
        // Once a frame: the builder names the same pages list after list.
        let frame = self.frame;
        if !(first..end).any(|page| self.pages.get(&page).is_some_and(|h| h.looked != frame)) {
            return;
        }
        let started = std::time::Instant::now();
        let answer = crate::watch::writes((first * PAGE) as usize, (end * PAGE) as usize, true);
        for page in first..end {
            let Some(held) = self.pages.get_mut(&page) else {
                continue;
            };
            if held.looked == frame {
                continue;
            }
            held.looked = frame;
            self.stats.looked += 1;
            let wrote = answer
                .as_ref()
                .map(|(_, w)| w.binary_search_by_key(&(page as usize), |w| w.0).map_or(0, |i| w[i].1));
            let now = answer.as_ref().map_or(1, |a| a.0);
            let stale = held.taken == 0 || wrote.is_none_or(|w| w > held.taken);
            if !stale {
                continue;
            }
            let never = std::mem::replace(&mut held.taken, now.max(1)) == 0;
            let shadow = &self.copies[held.slot.copy];
            if let Some(j) = &mut self.joined {
                // hold() already initialized the slot and forced its first cut.
                // A first write-watch scan *after* that cut is an ordinary observation:
                // unchanged CPU words may now have GPU-owned values.
                let mut title = [0u32; PIECE / 4];
                for piece in (0..PAGE as usize).step_by(PIECE) {
                    crate::host::copy_mapped(title.as_mut_ptr().cast(), ((page * PAGE) as usize + piece) as *const u8, PIECE, false);
                    self.stats.changed += j.observe(held, shadow, piece, &title, false) as u64 * 4;
                }
                continue;
            }
            let base = held.slot.offset;
            let source = held.slot.cpu_address(shadow);
            let mut title = [0u8; PIECE];
            for piece in (0..PAGE as usize).step_by(PIECE) {
                let from = (page * PAGE) as usize + piece;
                // (Pages that are not there read as zeros.)
                crate::host::copy_mapped(title.as_mut_ptr(), from as *const u8, PIECE, false);
                // SAFETY: a page of an arena of ours, under the mutex.
                let ours = unsafe { std::slice::from_raw_parts_mut((source + piece) as *mut u8, PIECE) };
                self.stats.changed += merge(&title, ours, never) as u64 * 4;
            }
            if never {
                self.stats.initial_forced += PAGE;
                shadow.resend(base, base + PAGE as usize);
            }
        }
        self.stats.micros += started.elapsed().as_micros() as u64;
    }

    /// The bytes of a packed structure title memory has at `address` by now,
    /// and its first two dwords.
    fn packed_at(&self, address: u64) -> Option<(u64, u64)> {
        if address & 0xFF != 0 {
            return None;
        }
        let mut header = [0u8; 8];
        crate::host::copy_mapped(header.as_mut_ptr(), address as *const u8, 8, false);
        let header = u64::from_le_bytes(header);
        Some((packed_len(header)?, header))
    }

    /// At the submission of a list whose builder dispatch was given `address`
    /// outside buffers, in the order of its copies: what title memory has
    /// there now goes up. When the dispatch is recorded it may not be there
    /// yet: the title's queue waits for its streaming. (Nothing is asked of
    /// the write watch here: the submission's asking stands.)
    fn land(&mut self, address: u64, submission: u64) {
        let page = address / PAGE;
        if !crate::texture::committed((page * PAGE) as *const u8, PAGE as usize) {
            return;
        }
        let Some((len, header)) = self.packed_at(address) else {
            // Anything else: what came since its page was first taken.
            for page in page..=(address + VIEW - 1) / PAGE {
                if self.pages.get(&page).is_some_and(|h| h.born + YOUNG >= self.frame) {
                    self.take(page, 0, PAGE as usize, false);
                }
            }
            return;
        };
        match self.packed.get_mut(&address) {
            Some(known) if known.header == header => {
                debug_assert_eq!(known.len, len);
                let soon = known.frame + AGAIN >= self.frame;
                known.frame = self.frame;
                crate::guide::came(address, len, header, self.frame);
                if soon {
                    return;
                }
            }
            _ => self.claim_packed(address, len, header, submission),
        }
        for page in packed_pages(address, len) {
            let from = address.max(page * PAGE) - page * PAGE;
            let to = (address + len).min((page + 1) * PAGE) - page * PAGE;
            if self.pages.contains_key(&page) {
                self.stats.packed_forced += to - from;
            }
            self.take(page, from as usize, to as usize, true);
        }
        self.stats.packed += 1;
    }

    fn claim_packed(&mut self, address: u64, len: u64, header: u64, submission: u64) {
        // The directory's shadow may already have been snapped. Freeing and
        // placing intersecting pages again can change their slots (the free
        // list is LIFO), so the builder would unpack into the wrong places.
        let before = if let Some(old) = self.packed.remove(&address) {
            self.stats.gone += 1;
            crate::guide::went(address);
            old.owned
        } else {
            self.packed_order.push(address);
            Vec::new()
        };
        crate::guide::came(address, len, header, self.frame);
        let pages = packed_pages(address, len);
        let mut owned = Vec::new();
        let mut before = before.into_iter().peekable();
        for page in pages {
            if before.next_if_eq(&page).is_some() {
                // Transfer the old claim without touching the slot or directory.
                owned.push(page);
                continue;
            }
            let new = self.copy_of(page).is_none();
            if new && !self.place(page) {
                continue;
            }
            if let Some(held) = self.pages.get_mut(&page) {
                // A claimed fault page is no longer eligible for recycling.
                held.owners += 1;
                held.theirs |= new;
                owned.push(page);
                self.adopt(page);
            }
        }
        // Same start, so any claims not transferred are beyond the new end.
        // Keep them out of the free list at this cut, even if unshared.
        if before.peek().is_some() {
            self.replaced.push_back((submission, before.collect()));
        }
        self.packed.insert(address, Packed { frame: self.frame, len, header, owned });
        self.stats.packed_bytes += len;
        if crate::raycounts::on() {
            // Its header, as title memory has it (the first 8 bytes
            // were just read there; a packed structure begins on 256
            // bytes and is 128 long at least).
            let mut head = [0u8; crate::raycounts::HEADER];
            crate::host::copy_mapped(head.as_mut_ptr(), address as *const u8, head.len().min(len as usize), false);
            let place = self.place_of(address);
            self.counts.structure(address, &head, place);
        }
    }

    /// A place in an arena for a page of committed title memory, at a
    /// submission: only one there is already (the list brings up the arenas
    /// it knew when it was recorded).
    fn place(&mut self, page: u64) -> bool {
        if page < 0x1_0000
            || page >= u64::from(MEMORY_PAGES) - 1
            || !crate::texture::committed((page * PAGE) as *const u8, PAGE as usize)
            || crate::shadow::in_buffer(page * PAGE, PAGE).is_some()
        {
            return false;
        }
        let Some(slot) = self.free.pop() else {
            return false;
        };
        self.hold(page, slot);
        if self.joined.is_none() {
            crate::watch::wrote(self.entry(page) as usize, 8);
            self.stats.initial_forced += PAGE;
            self.take(page, 0, PAGE as usize, true);
        } // joined hold() already captured the whole new generation.
        true
    }

    /// Bytes `from..to` of `page` from title memory into its arena's page, at
    /// a submission; `whole`: sent whether they differ from those last taken
    /// or not.
    fn take(&mut self, page: u64, from: usize, to: usize, whole: bool) {
        let Some(held) = self.pages.get(&page) else { return };
        let shadow = &self.copies[held.slot.copy];
        if let Some(j) = &mut self.joined {
            assert!(from.is_multiple_of(4) && to.is_multiple_of(4), "unaligned arena input");
            let mut title = [0u32; PIECE / 4];
            let mut at = from;
            while at < to {
                let n = (PIECE - at % PIECE).min(to - at);
                crate::host::copy_mapped(title.as_mut_ptr().cast(), ((page * PAGE) as usize + at) as *const u8, n, false);
                j.observe(held, shadow, at, &title[..n / 4], whole);
                at += n;
            }
            return;
        }
        let base = held.slot.offset;
        let source = held.slot.cpu_address(shadow);
        let mut title = [0u8; PIECE];
        let mut at = from;
        while at < to {
            let n = (PIECE - at % PIECE).min(to - at);
            crate::host::copy_mapped(title.as_mut_ptr(), (page as usize * PAGE as usize + at) as *const u8, n, false);
            // SAFETY: a page of an arena of ours, under the mutex.
            let ours = unsafe { std::slice::from_raw_parts_mut((source + at) as *mut u8, n) };
            if *ours != title[..n] {
                ours.copy_from_slice(&title[..n]);
                crate::watch::wrote(source + at, n);
            }
            at += n;
        }
        if whole {
            shadow.resend(base + from, base + to);
        }
    }

    /// The pages shaders found empty since the last frame: those that are
    /// the title's get a place, at most [`FAULTS`] a frame, and at most
    /// [`FAULT_PAGES`] arena pages are held so.
    fn take_faults(&mut self) {
        let mut raw = Vec::new();
        // (Dword 0 of each half is a sink.)
        for i in (1..2 * MEMORY_FAULTS as usize).filter(|&i| i != MEMORY_FAULTS as usize) {
            // SAFETY: inside the faults' mapping; the GPU may be writing,
            // a number missed now is written again next frame.
            let at = unsafe { self.faults.1.add(i) };
            // SAFETY: as above.
            let page = unsafe { at.read_volatile() };
            if page != 0 {
                raw.push((u64::from(page), i > MEMORY_FAULTS as usize));
                // SAFETY: as above.
                unsafe { at.write_volatile(0) };
            }
        }
        if raw.is_empty() {
            return;
        }
        let mut pages = noted(raw);
        let builders = pages.iter().filter(|p| p.1).count();
        // Below 4 GiB there is no title memory a shader reads by address: a
        // pointer made of zeros, or of something that is no pointer.
        let low = pages.partition_point(|p| p.0 < 0x1_0000);
        let frame = self.frame;
        let mut again = 0;
        for &(page, _) in &pages[low..] {
            for i in 0..2 {
                self.wanted_pages[i] += u64::from(mark(&mut self.wanted[i], page));
            }
            if let Some(given) = self.given.get_mut(&page)
                && !given.1
                && frame.wrapping_sub(given.0) <= FAULT_SOON
            {
                given.1 = true;
                again += 1;
            }
        }
        // Each is an access that read 0 or was dropped.
        static SAID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let said = SAID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let say = said < 40 || said.is_multiple_of(100);
        if budget_probe() && say {
            self.sample_faults(&pages);
        }
        // (Of those above 4 GiB: the others are counted, and tell nothing.)
        let some: Vec<String> = pages[low..]
            .iter()
            .step_by(pages[low..].len().div_ceil(12).max(1))
            .filter(|_| say)
            .map(|&(p, _)| format!("{:#x}", p * PAGE))
            .collect();
        // Those given back and wanted again first: they are read.
        if !self.given.is_empty() {
            let given = &self.given;
            pages.sort_by_cached_key(|p| !given.contains_key(&p.0));
        }
        let (mut made, gave) = (0, self.stats.given);
        // Why the others got none: the frame's limit; no room (the limit of
        // pages from faults with its oldest too young to go, or the card's
        // memory: only arena pages, a title buffer's copy takes none); not
        // the title's memory; no place (a copy that cannot be numbered, no
        // arena).
        let mut left = [0u32; 4];
        for &(page, builds) in &pages {
            if self.copy_of(page).is_some() {
                continue;
            }
            if page < 0x1_0000 || page >= u64::from(MEMORY_PAGES) - 1 || self.refused.contains(&page) {
                left[2] += 1;
            } else if made >= FAULTS {
                left[0] += 1;
            } else if self.joined.is_some() && self.faulted >= JOINED_FAULT_LIMIT {
                left[1] += 1;
            } else if self.map_for(page, self.joined.is_none().then_some(builds)) {
                made += 1;
                self.faulted += 1;
                self.given.remove(&page);
                self.bring(page, page + 1);
            } else if self.refused.contains(&page) {
                left[2] += 1;
            } else if std::mem::take(&mut self.turned) {
                left[1] += 1;
            } else {
                left[3] += 1;
            }
        }
        let s = &mut self.stats;
        s.faults += pages.len() as u64;
        s.made += made as u64;
        for (sum, n) in s.left.iter_mut().zip(left) {
            *sum += u64::from(n);
        }
        s.low += low as u64;
        s.builders += builders as u64;
        s.again += again;
        if say {
            let (given_back, oldest) = (self.stats.given - gave, self.oldest());
            tracing::warn!(
                frame = self.frame,
                pages = pages.len(),
                made,
                held = self.pages.len(),
                over_the_frame = left[0],
                no_room = left[1],
                not_the_titles = left[2],
                no_place = left[3],
                below_4_gib = low,
                by_the_builder = builders,
                from_faults = self.fault_held[0] + self.fault_held[1],
                given_back,
                wanted_again = again,
                oldest,
                ?some,
                "title memory by address: shaders touched pages that had no copy (those accesses read 0 or were dropped); those that are the title's are there now"
            );
        }
    }

    fn sample_faults(&self, pages: &[(u64, bool)]) {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEMORY_BASIC_INFORMATION, VirtualQuery};
        let mut categories = [0u32; 5];
        let n = pages.len().min(64);
        for i in 0..n {
            let (page, _) = pages[(2 * i + 1) * pages.len() / (2 * n)];
            let at = (page * PAGE) as usize;
            let range = page >= 0x1_0000 && page < u64::from(MEMORY_PAGES) - 1;
            let mapped = range && self.copy_of(page).is_some();
            let registered = range && !mapped && crate::shadow::in_buffer(page * PAGE, PAGE).is_some();
            let mut committed = false;
            if range && !mapped && !registered {
                let mut info = MEMORY_BASIC_INFORMATION::default();
                // SAFETY: this only queries the address, never reads its contents.
                let ok = unsafe { VirtualQuery(at as *const _, &mut info, std::mem::size_of_val(&info)) };
                committed = ok != 0 && info.State == MEM_COMMIT
                    && (info.BaseAddress as usize).saturating_add(info.RegionSize) >= at + PAGE as usize;
            }
            categories[fault_bucket(page, mapped, registered, committed)] += 1;
        }
        let [outside, in_directory, in_buffer, committed, not_fully_committed] = categories;
        let (started, landed) = crate::host::submissions();
        tracing::info!(frame = self.frame, rows = pages.len(), samples = n, outside, in_directory, in_buffer,
            committed, not_fully_committed, started, landed, previous_admissions = self.faulted,
            "BVH fault sample before repair (CPU state; GPU may have seen an older directory)");
    }

    /// The structures named in a list's upload memory around `address`
    /// (instances of a top-level build: a structure's address is their last
    /// 8 bytes): the first page of each.
    fn named_in_upload(&mut self, address: u64) {
        let Some((from, len)) = crate::upload::block(address as usize) else {
            return;
        };
        if crate::raycounts::on() && self.counts.wants_list(self.frame) {
            // SAFETY: as below; bytes this time.
            let bytes = unsafe { std::slice::from_raw_parts(from as *const u8, len) };
            let mut counts = std::mem::take(&mut self.counts);
            counts.list(bytes, |structure| self.place_of(structure));
            self.counts = counts;
        }
        // SAFETY: the block is handed out and stays mapped; the title wrote
        // it before it recorded the dispatch.
        let words = unsafe { std::slice::from_raw_parts(from as *const u64, len / 8) };
        let mut seen = std::collections::HashSet::new();
        for &word in words {
            if word & 0xFF == 0 && (1 << 32..1 << 37).contains(&word) && seen.insert(word / PAGE) && self.map(word / PAGE) {
                let page = word / PAGE;
                self.bring(page, page + 1);
            }
        }
    }

    /// A small title buffer whose results come back, if its pages are
    /// windows of title memory itself (or a copy of the buffer's own).
    fn small(&mut self, list: &HostList, start: u64, len: u64) {
        let mut at = start;
        while at < start + len {
            let page = at / PAGE;
            let n = ((page + 1) * PAGE).min(start + len) - at;
            self.map(page);
            if let Some(k) = self.copy_of(page)
                && !self.pages.contains_key(&page)
            {
                self.copies[k].refresh(list, at, n);
                self.copies[k].gpu_writes(list, at, n);
                self.stats.back += 1;
            }
            at += n;
        }
    }

    /// Every copy is brought up to date when `list` is submitted, after what
    /// it deferred so far (once until a copy of the title's intervenes).
    fn bring_up(&self, list: &HostList) {
        if self.joined.is_none() {
            let (start, len) = self.directory.1.span();
            self.directory.1.refresh(list, start, len);
        }
        for (i, shadow) in self.copies.iter().enumerate() {
            if self.joined.is_some() && self.arenas.contains(&i) {
                continue; // CPU image belongs to the by-address owner, not the guest refresh code.
            }
            let (start, len) = shadow.span();
            shadow.refresh(list, start, len);
        }
    }

    /// Every ten seconds or so, what was used.
    fn report(&mut self) {
        let now = std::time::Instant::now();
        let (since, frame) = *self.stats.from.get_or_insert((now, self.frame));
        if now.duration_since(since).as_secs_f64() < 10.0 {
            return;
        }
        let frames = self.frame.wrapping_sub(frame).max(1) as f64;
        let oldest = self.oldest();
        let wanted = self.wanted_pages;
        self.wanted[1].fill(0);
        self.wanted_pages[1] = 0;
        // (What is not asked about any more.)
        let now_frame = self.frame;
        self.given.retain(|_, given| now_frame.wrapping_sub(given.0) < 2 * FAULT_YOUNG);
        for kind in 0..2 {
            if self.fault_order[kind].len() > 2 * self.fault_held[kind] + 4096 {
                let pages = &self.pages;
                self.fault_order[kind].retain(|&(p, serial)| pages.get(&p).is_some_and(|h| h.serial == serial && h.fault != 0));
            }
        }
        let s = std::mem::take(&mut self.stats);
        tracing::info!(
            "title memory by address: {} pages ({} MB) in {} arenas, {} copies in all; per frame {:.0} dispatches that read, {:.0} that build, \
             {:.1} pages that had no copy, {:.1} pages turned down, {:.1} results brought back; {:.0} pages looked at, {:.1} KB changed, \
             {:.1} packed structures ({} there), {:.2} ms; {} windows; since the last line {} KB of packed structures came and {} of them went, \
             and pages for constants {}, views written {}, others {}, upload memory {}, faults in all {}; \
             from faults {} pages held ({} MB of at most {}: the walking programs' {}, the builder's {}), the oldest {} frames old; \
             since the last line {} made, {} given back for others ({} of them wanted again within {} frames), \
             {} gone with the title's memory, {} named by a list since; per frame {:.1} not the title's ({:.1} of them below 4 GiB), \
             {:.1} over the frame's limit, {:.1} without room, {:.1} left by the builder; \
             pages wanted above 4 GiB: {} since the last line, {} in all",
            self.pages.len(),
            (self.pages.len() as u64 * PAGE) >> 20,
            self.arenas.len(),
            self.copies.len(),
            s.uses[0] as f64 / frames,
            s.uses[1] as f64 / frames,
            s.faults as f64 / frames,
            s.unknown as f64 / frames,
            s.back as f64 / frames,
            s.looked as f64 / frames,
            s.changed as f64 / 1024.0 / frames,
            s.packed as f64 / frames,
            self.packed.len(),
            s.micros as f64 / 1000.0 / frames,
            self.windows,
            s.packed_bytes >> 10,
            s.gone,
            s.came[0],
            s.came[1],
            s.came[2],
            s.came[3],
            self.faulted,
            self.fault_held[0] + self.fault_held[1],
            ((self.fault_held[0] + self.fault_held[1]) as u64 * PAGE) >> 20,
            FAULT_MB,
            self.fault_held[0],
            self.fault_held[1],
            oldest,
            s.made,
            s.given,
            s.again,
            FAULT_SOON,
            s.dead,
            s.adopted,
            s.left[2] as f64 / frames,
            s.low as f64 / frames,
            s.left[0] as f64 / frames,
            s.left[1] as f64 / frames,
            s.builders as f64 / frames,
            wanted[1],
            wanted[0]
        );
        if budget_probe() {
            let arenas = || self.arenas.iter().map(|&n| &self.copies[n]);
            let arena_span: u64 = arenas().map(|s| s.span().1).sum();
            let private_span: u64 = arenas().filter(|s| s.private_cpu_side()).map(|s| s.span().1).sum();
            let local_arena_span: u64 = arenas().filter(|s| s.by_address_on_card()).map(|s| s.span().1).sum();
            tracing::info!(frame = self.frame, frames, arena_span_mib = arena_span >> 20,
                arena_gpu_local_creation_mib = local_arena_span >> 20, arena_gpu_shared_creation_mib = (arena_span - local_arena_span) >> 20,
                cpu_source_reservation_mib = if self.joined.is_some() { 0 } else { arena_span >> 20 },
                cpu_stage_mapping_mib = (arena_span - private_span) >> 20, cpu_private_image_mib = private_span >> 20,
                directory_cpu_only = self.directory.1.private_cpu_side(), joined = self.joined.is_some(),
                directory_bytes = u64::from(MEMORY_PAGES) * 8, payload_looked_bytes = s.looked * PAGE,
                cpu_dword_changed_bytes = s.changed, page_init_forced_bytes = s.initial_forced,
                packed_forced_bytes = s.packed_forced, "BVH arena budget (nominal spans; decisions at creation, not residency; ranges may overlap)");
        }
        self.stats.from = Some((now, self.frame));
        if let Some(line) = self.counts.line() {
            tracing::info!("{line}");
        }
        self.census();
    }

    /// With the report: where the arenas' pages lie. A page in an arena in
    /// the PC's memory is read over the bus by every step of a ray that
    /// comes to it; a free place there is the next page's.
    fn census(&self) {
        // The places in `copies` of the arenas on the card.
        let on_card: std::collections::HashSet<usize> =
            self.arenas.iter().copied().filter(|&n| self.copies[n].by_address_on_card()).collect();
        // Held and free places: on the card, in the PC's memory.
        let mut held = [0usize; 2];
        let mut from_faults = [0usize; 2];
        for page in self.pages.values() {
            let place = usize::from(!on_card.contains(&page.slot.copy));
            held[place] += 1;
            from_faults[place] += usize::from(page.fault != 0);
        }
        let mut free = [0usize; 2];
        for slot in &self.free {
            free[usize::from(!on_card.contains(&slot.copy))] += 1;
        }
        let next = match self.free.last() {
            None => "none",
            Some(slot) if on_card.contains(&slot.copy) => "on the card",
            Some(_) => "in the PC's memory",
        };
        let room = match self.room {
            None => "not asked this frame",
            Some(true) => "yes",
            Some(false) => "no",
        };
        tracing::info!(
            "title memory by address, where its arenas lie: {} on the card with {} pages held ({} of them from faults) and {} places free; \
             {} in the PC's memory (read over the bus) with {} pages held ({} from faults) and {} places free; the next page's place: {}; \
             room on the card for another arena now: {}",
            on_card.len(),
            held[0],
            from_faults[0],
            free[0],
            self.arenas.len() - on_card.len(),
            held[1],
            from_faults[1],
            free[1],
            next,
            room
        );
    }
}

#[test]
fn joined_arena_cut_stages_a_new_generation_and_omits_reverted_dwords() {
    let _turn = crate::indirect::tests::warp_turn();
    let Some(mut m) = Memory::new_backing(true) else {
        assert!(std::env::var_os("VICTORY_REQUIRE_NATIVE_BVH_FIXTURE").is_none(), "no joined D3D12 backing");
        eprintln!("no D3D12 by-address host; skipping joined cut fixture");
        return;
    };
    m.add_arena(4 * PAGE).expect("short joined arena");
    let title = Reservation::new(2 * PAGE as usize).expect("two synthetic guest pages");
    let guest = title.address() as u64 / PAGE;
    let slot = m.free.pop().unwrap();
    let shadow = m.copies[slot.copy].clone();
    let base = slot.offset;
    let directory = m.directory.1.clone();
    m.hold(guest, slot);
    let local = Mutex::new(Some(m));

    let mut cut = SendCut(local.lock().unwrap());
    assert!(cut.stage());
    assert_eq!(shadow.card_dirty_now(), [(base, base + PAGE as usize)]);
    assert_eq!(directory.card_dirty_now(), [(0, u64::from(MEMORY_PAGES) as usize * 8)]);
    let packet = crate::shadow::card_dirty(0);
    assert!(packet.iter().any(|(s, _)| Arc::ptr_eq(s, &shadow)));
    cut.acknowledge();

    let mut state = local.lock().unwrap();
    let m = state.as_mut().unwrap();
    // The first ordinary scan can be *after* the initial cut. It must not
    // force the page again: a shader may already have changed it on the GPU.
    m.frame = 1;
    m.bring(guest, guest + 1);
    drop(state);
    let mut unchanged = SendCut(local.lock().unwrap());
    assert!(!unchanged.stage());
    unchanged.acknowledge();

    let mut state = local.lock().unwrap();
    let m = state.as_mut().unwrap();
    let held = m.pages.get(&guest).unwrap();
    let old_generation = held.serial;
    let joined = m.joined.as_mut().unwrap();
    joined.observe(held, &shadow, 4, &[7, 9], false);
    drop(state);
    // No immutable packet: dropping the cut retracts the advertisement, not its journal.
    let mut abandoned = SendCut(local.lock().unwrap());
    assert!(abandoned.stage());
    drop(abandoned);
    let mut state = local.lock().unwrap();
    let m = state.as_mut().unwrap();
    let held = m.pages.get(&guest).unwrap();
    m.joined.as_mut().unwrap().observe(held, &shadow, 4, &[0], false);
    drop(state);
    let mut cut = SendCut(local.lock().unwrap());
    assert!(cut.stage());
    assert_eq!(shadow.card_dirty_now(), [(base + 8, base + 12)]);
    assert!(directory.card_dirty_now().is_empty());
    drop(crate::shadow::card_dirty(0));
    cut.acknowledge();

    let mut state = local.lock().unwrap();
    let m = state.as_mut().unwrap();
    let held = m.pages.get_mut(&guest).unwrap();
    held.owners = 1;
    held.theirs = true;
    m.release_packed(guest);
    assert_eq!(m.free.pop(), Some(slot));
    m.hold(guest + 1, slot);
    assert!(m.pages[&(guest + 1)].serial > old_generation);
    assert!(m.copy_of(guest).is_none());
    drop(state);
    let mut cut = SendCut(local.lock().unwrap());
    assert!(cut.stage());
    assert_eq!(shadow.card_dirty_now(), [(base, base + PAGE as usize)]);
    assert_eq!(directory.card_dirty_now(), [(guest as usize * 8, (guest as usize + 2) * 8)]);
    drop(crate::shadow::card_dirty(0));
    cut.acknowledge();
}

#[test]
fn bvh_fault_sample_buckets_do_not_turn_cpu_commit_into_gpu_mapping() {
    assert_eq!(fault_bucket(1, false, false, false), 0);
    assert_eq!(fault_bucket(0x1_0000, true, true, true), 1);
    assert_eq!(fault_bucket(0x1_0000, false, true, true), 2);
    assert_eq!(fault_bucket(0x1_0000, false, false, true), 3);
    assert_eq!(fault_bucket(0x1_0000, false, false, false), 4);
}

/// A list with this key ([`HostList::used`]) asks the builder for sizes.
const SIZES: usize = usize::MAX - (9 << 33);

/// Whether a submission that asks for the sizes of structures is waited for,
/// and landed, before the title goes on (`VICTORY_BVH_SIZES_WAIT=1`; off).
///
/// Off: it does not help. In run light-15, with it, 33 of 154 copies had the
/// slot's old size still (all of them recorded one frame after the size was
/// asked for) against 53 of 230 in light-11, 48 of 275 dynamic structures
/// were good, and the title asks in every frame, so every frame waits (109 ms
/// against 90). The title reads the slot before our submission of the asking
/// list is through, or reads it for another purpose; not known.
///
/// The title asks for a new structure's compacted size (a program of one
/// thread stores it into a small buffer), reads it a frame or two later
/// without looking whether it is there, takes memory of that size and copies
/// the structure into it. With submissions that land up to two frames late it
/// read what the slot held before, some other structure's size, and the copy
/// wrote over its neighbours: of 230 such copies of run light-11, 99 were
/// asked for two frames earlier and landed in that frame, none of those with
/// the right size.
fn sizes_wait() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_BVH_SIZES_WAIT").is_some_and(|v| v == "1"))
}

/// Whether a dispatch of the builder is its program of a structure's size:
/// one thread, the structure's address and what to store (1: the compacted
/// size) as constants, a small title buffer to store into.
fn asks_size(written: &[u64], constants: &[u32], threads: Option<[u32; 3]>) -> bool {
    threads == Some([1, 1, 1])
        && matches!(*constants, [_, hi, 1..=3, ..] if (1..0x20).contains(&hi))
        && written.first().is_some_and(|&at| crate::shadow::in_buffer(at, 1).is_some_and(|b| b.1 <= BACK))
}

/// Whether one of `lists` asks for sizes.
pub(crate) fn asked_sizes<'a>(lists: impl Iterator<Item = &'a HostList>) -> bool {
    let mut lists = lists;
    let asked = sizes_wait() && lists.any(|l| l.used(SIZES));
    if asked {
        static TIMES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = TIMES.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        if n.is_power_of_two() || n.is_multiple_of(100) {
            tracing::info!(n, frame = crate::frame::current(), "submissions that ask for structures' sizes, waited for");
        }
    }
    asked
}

/// The notes of a frame (the page, whether the builder left it) in page
/// order, a page both left once, as the builder's.
fn noted(mut raw: Vec<(u64, bool)>) -> Vec<(u64, bool)> {
    raw.sort_unstable();
    raw.dedup_by(|later, first| {
        let same = first.0 == later.0;
        first.1 |= same && later.1;
        same
    });
    raw
}

/// Whose page from a fault is given back first, of `held` (the walking
/// programs', the builder's): the walking programs', which read the title's
/// own bytes and get them again whole. What the builder found empty it may
/// have stored in since, and that is on the card alone: its pages go only
/// once they are more than half of [`FAULT_PAGES`], or all there are.
fn goes_first(held: [usize; 2]) -> usize {
    usize::from(held[0] == 0 || held[1] > FAULT_PAGES / 2)
}

/// Sets `page`'s bit; whether it was not set.
fn mark(bits: &mut [u64], page: u64) -> bool {
    let Some(word) = bits.get_mut((page / 64) as usize) else {
        return false;
    };
    let bit = 1 << (page % 64);
    let new = *word & bit == 0;
    *word |= bit;
    new
}

/// Before a program that walks with the host's ray-tracing hardware for a
/// guide is bound in `list` (`VICTORY_RAY_GUIDE=2` and up): the host's own
/// top levels of the title's at `addresses` are made there
/// ([`crate::guide::tops`]), with what a walking program is bound for its
/// looks: the directory, the walking programs' half of the fault notes, and
/// `heap`'s run of the copies' views. The first answer: the list's compute
/// bindings were replaced. The second: every one of the top levels was made
/// in this list, and the program may be bound the host's guide table (else:
/// the table of no top level).
pub(crate) fn guide_tops(list: &HostList, heap: &HostHeap, addresses: &[u64]) -> (bool, bool) {
    let mut guard = MEMORY.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        *guard = Memory::new();
    }
    let Some(m) = guard.as_mut() else { return (false, false) };
    let Some(base) = m.run(list, heap) else { return (false, false) };
    // A list that has not come to title memory yet: the guide's copies back
    // and builds first, while the list has not touched the arenas.
    if !list.used(LIST_READ) {
        m.guide_work(list);
    }
    list.keep(&m.faults.0);
    let directory = &m.directory.1;
    crate::guide::tops(list, heap, base, directory.gpu(directory.span().0), m.faults.2, addresses, crate::frame::current())
}

/// The guide table (`victory_shader::emit::SLOT_GUIDE`) that guides no top
/// level, for the programs that walk the title's structures with the host's
/// ray-tracing hardware for a guide (`VICTORY_RAY_GUIDE=1`) while the host
/// has no structures of the title's: their node test finds no top level of
/// its table and walks as the console does. Its address on the card; made
/// once and kept for the process.
///
/// The host's own structures (`victory_shader::rays`: bottom levels from the
/// title's unpacked ones, a top level a frame from the title's instance
/// nodes by the pass `rays::TOP_PASS`, the table that names them) are not
/// built here yet.
pub(crate) fn no_guide() -> Option<u64> {
    static TABLE: std::sync::OnceLock<Option<(ID3D12Resource, u64)>> = std::sync::OnceLock::new();
    TABLE
        .get_or_init(|| {
            let (words, _) = victory_shader::rays::guide_table(&[], &[]);
            let (buffer, data) = host()?.shared_buffer(4 * words.len() as u64)?;
            crate::host::name(&buffer, || "title memory by address: the guide table of no top level".into());
            // SAFETY: a fresh mapping of at least that many bytes.
            unsafe { std::ptr::copy_nonoverlapping(words.as_ptr(), data.cast::<u32>(), words.len()) };
            // SAFETY: a live buffer.
            let gpu = unsafe { buffer.GetGPUVirtualAddress() };
            Some((buffer, gpu))
        })
        .as_ref()
        .map(|table| table.1)
}

/// The directory pages intersecting a nonempty packed range.
fn packed_pages(address: u64, len: u64) -> Range<u64> {
    address / PAGE..(address + len).div_ceil(PAGE)
}

/// The bytes of a packed structure whose first two dwords these are: the
/// version (6) with the marks of a bottom level and of one that is packed,
/// and its size unpacked in 64-byte nodes.
fn packed_len(header: u64) -> Option<u64> {
    let (version, nodes) = (header as u32, header >> 32);
    let marks = version >> 16;
    // The header counts its nodes of 64 bytes without the last one: the
    // builder's own program of a structure's size stores one more.
    let len = (nodes + 1) * 64;
    (version & 0xFFFF == 6 && marks & 0x8100 == 0x8100 && nodes > 0 && len <= PACKED).then_some(len)
}

/// Puts what `title` holds into `ours` (what was last taken): the dwords that
/// differ. How many.
fn merge(title: &[u8; PIECE], ours: &mut [u8], never: bool) -> usize {
    if never {
        ours.copy_from_slice(title);
        return PIECE / 4;
    }
    if ours == title {
        return 0;
    }
    let mut changed = 0;
    for (t, o) in title.chunks_exact(4).zip(ours.chunks_exact_mut(4)) {
        if t != o {
            o.copy_from_slice(t);
            changed += 1;
        }
    }
    changed
}

/// Before a draw whose shader reads title memory by address: what its
/// root arguments name is made ready (`addresses`: its root views, of them
/// `written` those it writes; `constants`: its root constants, see the
/// module), every numbered copy
/// has its view in `heap`'s run and is brought up to date when `list` is
/// submitted. None if the host cannot hold it; the draw is then dropped.
pub(crate) fn ready(
    list: &HostList,
    heap: &HostHeap,
    addresses: &[u64],
    written: &[u64],
    constants: &[u32],
    use_: Use,
    threads: Option<[u32; 3]>,
) -> Option<Ready> {
    let mut guard = MEMORY.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        *guard = Memory::new();
    }
    let m = guard.as_mut()?;
    let frame = crate::frame::current();
    if m.frame != frame {
        m.frame = frame;
        m.refused.clear();
        (m.room, m.full) = (None, false);
        m.take_faults();
        m.look_again();
        m.report();
        #[cfg(feature = "diagnostics")]
        m.trace.look(frame);
    }
    #[cfg(feature = "diagnostics")]
    if use_ != Use::Reads {
        m.trace.dispatch(frame, list, addresses, written, constants, threads);
    }
    let builds = use_ != Use::Reads;
    if builds && sizes_wait() && asks_size(written, constants, threads) {
        list.first_use(SIZES);
    }
    while builds && m.free.len() < SPARE && m.pages.len() + m.free.len() < MOST && m.another() {}
    m.stats.uses[usize::from(builds)] += 1;
    // Once per list and page named: the builder dispatches hundreds of times
    // a frame with the same arguments.
    let named = |kind: usize, at: u64| list.first_use(usize::MAX - (kind << 26) - (at / PAGE) as usize);
    // A title address in two constants (low dword, then bits 32 to 39), or
    // in one in 256-byte units (the builder's alone). A constant that only
    // looks like one names memory nothing reads; one that is not the title's
    // memory is refused.
    let held = |m: &Memory| m.pages.len() as u64;
    let before = held(m);
    for (i, &c) in constants.iter().enumerate() {
        if let Some(&high) = constants.get(i + 1)
            && (1..=0x1F).contains(&high)
            && c >= 0x1_0000
        {
            let at = u64::from(c) | u64::from(high) << 32;
            if named(1, at) {
                m.ready(at, 1);
            }
        }
        if builds && (0x0100_0000..0x2000_0000).contains(&c) {
            let at = u64::from(c) << 8;
            if named(1, at) {
                m.ready(at, 1);
            }
        }
    }
    let mut came = [held(m).saturating_sub(before), 0, 0, 0];
    if !builds && crate::raycounts::on() && m.counts.wants_walked(frame) {
        for &at in addresses.iter().filter(|&&a| a >= 1 << 32) {
            let place = m.place_of(at);
            m.counts.walked(at, place);
        }
    }
    for &at in addresses.iter().filter(|&&a| a >= 1 << 32) {
        // (Several structures to a page.)
        let mut packed = false;
        if builds
            && list.first_use(usize::MAX - (3 << 33) - (at >> 8) as usize)
            && crate::shadow::in_buffer(at, 1).is_none()
            && m.possible(at / PAGE)
        {
            // What it needs, as far as it is known now; the rest when the
            // list is submitted ([`Memory::land`]).
            if let Some((len, _)) = m.packed_at(at) {
                packed = true;
                for page in at / PAGE..=(at + len - 1) / PAGE {
                    let new = m.copy_of(page).is_none();
                    if m.map(page)
                        && new
                        && let Some(held) = m.pages.get_mut(&page)
                    {
                        held.theirs = true;
                    }
                }
                m.bring(at / PAGE, (at + len - 1) / PAGE + 1);
            }
            list.defer_host(move || {
                if let Some(m) = MEMORY.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                    m.land(at, crate::host::submissions().0);
                }
            });
            m.bring_up(list);
        }
        if builds && written.contains(&at) && list.first_use(usize::MAX - (4 << 33) - (at >> 2 & 0x7FFF_FFFF) as usize) {
            if let Some((start, len)) = crate::shadow::in_buffer(at, 1)
                && len <= BACK
                && use_ == (Use::Builds { back: true })
                && list.first_use(usize::MAX - (5 << 33) - (start >> 2 & 0x7FFF_FFFF) as usize)
            {
                m.small(list, start, len);
            }
            m.opens(at);
            if !packed && crate::shadow::in_buffer(at, 1).is_none() {
                #[cfg(feature = "diagnostics")]
                {
                    let built = m.dump.built.entry(at).or_insert((frame, frame, 0));
                    (built.1, built.2) = (frame, built.2 + 1);
                }
                let before = held(m);
                m.ready(at, BUILT);
                came[1] += held(m).saturating_sub(before);
                // (The host's ray guide builds its own of what the title
                // builds at run time, `VICTORY_RAY_GUIDE=4`: it looks on
                // the card whether a bottom level is there.)
                crate::guide::built(at, frame);
            }
        }
        if packed || !named(2, at) {
            continue;
        }
        let before = held(m);
        match crate::shadow::in_buffer(at, 1) {
            Some(_) => {
                m.ready(at, 1);
                m.named_in_upload(at);
                came[3] += held(m).saturating_sub(before);
            }
            None => {
                m.ready(at, if builds { VIEW } else { PAGE });
                came[2] += held(m).saturating_sub(before);
            }
        }
    }
    for (sum, n) in m.stats.came.iter_mut().zip(came) {
        *sum += n;
    }
    let base = m.run(list, heap)?;
    // Every copy by every list that has come to by-address memory, whoever
    // numbered it: an arena another list made while this one was being
    // recorded was brought up to date by that list's submission alone, which
    // may run after this one's (structures unpacked from zeros, and then
    // written over by the arena's first upload: in frames that stream much in
    // half of them, run light-8).
    let first_read = list.first_use(LIST_READ);
    if list.first_use(usize::MAX - (6 << 33) - m.copies.len()) {
        m.bring_up(list);
    }
    if first_read {
        list.keep(&m.faults.0);
        m.guide_work(list);
        #[cfg(feature = "diagnostics")]
        m.dump(list, addresses);
    }
    #[cfg(feature = "diagnostics")]
    if use_ == Use::Reads {
        m.dump.walked(addresses);
    }
    let directory = &m.directory.1;
    Some(Ready {
        directory: directory.gpu(directory.span().0),
        // (The shader's places are the same in either half.)
        faults: m.faults.2 + if builds { u64::from(MEMORY_FAULTS) * 4 } else { 0 },
        base,
    })
}

/// `VICTORY_BVH_TRACE=1`: the sizes the builder is asked for (its program of
/// one thread that stores a structure's compacted size) and when title memory
/// has them, and the copies to a place of that size.
#[cfg(feature = "diagnostics")]
mod trace {
    use super::*;

    #[derive(Default)]
    pub(super) struct Trace {
        /// Frame, where the size goes, the structure, what title memory had.
        asked: Vec<(u64, u64, u64, u64)>,
        /// By structure, what its size was when last seen to change.
        sizes: HashMap<u64, (u64, u64)>,
        said: u32,
    }

    fn on() -> bool {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| std::env::var_os("VICTORY_BVH_TRACE").is_some_and(|v| v == "1"))
    }

    fn value(at: u64) -> u64 {
        let mut b = [0u8; 8];
        crate::host::copy_mapped(b.as_mut_ptr(), at as *const u8, 8, false);
        u64::from_le_bytes(b)
    }

    impl Trace {
        fn say(&mut self, text: String) {
            self.said += 1;
            if self.said < 6000 {
                tracing::info!("bvh trace: {text}");
            }
        }

        pub(super) fn look(&mut self, frame: u64) {
            if !on() {
                return;
            }
            let mut gone = Vec::new();
            for i in 0..self.asked.len() {
                let (then, at, structure, was) = self.asked[i];
                let now = value(at);
                if now != was {
                    self.sizes.insert(structure, (now, frame));
                    gone.push(i);
                    self.say(format!("frame {frame}: size of {structure:#x} at {at:#x} asked in {then}: {was:#x} -> {now:#x}"));
                } else if frame > then + 60 {
                    gone.push(i);
                    self.say(format!("frame {frame}: size of {structure:#x} at {at:#x} asked in {then}: still {was:#x}"));
                }
            }
            for i in gone.into_iter().rev() {
                self.asked.swap_remove(i);
            }
        }

        pub(super) fn dispatch(
            &mut self,
            frame: u64,
            list: &HostList,
            addresses: &[u64],
            written: &[u64],
            constants: &[u32],
            threads: Option<[u32; 3]>,
        ) {
            if !on() {
                return;
            }
            let _ = addresses;
            let list = std::ptr::from_ref(list) as usize & 0xFFFF_FFFF;
            if threads == Some([1, 1, 1])
                && let [lo, hi, mode, ..] = *constants
                && (1..=3).contains(&mode)
                && hi < 0x20
                && let Some(&at) = written.first()
                && crate::shadow::in_buffer(at, 1).is_some_and(|b| b.1 <= BACK)
            {
                let structure = u64::from(lo) | u64::from(hi) << 32;
                let was = value(at);
                self.say(format!("frame {frame} list {list:x}: asks mode {mode} of {structure:#x} to {at:#x}, there {was:#x}"));
                if mode == 1 {
                    self.asked.push((frame, at, structure, was));
                }
            } else if threads == Some([32, 1, 1])
                && let [from, to] = *written
                && [from, to].iter().all(|&a| a >= 1 << 32 && crate::shadow::in_buffer(a, 1).is_none())
            {
                let known = self.sizes.get(&from).copied();
                self.say(format!("frame {frame} list {list:x}: copies {from:#x} to {to:#x} constants {:x?}, its size was {known:x?}", &constants[..constants.len().min(4)]));
            }
        }
    }
}

/// `VICTORY_MEMORY_DUMP=<folder>`: when a file `go` appears there, the arenas
/// as the card holds them are copied out and written (`arena-<n>.bin`), with
/// `pages.txt` (title page, arena, offset) and the structures the walking
/// programs were given: to look at the structures offline.
#[cfg(feature = "diagnostics")]
mod dump {
    use super::*;

    #[derive(Default)]
    pub(super) struct Dump {
        walked: std::collections::BTreeSet<u64>,
        /// Views the builder was given to write outside buffers: the first
        /// and the last frame, how often.
        pub(super) built: std::collections::BTreeMap<u64, (u64, u64, u64)>,
        /// The frame it is written at, and the copies.
        due: Option<(u64, Vec<(ID3D12Resource, usize, usize)>)>,
        done: bool,
    }

    impl Dump {
        pub(super) fn walked(&mut self, addresses: &[u64]) {
            if !self.done && self.walked.len() < 64 {
                self.walked.extend(addresses);
            }
        }
    }

    fn folder() -> Option<&'static std::path::PathBuf> {
        static FOLDER: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
        FOLDER.get_or_init(|| std::env::var_os("VICTORY_MEMORY_DUMP").map(Into::into)).as_ref()
    }

    fn turn(buffer: &ID3D12Resource, before: D3D12_RESOURCE_STATES, after: D3D12_RESOURCE_STATES) -> D3D12_RESOURCE_BARRIER {
        D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                    // SAFETY: the same pointer, not counted; the barrier is
                    // used while the buffer lives.
                    pResource: unsafe { std::mem::transmute_copy(buffer) },
                    Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                    StateBefore: before,
                    StateAfter: after,
                }),
            },
        }
    }

    impl Memory {
        /// At a list's first use: the copies are recorded into it.
        pub(super) fn dump(&mut self, list: &HostList, _: &[u64]) {
            let Some(folder) = folder() else { return };
            if let Some((due, _)) = &self.dump.due {
                if self.frame < *due {
                    return;
                }
                let copies = self.dump.due.take().map(|d| d.1).unwrap_or_default();
                let mut text = String::new();
                for a in &self.dump.walked {
                    text += &format!("walked {a:#x}\n");
                }
                for (a, (first, last, n)) in &self.dump.built {
                    text += &format!("built {a:#x} {first} {last} {n}\n");
                }
                for (a, p) in &self.packed {
                    text += &format!("packed {a:#x} {} {}\n", p.len, p.frame);
                }
                text += &format!("frame {}\n", self.frame);
                for (page, held) in &self.pages {
                    let arena = self.arenas.iter().position(|&n| n == held.slot.copy).expect("known arena");
                    let at = held.slot.offset;
                    text += &format!("{:#x} {arena} {at:#x}\n", page * PAGE);
                }
                let _ = std::fs::write(folder.join("pages.txt"), text);
                for (n, (_, data, len)) in copies.iter().enumerate() {
                    // SAFETY: a mapping of an arena's bytes; the copies ran
                    // frames ago.
                    let bytes = unsafe { std::slice::from_raw_parts(*data as *const u8, *len) };
                    let _ = std::fs::write(folder.join(format!("arena-{n}.bin")), bytes);
                }
                tracing::info!(arenas = copies.len(), "title memory by address: the arenas are written out");
                return;
            }
            if self.dump.done || !folder.join("go").exists() {
                return;
            }
            self.dump.done = true;
            let Some(host) = host() else { return };
            let mut copies = Vec::new();
            for &n in &self.arenas {
                let buffer = &self.copies[n].buffer;
                let (_, len) = self.copies[n].span();
                let Some((to, data)) = host.shared_buffer(len) else { break };
                // SAFETY: an open list; live buffers of those sizes. The list
                // has not used the arena yet.
                unsafe {
                    list.list.ResourceBarrier(&[turn(buffer, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
                    list.list.CopyBufferRegion(&to, 0, buffer, 0, len);
                    list.list.ResourceBarrier(&[turn(buffer, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON)]);
                }
                list.keep(&to);
                copies.push((to, data as usize, len as usize));
            }
            self.dump.due = Some((self.frame + 12, copies));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arena_storage_failure_can_retry_a_smaller_extent_without_exceeding_remaining_pages() {
        let mut attempts = Vec::new();
        assert_eq!(grow_arena(1024, true, |len| {
            attempts.push(len);
            if len > 4 << 20 { Err(ArenaAddError::Buffer) } else { Ok(()) }
        }), Some(4 << 20));
        assert_eq!(attempts, [64 << 20, 16 << 20, 4 << 20]);
        assert_eq!(grow_arena(17, true, |len| {
            assert_eq!(len, 17 * PAGE);
            Ok(())
        }), Some(17 * PAGE));
        assert_eq!(grow_arena(0, true, |_| panic!("no capacity")), None);
    }

    #[test]
    fn arena_descriptor_failure_and_disabled_fallback_do_not_retry() {
        for (fallback, error) in [(true, ArenaAddError::Descriptor), (false, ArenaAddError::Source)] {
            let mut count = 0;
            assert_eq!(grow_arena(1024, fallback, |len| {
                assert_eq!(len, ARENA);
                count += 1;
                Err(error)
            }), None);
            assert_eq!(count, 1);
        }
    }

    #[test]
    fn native_arena_fallback_publishes_only_the_pages_it_backed() {
        let Some(mut memory) = Memory::new_backing(false) else {
            eprintln!("no D3D12 by-address host; skipping native arena fallback");
            return;
        };
        let mut primary_failed = false;
        let added = grow_arena(1024, true, |len| {
            if len > 4 << 20 {
                primary_failed = true;
                return Err(ArenaAddError::Buffer);
            }
            memory.add_arena(len)
        });
        assert!(primary_failed);
        assert_eq!(added, Some(4 << 20));
        assert_eq!(memory.arenas.len(), 1);
        let copy = memory.arenas[0];
        let (base, len) = memory.copies[copy].span();
        assert_eq!(len, 4 << 20);
        assert!(memory.copies[copy].width() >= 4 << 20);
        assert_eq!(memory.free.len(), 64);
        for i in 0..64 {
            let title_page = 0x1_0000 + i;
            let slot = memory.free.pop().unwrap();
            assert_eq!(slot, ArenaSlot { copy, offset: (i * PAGE) as usize });
            assert_eq!(slot.cpu_address(&memory.copies[copy]), (base + i * PAGE) as usize);
            memory.hold(title_page, slot);
            assert_eq!(memory.copy_of(title_page), Some(copy));
            assert_eq!(memory.card_page(title_page).unwrap().1, i * PAGE);
        }
        assert!(memory.free.is_empty());

        let first_page = 0x1_0000;
        let old = memory.pages[&first_page].serial;
        memory.let_go(first_page);
        assert_eq!(memory.copy_of(first_page), None);
        let reused = memory.free.pop().unwrap();
        assert_eq!(reused, ArenaSlot { copy, offset: 0 });
        memory.hold(first_page + 64, reused);
        assert!(memory.pages[&(first_page + 64)].serial > old);
        assert_eq!(memory.card_page(first_page + 64).unwrap().1, 0);

        memory.add_arena(16 * PAGE).unwrap();
        let other = memory.free.pop().unwrap();
        assert_ne!(other.copy, reused.copy);
        assert_eq!(other.offset, reused.offset);
        memory.hold(first_page, other);
        assert_eq!(memory.copy_of(first_page), Some(other.copy));
        assert_eq!(memory.copy_of(first_page + 64), Some(reused.copy));
        assert_eq!(memory.card_page(first_page + 63).unwrap().1, 63 * PAGE);
        eprintln!("native arena fallback: two extents, exact slot bounds and slot reuse");
    }

    #[test]
    fn unpublished_reservation_releases_pages_on_arena_number_refusal() {
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_FREE, MEM_RELEASE, MEMORY_BASIC_INFORMATION, VirtualFree, VirtualQuery,
        };

        fn query(at: usize) -> MEMORY_BASIC_INFORMATION {
            let mut info = MEMORY_BASIC_INFORMATION::default();
            // SAFETY: VirtualQuery writes `info` without dereferencing `at`.
            assert_ne!(unsafe { VirtualQuery(at as *const _, &mut info, size_of_val(&info)) }, 0);
            info
        }

        let len = 2 * PAGE as usize;
        let unpublished = Reservation::new(len).unwrap();
        let kept = Reservation::new(len).unwrap();
        let at = unpublished.address();
        let before = query(at);
        assert_eq!(before.AllocationBase as usize, at);
        assert_eq!(before.State, MEM_COMMIT);
        assert!(before.RegionSize >= len);

        // Inject refusal at numbering, after both sides exist, without a GPU or title data.
        let _lock = crate::upload::RESERVATION_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let backing = Arc::new(());
        let pending = Arc::downgrade(&backing);
        let arena = numbered_arena(Some(unpublished), backing, |_| None, |_| panic!("published without a number"));
        assert_eq!(arena, None);
        assert!(pending.upgrade().is_none());
        let after = query(at);
        assert_eq!(after.State, MEM_FREE);
        assert!(after.RegionSize >= len);

        let at = kept.address();
        let mut published = false;
        assert_eq!(numbered_arena(Some(kept), (), |_| Some(7), |()| published = true), Some(7));
        assert!(published);
        let after = query(at);
        assert_eq!(after.AllocationBase as usize, at);
        assert_eq!(after.State, MEM_COMMIT);
        assert!(after.RegionSize >= len);
        // SAFETY: this kept allocation was never shared outside the test.
        assert_ne!(unsafe { VirtualFree(at as *mut _, 0, MEM_RELEASE) }, 0);
    }

    #[test]
    fn a_piece_takes_what_changed() {
        let mut title = [7u8; PIECE];
        let mut ours = vec![0u8; PIECE];
        assert_eq!(merge(&title, &mut ours, true), PIECE / 4);
        assert_eq!(ours, title);
        assert_eq!(merge(&title, &mut ours, false), 0);
        // A dword of it.
        title[41] = 8;
        assert_eq!(merge(&title, &mut ours, false), 1);
        assert_eq!(ours, title);
    }

    #[test]
    fn a_frames_notes_come_once_a_page_and_the_builders_stay_the_builders() {
        let notes = noted(vec![(0x2_0000, false), (0x10, true), (0x1_0005, true), (0x1_0005, false), (0x1_0004, false)]);
        assert_eq!(notes, [(0x10, true), (0x1_0004, false), (0x1_0005, true), (0x2_0000, false)]);
        // Those below 4 GiB are the first of them.
        assert_eq!(notes.partition_point(|p| p.0 < 0x1_0000), 1);
    }

    #[test]
    fn the_walking_programs_pages_from_faults_go_first() {
        assert_eq!(FAULT_PAGES, 8192);
        assert_eq!(goes_first([100, 100]), 0);
        assert_eq!(goes_first([1, FAULT_PAGES / 2]), 0);
        // The builder's once they are more than half, or all there are.
        assert_eq!(goes_first([100, FAULT_PAGES / 2 + 1]), 1);
        assert_eq!(goes_first([0, 3]), 1);
    }

    #[test]
    fn a_page_wanted_is_counted_once() {
        let mut bits = vec![0u64; 4];
        assert!(mark(&mut bits, 65));
        assert!(!mark(&mut bits, 65));
        assert!(mark(&mut bits, 64));
        assert_eq!(bits, [0, 3, 0, 0]);
        // Past the directory: not counted.
        assert!(!mark(&mut bits, 4 * 64));
    }

    #[test]
    fn packed_pages_account_for_the_offset_and_exclude_a_boundary_end() {
        let address = 3 * PAGE - 0x100;
        assert_eq!(packed_pages(address, 0x100), 2..3);
        assert_eq!(packed_pages(address, PAGE + 0x100), 2..4);
        assert_eq!(packed_pages(address, PAGE + 0x140), 2..5);
    }

    #[test]
    fn packed_replacement_keeps_slots_and_sweeps_old_only_claims() {
        let _turn = crate::indirect::tests::warp_turn();
        let Some(mut m) = Memory::new() else {
            assert!(std::env::var_os("VICTORY_REQUIRE_NATIVE_BVH_FIXTURE").is_none(), "no by-address D3D12 backing");
            eprintln!("no by-address D3D12 backing; cannot exercise packed landing");
            return;
        };
        assert!(m.another());
        let title = Reservation::new(4 * PAGE as usize).unwrap();
        let first = title.address() as u64 / PAGE;
        let address = (first + 1) * PAGE - 0x100;
        let shared = (first + 2) * PAGE;
        let set_header = |at: u64, len: u64| {
            let header = 0x8102_0006 | ((len / 64 - 1) << 32);
            // SAFETY: these aligned headers are inside the fixture's reservation.
            unsafe { (at as *mut u64).write(header.to_le()) };
        };
        let slot = |m: &Memory, page| {
            let entry = m.entry(page);
            // SAFETY: a live directory entry owned by this test's Memory.
            unsafe { (entry.read(), entry.add(1).read()) }
        };

        // A nonmonotonic slot order: returning all four to the LIFO free
        // list and placing the new range would name different offsets.
        let last = m.free.len() - 1;
        m.free.swap(last, last - 2);
        m.frame = 1;
        set_header(address, 3 * PAGE);
        m.land(address, 1);
        let slots: Vec<_> = (first..first + 4).map(|p| slot(&m, p)).collect();
        assert!(slots[0].1 > slots[1].1);
        let old_only = &m.pages[&(first + 3)];
        let released = old_only.slot;
        let free = m.free.len();
        set_header(shared, 0x100);
        m.land(shared, 2);
        assert_eq!(m.pages[&(first + 2)].owners, 2);

        set_header(address, PAGE);
        // SAFETY: the sentinels are inside the fixture's reservation. Two
        // fall just outside the new packed range and must not be sent by land.
        unsafe {
            ((address - 1) as *mut u8).write(0x11);
            ((address + 8) as *mut u8).write(0x22);
            ((address + PAGE - 1) as *mut u8).write(0x33);
            ((address + PAGE) as *mut u8).write(0x44);
        }
        m.land(address, 3);
        assert_eq!(m.packed[&address].owned, [first, first + 1]);
        assert_eq!(m.packed_order, [address, shared]);
        assert_eq!(m.pages[&first].owners, 1);
        assert_eq!(m.pages[&(first + 1)].owners, 1);
        assert_eq!(m.free.len(), free);
        assert_eq!((first..first + 4).map(|p| slot(&m, p)).collect::<Vec<_>>(), slots);
        let arena_byte = |m: &Memory, at: u64| {
            let held = &m.pages[&(at / PAGE)];
            // SAFETY: a byte inside the arena page held for this title address.
            unsafe { ((held.slot.cpu_address(&m.copies[held.slot.copy]) + (at % PAGE) as usize) as *const u8).read() }
        };
        assert_eq!(arena_byte(&m, address - 1), 0);
        assert_eq!(arena_byte(&m, address + 8), 0x22);
        assert_eq!(arena_byte(&m, address + PAGE - 1), 0x33);
        assert_eq!(arena_byte(&m, address + PAGE), 0);

        m.sweep_packed(2);
        assert_eq!(m.free.len(), free);
        assert_eq!(slot(&m, first + 3), slots[3]);
        m.sweep_packed(3);
        assert_eq!(m.free.len(), free + 1);
        assert_eq!(m.free.last().copied(), Some(released));
        assert!(!m.pages.contains_key(&(first + 3)));
        assert_eq!(m.copy_of(first + 3), None);
        assert_eq!(slot(&m, first + 2), slots[2]);
        assert_eq!(m.pages[&(first + 2)].owners, 1);

        // The ordinary gone sweep removes its order entry immediately, so
        // landing it again cannot revive a stale duplicate.
        // SAFETY: the header lies in the fixture's reservation.
        unsafe { (shared as *mut u64).write(0) };
        m.sweep_packed(3);
        m.sweep_packed(3);
        assert_eq!(m.copy_of(first + 2), None);
        assert_eq!(m.packed_order, [address]);
        set_header(shared, 0x100);
        m.land(shared, 4);
        assert_eq!(m.packed_order, [address, shared]);
    }

    #[test]
    fn a_packed_structure_is_known_by_its_header() {
        let header = |version: u32, nodes: u32| u64::from(version) | u64::from(nodes) << 32;
        assert_eq!(packed_len(header(0x8102_0006, 0x9a1a)), Some(0x9a1b * 64));
        // Unpacked, a top level, another version, no size, too big.
        assert_eq!(packed_len(header(0x8002_0006, 0x9a1a)), None);
        assert_eq!(packed_len(header(0x0000_0006, 5)), None);
        assert_eq!(packed_len(header(0x8102_0007, 5)), None);
        assert_eq!(packed_len(header(0x8102_0006, 0)), None);
        assert_eq!(packed_len(header(0x8102_0006, 1 << 21)), None);
    }
}
