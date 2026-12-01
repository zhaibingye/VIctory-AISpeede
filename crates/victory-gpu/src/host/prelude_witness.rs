//! Crash-time context for the active state-prelude call. Copy only metadata:
//! no extra resource references, waits, file writes or driver calls in the exception handler.

use std::cell::Cell;
use std::fmt::Write;
use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

const ROWS: usize = 24;
const WRITE_STATES: u32 = 0x4 | 0x8 | 0x10 | 0x100 | 0x400 | 0x1000;

#[derive(Clone, Copy, Debug)]
pub(super) enum Phase {
    Aliasing,
    BeforeCopies,
    CopyTwin,
    Upload,
    AfterCopies,
    Close,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Owner {
    pub(super) serial: u64,
    pub(super) refs: usize,
    pub(super) flags: u32,
    pub(super) predicted: u32,
    pub(super) first_last: Option<(u32, u32)>,
    pub(super) tiled: bool,
    pub(super) use_kind: &'static str,
    pub(super) previous: Option<Use>,
}

/// Previous list that planned this texture's end state, not a claim that
/// the list has executed. An entry is valid only for the exact texture generation.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Use {
    serial: u64,
    submission: u64,
    index: usize,
    first: u32,
    last: u32,
}

fn exchange(slots: &mut [Use], current: Use) -> Option<Use> {
    let index = current.serial as usize % slots.len();
    let previous = std::mem::replace(&mut slots[index], current);
    (previous.serial == current.serial && previous.serial != 0).then_some(previous)
}

/// Includes lists needing no prelude. Bound memory; collisions report no
/// history rather than attributing one texture's commands to another.
pub(super) fn previous_uses(
    submission: u64, index: usize, states: impl Iterator<Item = (u64, u32, u32)>,
) -> std::collections::HashMap<u64, Use> {
    static HISTORY: OnceLock<std::sync::Mutex<Vec<Use>>> = OnceLock::new();
    let mut slots = HISTORY.get_or_init(|| std::sync::Mutex::new(vec![Use::default(); 8192]))
        .lock().unwrap_or_else(|e| e.into_inner());
    states.filter_map(|(serial, first, last)| {
        exchange(&mut slots, Use { serial, submission, index, first, last }).map(|old| (serial, old))
    }).collect()
}

#[derive(Clone, Copy, Debug, Default)]
struct Row {
    index: usize,
    kind: i32,
    resource: usize,
    alias_before: usize,
    subresource: u32,
    before: u32,
    after: u32,
    flags: i32,
    owner: Option<Owner>,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Context {
    pub(super) frame: u64,
    pub(super) submission: u64,
    pub(super) list_index: usize,
    pub(super) native_list: usize,
    pub(super) parent_member: Option<(usize, usize)>,
    pub(super) earlier_occurrence: Option<usize>,
    pub(super) direct_target: u64,
    pub(super) direct_completed: u64,
    pub(super) uploads: usize,
    pub(super) twins: usize,
    pub(super) states: usize,
}

#[derive(Clone, Copy)]
struct Active {
    phase: Phase,
    context: Context,
    rows: [Row; ROWS],
    total: usize,
    stored: usize,
    invalid: usize,
    discontinuous: usize,
    no_owner: usize,
}

thread_local! { static ACTIVE: Cell<Option<Active>> = const { Cell::new(None) }; }

pub(super) fn enabled(frame: u64) -> bool {
    static FROM: OnceLock<Option<u64>> = OnceLock::new();
    FROM.get_or_init(|| {
        if !crate::switch::on("VICTORY_PRELUDE_WITNESS") { return None; }
        let since = std::env::var("VICTORY_PRELUDE_WITNESS_FROM").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
        tracing::info!(from_frame = since, "state prelude crash witness armed (no change to recorded barriers)");
        Some(since)
    }).is_some_and(|from| frame >= from)
}

fn write_state_conflict(state: u32) -> bool {
    state & WRITE_STATES != 0 && !state.is_power_of_two()
}

fn pointer(resource: Option<&ID3D12Resource>) -> usize {
    resource.map_or(0, |r| r.as_raw() as usize)
}

fn inspect(index: usize, value: &D3D12_RESOURCE_BARRIER) -> Row {
    let mut row = Row { index, kind: value.Type.0, flags: value.Flags.0, ..Default::default() };
    // SAFETY: the type selects the initialized union member. Only inspect the
    // pointer representation, never dereference the resource or query the driver.
    unsafe {
        match value.Type {
            D3D12_RESOURCE_BARRIER_TYPE_TRANSITION => {
                let v = &value.Anonymous.Transition;
                row.resource = pointer(v.pResource.as_ref());
                row.subresource = v.Subresource;
                row.before = v.StateBefore.0 as u32;
                row.after = v.StateAfter.0 as u32;
            }
            D3D12_RESOURCE_BARRIER_TYPE_ALIASING => {
                let v = &value.Anonymous.Aliasing;
                row.alias_before = pointer(v.pResourceBefore.as_ref());
                row.resource = pointer(v.pResourceAfter.as_ref());
            }
            _ => {}
        }
    }
    row
}

pub(super) fn single() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_PRELUDE_SINGLE"))
}

impl Context {
    pub(super) fn member(self, index: usize, total: usize) -> Self {
        Self { parent_member: Some((index, total)), ..self }
    }

    pub(super) fn at<R>(self, phase: Phase, batch: &[D3D12_RESOURCE_BARRIER], owner: impl Fn(usize) -> Option<Owner>, call: impl FnOnce() -> R) -> R {
        let mut active = Active {
            phase, context: self, rows: [Row::default(); ROWS], total: batch.len(), stored: 0,
            invalid: 0, discontinuous: 0, no_owner: 0,
        };
        let mut last = std::collections::HashMap::new();
        for (index, value) in batch.iter().enumerate() {
            let mut row = inspect(index, value);
            row.owner = (row.resource != 0).then(|| owner(row.resource)).flatten();
            active.no_owner += usize::from(row.resource != 0 && row.owner.is_none());
            if value.Type == D3D12_RESOURCE_BARRIER_TYPE_TRANSITION {
                let invalid = row.resource == 0 || row.before == row.after
                    || write_state_conflict(row.before) || write_state_conflict(row.after)
                    || row.owner.is_some_and(|o| super::legal_for(o.flags, row.before) != row.before
                        || super::legal_for(o.flags, row.after) != row.after);
                active.invalid += usize::from(invalid);
                if let Some(old_after) = last.insert((row.resource, row.subresource), row.after) {
                    active.discontinuous += usize::from(old_after != row.before);
                }
            }
            if active.stored < ROWS && (index < ROWS / 2 || index >= batch.len().saturating_sub(ROWS / 2)) {
                active.rows[active.stored] = row;
                active.stored += 1;
            }
        }
        struct Restore(Option<Active>);
        impl Drop for Restore { fn drop(&mut self) { let _ = ACTIVE.try_with(|a| a.set(self.0)); } }
        let previous = ACTIVE.with(|a| a.replace(Some(active)));
        let _restore = Restore(previous);
        call()
    }
}

/// Runs on the faulting thread. No renderer lock, title-memory access, or COM call.
pub fn append(out: &mut String) {
    let Some(active) = ACTIVE.try_with(Cell::get).ok().flatten() else { return };
    let c = active.context;
    let _ = writeln!(out, "  state prelude: active={:?} frame={} submission={} list_index={} native_list={:#x} last_direct_signal={} direct_completed={} states={} twins={} uploads={} batch={} stored={} suspect_state={} discontinuities={} owner_unknown={}",
        active.phase, c.frame, c.submission, c.list_index, c.native_list, c.direct_target, c.direct_completed,
        c.states, c.twins, c.uploads, active.total, active.stored, active.invalid, active.discontinuous, active.no_owner);
    let _ = writeln!(out, "    same HostList earlier in this submission: {:?}", c.earlier_occurrence);
    if let Some((index, total)) = c.parent_member {
        let _ = writeln!(out, "    isolated barrier member {index} of {total} (zero based)");
    }
    for row in &active.rows[..active.stored] {
        let _ = writeln!(out, "    barrier #{} kind={} flags={:#x} native={:#x} alias_before={:#x} sub={} states={:#x}->{:#x}",
            row.index, row.kind, row.flags, row.resource, row.alias_before, row.subresource, row.before, row.after);
        if let Some(o) = row.owner {
            let _ = writeln!(out, "      owned {} serial={} refs={} flags={:#x} predicted_end={:#x} list_first_last={:x?} tiled={}",
                o.use_kind, o.serial, o.refs, o.flags, o.predicted, o.first_last, o.tiled);
            if let Some(p) = o.previous {
                let _ = writeln!(out, "      last planned use: submission={} list_index={} first={:#x} last={:#x}", p.submission, p.index, p.first, p.last);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_prelude_note_only_reports_the_call_on_this_thread() {
        let c = Context { frame: 10, submission: 30, list_index: 1, native_list: 42, parent_member: None, earlier_occurrence: None,
            direct_target: 29, direct_completed: 28, uploads: 0, twins: 0, states: 1 };
        let value = D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
            Anonymous: D3D12_RESOURCE_BARRIER_0 { Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: Default::default(), Subresource: u32::MAX,
                StateBefore: D3D12_RESOURCE_STATE_COPY_DEST,
                StateAfter: D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
            }) }, ..Default::default() };
        let mut out = String::new();
        c.at(Phase::AfterCopies, &[value], |_| None, || {
            append(&mut out);
            assert!(out.contains("active=AfterCopies frame=10 submission=30"));
            assert!(out.contains("suspect_state=1"));
            assert!(out.contains("states=0x400->0x80"));
            std::thread::scope(|scope| scope.spawn(|| {
                let mut other = String::new();
                append(&mut other);
                assert!(other.is_empty());
            }).join().unwrap());
        });
        out.clear();
        append(&mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn previous_use_never_crosses_texture_generations() {
        let mut slots = [Use::default(); 2];
        let a = Use { serial: 1, submission: 100, index: 3, first: 0xc0, last: 4 };
        assert!(exchange(&mut slots, a).is_none());
        let prior = exchange(&mut slots, Use { submission: 101, ..a }).unwrap();
        assert_eq!((prior.submission, prior.index, prior.last), (100, 3, 4));
        assert!(exchange(&mut slots, Use { serial: 3, ..a }).is_none());
        assert!(exchange(&mut slots, a).is_none());
    }

    #[test]
    fn read_masks_can_combine_but_writes_are_exclusive() {
        assert!(!write_state_conflict(0));
        assert!(!write_state_conflict(0xc0));
        assert!(!write_state_conflict(0x400));
        assert!(write_state_conflict(0x404));
        assert!(write_state_conflict(0x18));
    }
}
