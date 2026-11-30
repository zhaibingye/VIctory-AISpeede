//! What goes up to copies in the card's memory goes up as it was when its
//! submission was prepared (`VICTORY_SEND_OWN`, on by default; `0`: as
//! before).
//!
//! The sends were copies out of the copies' CPU sides, which the card makes
//! when it comes to the submission. By then later submissions are prepared
//! (two frames of them with `VICTORY_RELAY`), and their refreshes have
//! written the same CPU sides: the earlier submission's shaders then read a
//! later one's bytes. For what the title's CPU writes that is as on the
//! console (it does not write what the card still reads). But the title's
//! own buffer copies are commands in its lists, and those are done by us
//! when a submission is prepared: "a value to a buffer, a draw that reads
//! it" in one submission and the same with another value in the next is
//! ordinary, and both draws read the second value.
//!
//! So each submission's bytes are taken out of the CPU sides into memory of
//! the submission's own when they are taken from the dirty lists, and the
//! card copies them from there. Runs of a few words, which a refresh that
//! sends only what changed makes many of, go as pairs of offset and value,
//! normally stored by one dispatch per copy. Large relay packets can own
//! fixed-size blocks until their flight fence. Split by default only when
//! that reduces padding; a run or scatter crossing a block boundary is
//! issued in physical pieces. `VICTORY_STREAM_SEND=0` keeps contiguous
//! packets. BVH and explicit BAR upload keep their old default; `=1` forces
//! the experimental all-large-packets policy.

mod stream;
#[cfg(test)]
mod stream_native;

use super::*;
use crate::shadow::Shadow;
use stream::{BLOCK, Blocks};

pub(super) fn own() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SEND_OWN").is_none_or(|v| v != "0"))
}

/// Runs up to this many bytes go as pairs.
const SHORT: usize = 256;

/// Whether a run of `len` bytes at offset `at` of a copy goes as pairs.
fn short(at: usize, len: usize) -> bool {
    // The pair's destination is a shader uint. A run above 4 GiB can
    // still go up as a copy, but never by narrowing its guest offset.
    len <= SHORT
        && at % 4 == 0
        && len % 4 == 0
        && at
            .checked_add(len.saturating_sub(4))
            .is_some_and(|last| u32::try_from(last).is_ok())
}

/// Whether a run of `len` bytes at offset `at` of a copy in the card's memory
/// is no copy command of its own, but pairs of one dispatch.
pub(crate) fn goes_as_words(at: usize, len: usize) -> bool {
    own() && short(at, len)
}

/// Whether the title's bytes that go in under flights' writes
/// (`Shadow::merge_under_writes`) go in by whole words
/// (`VICTORY_UNDER_WORDS=0`: by the bytes that changed, as before).
///
/// By bytes nearly every run (a float's three low bytes) was a copy command
/// of its own, and a submission with more than 4,096 of them stood until the
/// flights had landed: 4 to 14 ms of a steady frame (session play-1125-0203:
/// "more changed runs than a submission sends up"), for some 20 KB. Whole
/// words are pairs of one dispatch, and are not counted.
///
/// A word is taken to be the title's or the shaders', not shared: where the
/// title changed a byte of a word of which a flight's shader writes another
/// byte, that byte is as it was before the flight. The landing rests on the
/// same ([`crate::shadow::exact_back`]).
pub(crate) fn words_under() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| own() && std::env::var_os("VICTORY_UNDER_WORDS").is_none_or(|v| v != "0"))
}

const SCATTER: &str = r#"
#define RS "RootConstants(num32BitConstants=2, b0), SRV(t0), UAV(u0)"
cbuffer Part : register(b0) { uint at; uint count; };
ByteAddressBuffer pairs : register(t0);
RWByteAddressBuffer card : register(u0);
[RootSignature(RS)]
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    if (id.x >= count) return;
    uint2 p = pairs.Load2(at + id.x * 8u);
    card.Store(p.x, p.y);
}
"#;

struct Pass {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
}

fn pass(host: &Host) -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| {
        let code = compile(
            SCATTER,
            windows::core::s!("main"),
            windows::core::s!("cs_5_1"),
        )
        .ok()?;
        // SAFETY: the code lives through the calls; the root signature is
        // inside it.
        unsafe {
            let root: ID3D12RootSignature = host.device.CreateRootSignature(0, &code).ok()?;
            let pso: ID3D12PipelineState = host
                .device
                .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE {
                        pShaderBytecode: code.as_ptr().cast(),
                        BytecodeLength: code.len(),
                    },
                    ..Default::default()
                })
                .ok()?;
            name(&pso, || "victory: changed words sent to the card".into());
            Some(Pass { root, pso })
        }
    })
    .as_ref()
}

/// One mapped D3D allocation. It is either idle or exclusively owned by
/// one packet (including while acquiring that packet's complete backing).
struct Slab {
    buffer: ID3D12Resource,
    gpu: u64,
    data: usize,
    size: u64,
    /// Once used by a stream, even after lending it to a small packet.
    stream_block: bool,
}

enum Backing {
    Single(Slab),
    Blocks(Blocks<Slab>),
}

pub(super) struct Memory {
    // Drop the busy charge before its mapped capacity, even if not pooled.
    busy: Busy,
    backing: Backing,
}

impl Memory {
    pub(super) fn segmented(&self) -> bool {
        matches!(self.backing, Backing::Blocks(_))
    }

    /// Physical spans of a logical byte range. Packing and recording walk
    /// the same spans; neither assumes consecutive blocks are adjacent.
    fn parts(&self, mut at: u64, len: u64) -> impl Iterator<Item = (&Slab, u64, u64)> {
        let end = at.checked_add(len).expect("send range overflow");
        assert!(end <= self.busy.requested, "range outside send packet");
        std::iter::from_fn(move || {
            if at == end {
                return None;
            }
            let (slab, within, available) = match &self.backing {
                Backing::Single(slab) => (slab, at, end - at),
                Backing::Blocks(blocks) => blocks.at(at).expect("missing send block"),
            };
            let n = available.min(end - at);
            at += n;
            Some((slab, within, n))
        })
    }

    /// Both the CPU read and the GPU write use the same guest coordinates.
    fn run(
        &self,
        (mut guest, at, bytes): (usize, u64, usize),
    ) -> impl Iterator<Item = (usize, &Slab, u64, usize)> {
        self.parts(at, bytes as u64).map(move |(slab, within, n)| {
            let n = usize::try_from(n).expect("send span exceeds run");
            let start = guest;
            guest = guest.checked_add(n).expect("send guest range overflow");
            (start, slab, within, n)
        })
    }
}

impl Slab {
    fn address(&self, within: u64) -> usize {
        self.data
            .checked_add(usize::try_from(within).expect("send span exceeds address space"))
            .expect("send address overflow")
    }
}

/// What submissions that have run gave back. Legacy allocations and blocks
/// share the same idle budget, but idle stream blocks are also reclaimable
/// by the normal system-RAM sweep.
static SPARE: Mutex<Vec<Idle<Slab>>> = Mutex::new(Vec::new());

struct Idle<T> {
    value: T,
    /// Milliseconds on the host clock; None keeps the legacy policy.
    returned: Option<u64>,
}

impl<T> Idle<T> {
    fn expired(&self, now: u64, max_idle: u64) -> bool {
        self.returned.is_some_and(|at| now.saturating_sub(at) >= max_idle)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StreamPolicy {
    Off,
    SaveCapacity,
    All,
}

impl StreamPolicy {
    fn uses_blocks(self, bytes: u64) -> bool {
        if bytes <= BLOCK {
            return false;
        }
        match self {
            Self::Off => false,
            Self::SaveCapacity => bytes
                .checked_next_multiple_of(BLOCK)
                .is_some_and(|rounded| bytes.checked_next_power_of_two().is_none_or(|whole| rounded < whole)),
            Self::All => true,
        }
    }
}

fn stream_policy(request: Option<&std::ffi::OsStr>, bvh: bool, bar: bool) -> StreamPolicy {
    match request {
        Some(v) if v == "1" => StreamPolicy::All,
        Some(_) => StreamPolicy::Off,
        None if bvh || bar => StreamPolicy::Off,
        None => StreamPolicy::SaveCapacity,
    }
}

fn streaming() -> StreamPolicy {
    static POLICY: OnceLock<StreamPolicy> = OnceLock::new();
    *POLICY.get_or_init(|| {
        let request = std::env::var_os("VICTORY_STREAM_SEND");
        let bvh = std::env::var_os("VICTORY_BVH_BUILDER").is_some_and(|v| v == "1");
        stream_policy(request.as_deref(), bvh, on_card())
    })
}

#[derive(Default)]
struct StoreMeter {
    mapped: u64,
    peak: u64,
    requested: u64,
    held: u64,
    packets: u64,
    segmented: u64,
    reclaimed: u64,
}

fn meter() -> Option<&'static Mutex<StoreMeter>> {
    static METER: OnceLock<Option<Mutex<StoreMeter>>> = OnceLock::new();
    METER
        .get_or_init(|| {
            std::env::var_os("VICTORY_SEND_STORE_METER")
                .is_some_and(|v| v == "1")
                .then(Mutex::default)
        })
        .as_ref()
}

/// The periodic meter. Mapped and its process high-water mark count real
/// mapping capacities, including idle resources and incomplete acquisitions.
/// Busy counts complete packets; packet counts are cumulative.
pub(super) fn report() {
    if let Some(meter) = meter() {
        let m = meter.lock().unwrap_or_else(|e| e.into_inner());
        tracing::info!(
            "send store (VICTORY_SEND_STORE_METER): mapped_live_bytes={} peak_mapped_bytes={} busy_requested_bytes={} busy_held_bytes={} packets={} segmented_packets={} reclaimed_idle_bytes={}",
            m.mapped,
            m.peak,
            m.requested,
            m.held,
            m.packets,
            m.segmented,
            m.reclaimed,
        );
    }
}

impl Drop for Slab {
    fn drop(&mut self) {
        if let Some(meter) = meter() {
            meter.lock().unwrap_or_else(|e| e.into_inner()).mapped -= self.size;
        }
    }
}

/// Separate guard so dropping an unpublished packet is also accounted for.
struct Busy {
    requested: u64,
    held: u64,
}

impl Busy {
    fn new(requested: u64, backing: &Backing) -> Self {
        let mut held = 0;
        if let Some(meter) = meter() {
            held = match backing {
                Backing::Single(slab) => slab.size,
                Backing::Blocks(blocks) => blocks
                    .bytes()
                    .checked_next_multiple_of(BLOCK)
                    .expect("send capacity overflow"),
            };
            let mut m = meter.lock().unwrap_or_else(|e| e.into_inner());
            m.requested += requested;
            m.held += held;
            m.packets += 1;
            m.segmented += u64::from(matches!(backing, Backing::Blocks(_)));
        }
        Self { requested, held }
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        if self.held != 0 {
            let mut m = meter().unwrap().lock().unwrap_or_else(|e| e.into_inner());
            m.requested -= self.requested;
            m.held -= self.held;
        }
    }
}

/// At most this much is kept (of the card's memory, with [`on_card`]).
fn kept() -> u64 {
    if on_card() { 256 << 20 } else { 768 << 20 }
}

/// Whether the memory lies in the card's memory, written by the CPU through
/// the bus (`VICTORY_SEND_BAR=1`): the copies on the card's drawing queue, which
/// nothing overlaps, then cross no bus. In a captured frame they took 5.4 ms of
/// the card's 30 (342 copies), and take 0.4 this way; but filling it takes the
/// submitting thread 8-9 ms a frame instead of 3 (73-93 MB, run card-3 against
/// card-1), so it is a loss while the card waits for that thread: off by
/// default.
fn on_card() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SEND_BAR").is_some_and(|v| v == "1"))
}

fn slab(host: &Host, size: u64, exact: bool) -> Option<Slab> {
    {
        let mut spare = SPARE.lock().unwrap_or_else(|e| e.into_inner());
        let fit = if exact {
            // Reuse a recently retired block first. Otherwise chewing through
            // the entire startup burst would keep every block warm forever.
            spare.iter().rposition(|m| m.value.size == size)
        } else {
            let mut entries = spare.iter().enumerate();
            if streaming() != StreamPolicy::Off {
                entries.rev().filter(|(_, m)| m.value.size >= size)
                    .min_by_key(|(_, m)| m.value.size).map(|(i, _)| i)
            } else {
                entries.find(|(_, m)| m.value.size >= size).map(|(i, _)| i)
            }
        };
        if let Some(i) = fit {
            let mut slab = spare.remove(i).value;
            slab.stream_block |= exact;
            return Some(slab);
        }
    }
    // A dedicated allocation retains its old minimum and size classes;
    // a stream allocation is always one block, even for the packet's tail.
    let size = if exact {
        size
    } else {
        size.max(BLOCK).checked_next_power_of_two()?
    };
    let mapped = if on_card() {
        host.mapped_card_buffer(size, false)
    } else {
        None
    };
    let (buffer, data) = match mapped {
        Some(made) => made,
        None => host.upload_buffer(size)?,
    };
    name(&buffer, || "bytes a submission sends up".into());
    // SAFETY: this committed buffer's GPU address is stable for its lifetime.
    let gpu = unsafe { buffer.GetGPUVirtualAddress() };
    if let Some(meter) = meter() {
        let mut m = meter.lock().unwrap_or_else(|e| e.into_inner());
        m.mapped += size;
        m.peak = m.peak.max(m.mapped);
    }
    Some(Slab {
        buffer,
        gpu,
        data: data as usize,
        size,
        stream_block: exact,
    })
}

fn recycle(slabs: impl IntoIterator<Item = Slab>) {
    let now = now_ms();
    let dropped = {
        let mut spare = SPARE.lock().unwrap_or_else(|e| e.into_inner());
        spare.extend(slabs.into_iter().map(|value| Idle {
            returned: (value.stream_block && !on_card()).then_some(now),
            value,
        }));
        spare.sort_by_key(|m| m.value.size);
        let mut total: u64 = spare.iter().map(|m| m.value.size).sum();
        let mut keep = spare.len();
        while total > kept() {
            keep -= 1;
            total -= spare[keep].value.size;
        }
        spare.split_off(keep)
    };
    drop(dropped);
}

/// Reclaim only idle non-local blocks, using the existing host-RAM policy.
/// Acquiring and unlinking share a lock; the driver release is outside it.
pub(super) fn let_go_idle() {
    if streaming() == StreamPolicy::Off || on_card() {
        return;
    }
    let now = now_ms();
    let max_idle = ram_idle_ms(available_physical_ram());
    let expired = {
        let mut spare = SPARE.lock().unwrap_or_else(|e| e.into_inner());
        spare.extract_if(.., |entry| entry.expired(now, max_idle)).collect::<Vec<_>>()
    };
    let bytes: u64 = expired.iter().map(|entry| entry.value.size).sum();
    drop(expired);
    if bytes != 0 && let Some(meter) = meter() {
        meter.lock().unwrap_or_else(|e| e.into_inner()).reclaimed += bytes;
    }
}

/// The submission has run. Only this path donates published blocks to the
/// idle pool; allocation rollback destroys unpublished claims directly.
pub(super) fn give_back(memory: Memory) {
    drop(memory.busy);
    match memory.backing {
        Backing::Single(slab) => recycle([slab]),
        Backing::Blocks(blocks) => recycle(blocks.into_blocks()),
    }
}

/// Since the last frame-rate line: bytes copied, runs copied, words stored,
/// microseconds of taking them out of the CPU sides.
pub(super) static STATS: [std::sync::atomic::AtomicU64; 4] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// One copy's sends: ranges copied (offset in the copy, in the memory,
/// bytes), and its pairs (where in the memory, how many).
struct Copy {
    runs: Vec<(usize, u64, usize)>,
    pairs: (u64, u64),
}

/// Where a submission's bytes are taken to.
pub(super) struct Own {
    memory: Memory,
    copies: Vec<Copy>,
}

/// Runs whose pairs are one piece of work.
const RUNS_AT_A_TIME: usize = 4096;

fn pair_bytes(words: u64) -> u64 {
    words.checked_mul(8).expect("send pair byte count overflow")
}

/// Place a copy's long runs first, then all its pairs. Only whole, guest-
/// addressable words are pairs (the card may own other bytes in a word).
fn layout(at: &mut u64, ranges: &[(usize, usize)]) -> Copy {
    let mut reserve = |n: u64| {
        let start = *at;
        *at = start
            .checked_add(n)
            .and_then(|end| end.checked_next_multiple_of(16))
            .expect("send packet size overflow");
        start
    };
    let mut runs = Vec::new();
    let mut words = 0u64;
    for &(a, b) in ranges {
        let len = b.checked_sub(a).expect("reversed send range");
        if short(a, len) {
            words = words
                .checked_add((len / 4) as u64)
                .expect("send pair count overflow");
        } else if len != 0 {
            runs.push((a, reserve(len as u64), len));
        }
    }
    Copy {
        runs,
        pairs: (reserve(pair_bytes(words)), words),
    }
}

/// Intersect short guest runs with physical output spans. The callback sees
/// (span, pair index in span, guest byte offset, word count); never a lookup
/// per dword. A worker's spans can start or end in the middle of a block.
fn pair_runs<T>(
    ranges: &[(usize, usize)],
    mut spans: impl Iterator<Item = (T, usize)>,
    mut emit: impl FnMut(&T, usize, u32, u32),
) {
    let mut current = None;
    let mut used = 0;
    for &(mut a, b) in ranges.iter().filter(|&&(a, b)| short(a, b - a)) {
        while a < b {
            let (part, capacity) =
                current.get_or_insert_with(|| spans.next().expect("short send output"));
            let n = (*capacity - used).min((b - a) / 4);
            assert!(n > 0);
            emit(
                part,
                used,
                u32::try_from(a).expect("unaddressable send word"),
                u32::try_from(n).expect("oversized short run"),
            );
            a += n * 4; // bounded by b
            used += n;
            if used == *capacity {
                current = None;
                used = 0;
            }
        }
    }
    debug_assert!(current.is_none() && spans.next().is_none());
}

/// Takes what `dirty` sends up out of the CPU sides. Only a caller that
/// will retire on a real relay flight fence may set `eligible`.
pub(super) fn take(
    host: &Host,
    dirty: &[(std::sync::Arc<Shadow>, Vec<(usize, usize)>)],
    eligible: bool,
) -> Option<Own> {
    let began = std::time::Instant::now();
    let mut at = 0;
    let copies: Vec<_> = dirty
        .iter()
        .map(|(_, ranges)| layout(&mut at, ranges))
        .collect();
    if at == 0 {
        return None;
    }
    let segmented = eligible && streaming().uses_blocks(at);
    if pass(host).is_none() {
        if segmented {
            fail(format_args!(
                "no scatter pass for immutable block-backed send packet"
            ));
        }
        return None;
    }
    let backing = if segmented {
        // Acquire every block before reading or publishing anything. If the
        // pool cannot make the whole packet, retry with an equally immutable
        // contiguous packet; None would make the caller read mutable staging.
        stream::with_contiguous_fallback(
            at,
            || slab(host, BLOCK, true),
            || {
                static WARNED: std::sync::Once = std::sync::Once::new();
                WARNED.call_once(|| tracing::warn!(bytes = at, "segmented relay send switches to a contiguous immutable packet"));
                slab(host, at, false)
            },
            Backing::Blocks,
            Backing::Single,
        )
        .unwrap_or_else(|| {
            fail(format_args!(
                "no complete immutable backing for {at}-byte relay send packet"
            ))
        })
    } else {
        Backing::Single(slab(host, at, false)?)
    };
    let memory = Memory {
        busy: Busy::new(at, &backing),
        backing,
    };
    let mut moves: Vec<(usize, usize, usize)> = Vec::new();
    let mut work = Vec::new();
    for ((shadow, ranges), copy) in dirty.iter().zip(&copies) {
        let from = shadow.card_data() as usize;
        for &run in &copy.runs {
            moves.extend(memory.run(run).map(|(guest, slab, within, n)| {
                (
                    from.checked_add(guest).expect("send source overflow"),
                    slab.address(within),
                    n,
                )
            }));
        }
        // (80,000 runs of some words a frame: in pieces of work.) Each
        // job owns a disjoint logical range, even if it crosses a block.
        let mut to = copy.pairs.0;
        for ranges in ranges.chunks(RUNS_AT_A_TIME) {
            let words: usize = ranges
                .iter()
                .filter(|&&(a, b)| short(a, b - a))
                .map(|r| (r.1 - r.0) / 4)
                .sum();
            if words != 0 {
                let bytes = pair_bytes(words as u64);
                work.push((from, ranges, to, bytes));
                to = to.checked_add(bytes).expect("send worker range overflow");
            }
        }
    }
    let one = |i: usize| {
        let (from, ranges, at, bytes) = work[i];
        let spans = memory.parts(at, bytes).map(|(slab, within, n)| {
            (
                slab.address(within),
                usize::try_from(n / 8).expect("send worker span too large"),
            )
        });
        pair_runs(ranges, spans, |&dest, index, guest, words| {
            // SAFETY: the submitting thread holds staging unchanged until
            // the workers join. Each output span lies in a mapped block
            // owned by this packet; no two jobs write the same pair.
            unsafe {
                let src = (from as *const u8).add(guest as usize).cast::<u32>();
                let dst = (dest as *mut [u32; 2]).add(index);
                for i in 0..words {
                    // short() checked that the final guest offset fits.
                    dst.add(i as usize)
                        .write([guest + i * 4, src.add(i as usize).read_unaligned()]);
                }
            }
        });
    };
    crate::land::each_under(work.len(), &one);
    STATS[0].fetch_add(moves.iter().map(|m| m.2 as u64).sum(), Ordering::Relaxed);
    STATS[1].fetch_add(moves.len() as u64, Ordering::Relaxed);
    STATS[2].fetch_add(copies.iter().map(|c| c.pairs.1).sum(), Ordering::Relaxed);
    crate::shadow::copy_all(moves);
    STATS[3].fetch_add(began.elapsed().as_micros() as u64, Ordering::Relaxed);
    Some(Own { memory, copies })
}

/// Split a *physical* pair span at both Dispatch's group limit and the
/// shader's uint addressing window. Only large dedicated resources can
/// need a window other than zero; a block's offsets are always local.
fn dispatches(mut within: u64, bytes: u64) -> impl Iterator<Item = (u64, u32, u32)> {
    const WINDOW: u64 = 1 << 32;
    const MOST: u64 = 64 * D3D12_CS_DISPATCH_MAX_THREAD_GROUPS_PER_DIMENSION as u64;
    assert!(within % 8 == 0 && bytes % 8 == 0);
    let end = within.checked_add(bytes).expect("scatter range overflow");
    std::iter::from_fn(move || {
        if within == end {
            return None;
        }
        let offset = within % WINDOW;
        let base = within - offset;
        let n = ((end - within).min(WINDOW - offset) / 8).min(MOST);
        within += n * 8;
        Some((
            base,
            u32::try_from(offset).unwrap(),
            u32::try_from(n).unwrap(),
        ))
    })
}

impl Own {
    /// Records the sends into `list`; the copies that `looked` says are in
    /// `COPY_DEST`, the others in the common state. Those with a "before" are
    /// left readable by compute shaders.
    ///
    /// # Safety
    /// An open list of ours, whose compute state is set anew behind this.
    pub(super) unsafe fn record(
        &self,
        host: &Host,
        list: &ID3D12GraphicsCommandList,
        dirty: &[(std::sync::Arc<Shadow>, Vec<(usize, usize)>)],
        looked: impl Fn(&Shadow) -> bool,
    ) {
        let read = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
        let write = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
        let dest = D3D12_RESOURCE_STATE_COPY_DEST;
        let (mut first, mut last) = (Vec::new(), Vec::new());
        for ((shadow, _), copy) in dirty.iter().zip(&self.copies) {
            for &run in &copy.runs {
                for (guest, slab, within, n) in self.memory.run(run) {
                    // SAFETY: the caller's; live buffers, ranges inside them.
                    unsafe {
                        list.CopyBufferRegion(
                            &shadow.buffer,
                            guest as u64,
                            &slab.buffer,
                            within,
                            n as u64,
                        )
                    };
                }
            }
            let mut state = (looked(shadow) || !copy.runs.is_empty()).then_some(dest);
            if copy.pairs.1 > 0 {
                if let Some(was) = state {
                    first.push(transition(&shadow.buffer, was, write));
                }
                state = Some(write);
            }
            let hashed = shadow
                .card_sides()
                .is_some_and(|(_, before, _)| before.is_some());
            if let Some(was) = state
                && hashed
                && (!copy.runs.is_empty() || copy.pairs.1 > 0)
            {
                last.push(transition(&shadow.buffer, was, read));
            }
        }
        // SAFETY: the caller's; live objects.
        unsafe {
            if !first.is_empty() {
                list.ResourceBarrier(&first);
            }
            if let Some(pass) = pass(host)
                && self.copies.iter().any(|c| c.pairs.1 > 0)
            {
                list.SetComputeRootSignature(&pass.root);
                list.SetPipelineState(&pass.pso);
                let mut bound = None;
                for ((shadow, _), copy) in dirty
                    .iter()
                    .zip(&self.copies)
                    .filter(|(_, c)| c.pairs.1 > 0)
                {
                    list.SetComputeRootUnorderedAccessView(2, shadow.buffer.GetGPUVirtualAddress());
                    let (at, words) = copy.pairs;
                    for (slab, within, bytes) in self.memory.parts(at, pair_bytes(words)) {
                        for (base, offset, n) in dispatches(within, bytes) {
                            let srv = slab
                                .gpu
                                .checked_add(base)
                                .expect("send SRV address overflow");
                            if bound != Some(srv) {
                                list.SetComputeRootShaderResourceView(1, srv);
                                bound = Some(srv);
                            }
                            let constants = [offset, n];
                            list.SetComputeRoot32BitConstants(0, 2, constants.as_ptr().cast(), 0);
                            list.Dispatch(n.div_ceil(64), 1, 1);
                        }
                    }
                }
            }
            if !last.is_empty() {
                list.ResourceBarrier(&last);
            }
        }
    }

    /// The memory, to be kept until the submission has run.
    pub(super) fn memory(self) -> Memory {
        self.memory
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_default_only_applies_to_the_tested_upload_route() {
        use std::ffi::OsStr;
        use StreamPolicy::*;
        assert_eq!(stream_policy(None, false, false), SaveCapacity);
        assert_eq!(stream_policy(None, true, false), Off);
        assert_eq!(stream_policy(None, false, true), Off);
        assert_eq!(stream_policy(Some(OsStr::new("0")), false, false), Off);
        assert_eq!(stream_policy(Some(OsStr::new("1")), true, false), All);
        assert_eq!(stream_policy(Some(OsStr::new("unknown")), false, false), Off);
        assert!(!SaveCapacity.uses_blocks(BLOCK + 1));
        assert!(!SaveCapacity.uses_blocks(2 * BLOCK));
        assert!(SaveCapacity.uses_blocks(2 * BLOCK + 1));
        assert!(SaveCapacity.uses_blocks(3 * BLOCK));
        assert!(!SaveCapacity.uses_blocks(3 * BLOCK + 1));
        assert!(!SaveCapacity.uses_blocks(u64::MAX));
        assert!(All.uses_blocks(BLOCK + 1));
    }

    #[test]
    fn only_old_idle_stream_blocks_can_expire() {
        let legacy = Idle { value: (), returned: None };
        let block = Idle { value: (), returned: Some(5000) };
        assert!(!legacy.expired(u64::MAX, 2000));
        assert!(!block.expired(4000, 2000));
        assert!(!block.expired(6999, 2000));
        assert!(block.expired(7000, 2000));
    }

    #[test]
    fn pair_work_continues_the_guest_offset_across_nonadjacent_spans() {
        let mut at = BLOCK - 16;
        let ranges = [(16, 20), (32, 48), (256, 256)];
        let copy = layout(&mut at, &ranges);
        assert!(copy.runs.is_empty());
        assert_eq!(copy.pairs, (BLOCK - 16, 5));
        assert_eq!(at, BLOCK + 32); // 40 payload bytes and 8 padding
        let mut emitted = Vec::new();
        pair_runs(
            &ranges,
            [(9, 2), (3, 3)].into_iter(),
            |&id, within, guest, words| emitted.push((id, within, guest, words)),
        );
        assert_eq!(emitted, [(9, 0, 16, 1), (9, 1, 32, 1), (3, 0, 36, 3)]);
    }

    #[test]
    fn dispatch_count_and_source_offset_never_wrap() {
        let most = D3D12_CS_DISPATCH_MAX_THREAD_GROUPS_PER_DIMENSION * 64;
        let window = 1u64 << 32;
        let groups: Vec<_> = dispatches(window - 8, (u64::from(most) + 3) * 8).collect();
        assert_eq!(
            groups,
            [
                (0, u32::MAX - 7, 1),
                (window, 0, most),
                (window, most * 8, 2)
            ]
        );
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn unaddressable_guest_words_go_as_a_copy() {
        let a = 1usize << 32;
        let mut at = 0;
        let copy = layout(&mut at, &[(a - 4, a), (a, a + 8)]);
        assert_eq!(copy.runs, [(a, 0, 8)]);
        assert_eq!(copy.pairs, (16, 1));
        assert_eq!(at, 32);
    }
}
