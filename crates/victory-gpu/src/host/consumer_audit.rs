//! One-shot observer only. A local marker arms one interval between presents
//! as the producer window. Four more intervals allow later consumers to show.
//! A present boundary is not a GPU barrier. Event order is observer-lock
//! order, NOT proof about unsampled CPU reads or GPU execution order.
use super::consumer_ledger::{Ledger, Use};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock, atomic::{AtomicU8, Ordering}};

const ARMED: u8 = 0;
const PRODUCE: u8 = 1;
const FINISH: u8 = 6;
static PHASE: AtomicU8 = AtomicU8::new(ARMED);
static MARKER: OnceLock<Option<PathBuf>> = OnceLock::new();
static DATA: Mutex<Option<Audit>> = Mutex::new(None);
#[derive(Default)]
struct Audit {
    all: Ledger,
    // Disregard maintenance/declared writes. Shows how much of the *same*
    // sample actually overlapped explicit host Copy / Fill source requests.
    // This is not necessarily a read of the original version (it may have
    // been superseded). NOT a lower bound on indispensable readback.
    sources: Ledger,
    excluded: u128,
    // Addresses are VirtualQuery keys only; never printed or dereferenced.
    owners: std::collections::BTreeMap<usize, Owner>,
    shape_missing: u128,
}
#[derive(Default)]
struct Owner {
    base: usize,
    len: usize,
    fetched: u128,
    shape: super::readback_shape::Shape,
}

pub(super) fn phase() -> Option<u8> {
    let p = PHASE.load(Ordering::Acquire);
    (PRODUCE..FINISH).contains(&p).then_some(p)
}
pub(super) fn active() -> bool { phase().is_some() }

pub(super) fn present() {
    let phase = PHASE.load(Ordering::Acquire);
    if phase >= FINISH { return; }
    if phase == ARMED {
        let marker = MARKER.get_or_init(|| std::env::var_os("VICTORY_DATA_DIR").map(PathBuf::from).map(|d| d.join("consumer-audit.once")));
        if !marker.as_ref().is_some_and(|m| m.is_file()) { return; }
    }
    let mut state = DATA.lock().unwrap_or_else(|e| e.into_inner());
    if PHASE.load(Ordering::Relaxed) != phase { return; }
    if phase == ARMED { *state = Some(Audit::default()); }
    PHASE.store(phase + 1, Ordering::Release);
    if phase + 1 == FINISH {
        let audit = state.take().unwrap();
        drop(state);
        tracing::info!("consumer audit (one producer interval; four follow-up): {}", audit.all.summary());
        tracing::info!("consumer audit (Copy/Fill candidates; Refetch means prior observation invalidated, not a read): {}", audit.sources.summary());
        let mut ranked: Vec<_> = audit.owners.into_iter().collect();
        ranked.sort_unstable_by_key(|(ordinal, row)| (std::cmp::Reverse(row.fetched), *ordinal));
        let mut total = super::readback_shape::Shape::default();
        for (_, row) in &ranked { total.include(&row.shape); }
        tracing::info!("consumer audit payload: {}; excluded_bytes={} shape_unavailable={}", total.summary(), audit.excluded, audit.shape_missing);
        // Do not acquire view-registry locks under the present/queue locks.
        // Metadata can change before this census; it is not a lifetime proof.
        if std::thread::Builder::new().name("consumer topology".into()).spawn(move || {
            for (n, row) in ranked.into_iter().take(8) {
                let topology = super::consumer_topology::describe(row.base, row.len);
                tracing::info!("consumer audit owner#{n} size={} {} {}", row.len, row.shape.summary(), topology);
            }
            tracing::info!("consumer audit topology complete");
        }).is_err() { tracing::warn!("consumer topology worker unavailable"); }
    }
}

pub(super) fn observe(use_: Use, owner: Option<u64>, from: usize, to: usize) {
    if !(PRODUCE..FINISH).contains(&PHASE.load(Ordering::Acquire)) { return; }
    if let Some(a) = DATA.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        a.all.observe(use_, owner, from, to);
        if matches!(use_, Use::CpuCopy | Use::CpuFill) { a.sources.observe(use_, owner, from, to); }
    }
}

/// Only completed, merged transfers on the direct queue. Classify refetches
/// against older producers before inserting *any* new pieces of this batch.
/// # Safety
/// Every direct-queue piece denotes immutable initialized bytes in the live
/// `data` mapping of at least `total` bytes, through the end of this call.
pub(super) unsafe fn merged(pieces: &[super::torn::Landed], direct: bool, data: *const u8, total: u64) {
    if !(PRODUCE..FINISH).contains(&PHASE.load(Ordering::Acquire)) { return; }
    let mut state = DATA.lock().unwrap_or_else(|e| e.into_inner());
    let Some(a) = state.as_mut() else { return };
    let add = PHASE.load(Ordering::Relaxed) == PRODUCE;
    if !direct {
        if add { a.excluded += pieces.iter().map(|p| (p.2-p.1) as u128).sum::<u128>(); }
        return;
    }
    for (s, lo, hi, _) in pieces {
        let base = s.span().0 as usize;
        if let (Some(from), Some(to)) = (base.checked_add(*lo), base.checked_add(*hi)) {
            for ledger in [&mut a.all, &mut a.sources] { ledger.observe(Use::Refetch, Some(s.id()), from, to); }
        }
    }
    if add {
        for (s, lo, hi, at) in pieces {
            let (base, len) = s.span();
            for ledger in [&mut a.all, &mut a.sources] { ledger.fetched(s.id(), base as usize, *lo, *hi); }
            let bytes = *hi - *lo;
            if let Some(i) = a.all.ordinal(s.id()) {
                let row = a.owners.entry(i).or_insert_with(|| Owner { base: base as usize, len: len as usize, ..Default::default() });
                row.fetched += bytes as u128;
                if !data.is_null() && at.checked_add(bytes as u64).is_some_and(|end| end <= total && end <= isize::MAX as u64) {
                    // SAFETY: caller's immutable mapping, checked exact piece, not padding.
                    row.shape.record(*lo, unsafe { std::slice::from_raw_parts(data.add(*at as usize), bytes) });
                    continue;
                }
            }
            a.shape_missing += bytes as u128;
        }
    }
}
