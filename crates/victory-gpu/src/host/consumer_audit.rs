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
    // Producer ordinal -> (logical resource size, readback bytes).
    sizes: std::collections::BTreeMap<usize, (u64, u128)>,
}

pub(super) fn active() -> bool { (PRODUCE..FINISH).contains(&PHASE.load(Ordering::Acquire)) }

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
        let mut top: Vec<_> = audit.sizes.into_iter().collect();
        top.sort_unstable_by_key(|(ordinal, (_, bytes))| (std::cmp::Reverse(*bytes), *ordinal));
        top.truncate(8);
        tracing::info!("consumer audit owner sizes (ordinal, (logical size, fetched bytes)): {top:?}; {} logical bytes excluded on copy queue", audit.excluded);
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
pub(super) fn merged(pieces: &[super::torn::Landed], direct: bool) {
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
        for (s, lo, hi, _) in pieces {
            let (base, len) = s.span();
            for ledger in [&mut a.all, &mut a.sources] { ledger.fetched(s.id(), base as usize, *lo, *hi); }
            if let Some(i) = a.all.ordinal(s.id()) { a.sizes.entry(i).or_insert((len, 0)).1 += (*hi - *lo) as u128; }
        }
    }
}
