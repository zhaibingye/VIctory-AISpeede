//! A removal sentinel is handled before a flight can be landed. Capture the
//! runtime's own evidence here, without reentering list/descriptor/Shadow locks.
//! No release of lists or sends is permitted on this path.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Progress { Unstarted, Partial, Done, Unknown }
fn progress(done: Option<u32>, count: u32) -> Progress {
    match done {
        Some(n) if n == count => Progress::Done,
        Some(0) => Progress::Unstarted,
        Some(n) if n < count => Progress::Partial,
        _ => Progress::Unknown,
    }
}

pub(super) fn report(device: &ID3D12Device) {
    let Ok(dred) = device.cast::<ID3D12DeviceRemovedExtendedData1>() else { tracing::warn!("relay DRED interface unavailable"); return };
    // SAFETY: runtime-owned DRED snapshot queried only after GetCompletedValue
    // returned the removed-device sentinel. All pointers live with the device.
    unsafe {
        match dred.GetPageFaultAllocationOutput1() {
            Ok(f) => tracing::warn!(fault_reported = f.PageFaultVA != 0, live_allocation = !f.pHeadExistingAllocationNode.is_null(), recent_freed_allocation = !f.pHeadRecentFreedAllocationNode.is_null(), "relay DRED page-fault evidence"),
            Err(e) => tracing::warn!(error=%e,"relay DRED page-fault evidence unavailable"),
        }
        if super::dred_faults() { return; }
        let out = match dred.GetAutoBreadcrumbsOutput() { Ok(o)=>o, Err(e)=>{tracing::warn!(error=%e,"relay DRED breadcrumbs unavailable");return} };
        let mut p = out.pHeadAutoBreadcrumbNode;
        let (mut nodes, mut pending, mut partial, mut done, mut unknown) = (0,0,0,0,0);
        while nodes < 2048 && let Some(n) = p.as_ref() {
            nodes += 1;
            let at = n.pLastBreadcrumbValue.as_ref().copied();
            match progress(at, n.BreadcrumbCount) {
                Progress::Unstarted => pending += 1,
                Progress::Done => done += 1,
                Progress::Unknown => unknown += 1,
                Progress::Partial => {
                    partial += 1;
                    if partial <= 12 {
                        let at = at.unwrap();
                        let ops = if !n.pCommandHistory.is_null() {
                            Some(((*n.pCommandHistory.add(at as usize-1)).0, (*n.pCommandHistory.add(at as usize)).0))
                        } else { None };
                        let label = if n.pCommandListDebugNameW.is_null() { None } else { n.pCommandListDebugNameW.to_string().ok() };
                        tracing::warn!(completed=at, count=n.BreadcrumbCount, ?ops, list=label.as_deref().unwrap_or("unnamed"), "relay DRED partially completed command list (previous and next operation; not proof of root cause)");
                    }
                }
            }
            p = n.pNext;
        }
        tracing::warn!(nodes,pending,partial,done,unknown,truncated=!p.is_null(),"relay DRED queue progress");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn only_partial_progress_can_index_previous_and_next_op() {
        assert_eq!(progress(None, 5), Progress::Unknown);assert_eq!(progress(Some(6),5),Progress::Unknown);
        assert_eq!(progress(Some(0),0),Progress::Done);assert_eq!(progress(Some(0),2),Progress::Unstarted);
        assert_eq!(progress(Some(1),2),Progress::Partial);assert_eq!(progress(Some(2),2),Progress::Done);
    }
}
