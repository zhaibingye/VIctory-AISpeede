//! Current metadata for a sampled owner's logical guest range. VirtualQuery and
//! the runtime's view registry are separate observations, not an atomic snapshot
//! of the producer interval. Neither one observes CPU reads.

use crate::inplace::{self, Cover};
use windows_sys::Win32::System::Memory as mem;

const MAX_REGIONS: usize = 512;
const VIEW_PAGE: usize = 64 << 10; // the registry's page, not the Windows page size
const MAX_ALIAS_PAGES: usize = 512;

/// Emit only counts and categorical labels. In particular, AllocationBase is
/// used for equality only, and neither field of Cover::Run may reach the log.
pub(super) fn describe(base: usize, len: usize) -> String {
    if len == 0 {
        return "vq=empty regions=0 queried_bytes=0 unqueried_bytes=0 registry_cover=empty".into();
    }
    let Some(end) = base.checked_add(len) else {
        return format!(
            "vq=incomplete_range_overflow regions=0 queried_bytes=0 unqueried_bytes={len} registry_cover=not_queried"
        );
    };
    let mut at = base;
    let mut regions = 0;
    let (mut private, mut mapped, mut image, mut other_type) = (0, 0, 0, 0);
    let (mut committed, mut reserved, mut free) = (0, 0, 0);
    let (mut readable, mut guarded_readable, mut execute_only, mut unknown_protect) = (0, 0, 0, 0);
    let (mut first_allocation, mut mixed, mut unknown_allocation) = (None, false, false);
    let status = loop {
        if at == end {
            break "complete";
        }
        if regions == MAX_REGIONS {
            break "incomplete_region_limit";
        }
        let mut info = mem::MEMORY_BASIC_INFORMATION::default();
        // SAFETY: the address is only a query key; output is a local, sized struct.
        if unsafe { mem::VirtualQuery(at as *const _, &mut info, size_of_val(&info)) }
            != size_of_val(&info)
        {
            break "incomplete_query_failed";
        }
        let start = info.BaseAddress as usize;
        let Some(stop) = start.checked_add(info.RegionSize) else {
            break "incomplete_region_overflow";
        };
        if start > at || stop <= at {
            break "incomplete_invalid_region";
        }
        let next = end.min(stop);
        let bytes = next - at;
        at = next;
        regions += 1;
        // Type, AllocationBase and Protect are undefined for MEM_FREE.
        if info.State == mem::MEM_FREE {
            free += bytes;
            continue;
        }
        match info.Type {
            mem::MEM_PRIVATE => private += bytes,
            mem::MEM_MAPPED => mapped += bytes,
            mem::MEM_IMAGE => image += bytes,
            _ => other_type += bytes,
        }
        if info.AllocationBase.is_null() {
            unknown_allocation = true;
        } else {
            mixed |= *first_allocation.get_or_insert(info.AllocationBase) != info.AllocationBase;
        }
        if info.State == mem::MEM_RESERVE {
            reserved += bytes;
        }
        // Protect is undefined on reserved pages.
        if info.State != mem::MEM_COMMIT {
            continue;
        }
        committed += bytes;
        let modifiers = mem::PAGE_GUARD
            | mem::PAGE_NOCACHE
            | mem::PAGE_WRITECOMBINE
            | mem::PAGE_TARGETS_INVALID;
        match info.Protect & !modifiers {
            mem::PAGE_READONLY
            | mem::PAGE_READWRITE
            | mem::PAGE_WRITECOPY
            | mem::PAGE_EXECUTE_READ
            | mem::PAGE_EXECUTE_READWRITE
            | mem::PAGE_EXECUTE_WRITECOPY => {
                if info.Protect & mem::PAGE_GUARD == 0 {
                    readable += bytes;
                } else {
                    guarded_readable += bytes;
                }
            }
            mem::PAGE_EXECUTE => execute_only += bytes,
            mem::PAGE_NOACCESS => {}
            _ => unknown_protect += bytes,
        }
    };
    let guest_type = if at != end {
        "unknown"
    } else if private == len {
        "private"
    } else if mapped == len {
        "mapped"
    } else if image == len {
        "image"
    } else if free == len {
        "free"
    } else if other_type == len {
        "other"
    } else {
        "mixed"
    };
    let allocation = if at != end || unknown_allocation {
        "unknown"
    } else if free == len {
        "none"
    } else if mixed || free != 0 {
        "mixed"
    } else {
        "single"
    };
    let registry = registry(base, end);
    // "Accessible" includes execute-only; "readable" never does. The two
    // ignoring-guard counts describe underlying permissions, not faultless access.
    format!(
        "vq={status} regions={regions} queried_bytes={} unqueried_bytes={} guest_type={guest_type} allocation={allocation} \
        private_bytes={private} mapped_bytes={mapped} image_bytes={image} other_type_bytes={other_type} \
        committed_bytes={committed} reserved_bytes={reserved} free_bytes={free} readable_bytes={readable} \
        readable_ignoring_guard_bytes={} accessible_ignoring_guard_bytes={} unknown_protect_bytes={unknown_protect} {registry}",
        at - base,
        end - at,
        readable + guarded_readable,
        readable + guarded_readable + execute_only
    )
}

fn registry(base: usize, end: usize) -> String {
    let len = end - base;
    let (cover, shown) = match inplace::cover(base, len) {
        Cover::Run(..) => ("one_section_run", len as u64),
        Cover::Scattered => ("scattered", len as u64),
        // None means only that the *first byte* is not in a registered view.
        Cover::None => (
            "no_view_at_start",
            inplace::shown_bytes(base, len).unwrap_or(0),
        ),
        Cover::Holes => ("holes", inplace::shown_bytes(base, len).unwrap_or(0)),
    };
    // Only positive evidence: shown_elsewhere omits very high fan-out pages
    // and knows only registered title views. Count bytes in this owner, not
    // the sum of their mirrors. Bound temporary storage on huge owners.
    let first = base & !(VIEW_PAGE - 1);
    let stop = end.min(first.saturating_add(MAX_ALIAS_PAGES * VIEW_PAGE));
    let alias_bytes: usize = inplace::shown_elsewhere(first, stop)
        .into_iter()
        .filter(|(_, others)| !others.is_empty())
        .map(|(page, _)| stop.min(page.saturating_add(VIEW_PAGE)) - base.max(page))
        .sum();
    // No public registry lookup for a section's creation flags. VQ MEM_COMMIT
    // is a page state, not a way to distinguish SEC_COMMIT from SEC_RESERVE.
    format!(
        "registry_cover={cover} registry_shown_bytes={shown} section_creation_flags=unknown \
        registry_alias_sample_bytes={} registry_observed_alias_bytes={alias_bytes}",
        stop - base
    )
}

#[cfg(all(windows, test))]
mod tests {
    use super::*;
    use std::ffi::c_void;

    struct Reservation(*mut c_void);

    impl Reservation {
        fn new(len: usize) -> Self {
            // SAFETY: reserve fresh test-only address space; no memory is read.
            let ptr = unsafe {
                mem::VirtualAlloc(std::ptr::null(), len, mem::MEM_RESERVE, mem::PAGE_NOACCESS)
            };
            assert!(!ptr.is_null());
            Self(ptr)
        }

        fn commit(&self, offset: usize, len: usize, protect: u32) {
            let at = self.0.cast::<u8>().wrapping_add(offset).cast();
            // SAFETY: the test supplies a page-aligned slice of its reservation.
            assert!(unsafe { mem::VirtualAlloc(at, len, mem::MEM_COMMIT, protect) } == at);
        }
    }

    impl Drop for Reservation {
        fn drop(&mut self) {
            // SAFETY: the base of the live reservation, released exactly once.
            unsafe { mem::VirtualFree(self.0, 0, mem::MEM_RELEASE) };
        }
    }

    fn field(report: &str, name: &str, expected: impl ToString) {
        let pair = format!("{name}={}", expected.to_string());
        assert!(
            report.split_ascii_whitespace().any(|s| s == pair),
            "missing {pair}: {report}"
        );
    }

    #[test]
    fn one_reservation_with_guard_noaccess_and_uncommitted_tail() {
        let p = VIEW_PAGE;
        let r = Reservation::new(4 * p);
        r.commit(0, p, mem::PAGE_READWRITE);
        r.commit(p, p, mem::PAGE_READONLY | mem::PAGE_GUARD);
        r.commit(2 * p, p, mem::PAGE_NOACCESS);
        // Clip both edge regions, and query twice: observing the guard must
        // not consume the first access notification or change its protection.
        for _ in 0..2 {
            let report = describe(r.0 as usize + 7, 4 * p - 11);
            field(&report, "vq", "complete");
            field(&report, "guest_type", "private");
            field(&report, "allocation", "single");
            field(&report, "regions", 4);
            field(&report, "committed_bytes", 3 * p - 7);
            field(&report, "reserved_bytes", p - 4);
            field(&report, "readable_bytes", p - 7);
            field(&report, "readable_ignoring_guard_bytes", 2 * p - 7);
            field(&report, "accessible_ignoring_guard_bytes", 2 * p - 7);
        }
    }

    #[test]
    fn registry_distinguishes_a_leading_hole_and_counts_only_the_owner_side_of_an_alias() {
        let p = VIEW_PAGE;
        let r = Reservation::new(4 * p);
        let base = r.0 as usize;
        // Synthetic registry only, not an OS mapping: the same page is shown
        // at the second and fourth blocks. A unique test token, not a handle.
        struct Forget(usize);
        impl Drop for Forget {
            fn drop(&mut self) {
                inplace::views_gone(self.0, 4 * VIEW_PAGE);
            }
        }
        let _forget_before_release = Forget(base);
        inplace::title_memory_view(base + p, p, base, 0);
        inplace::title_memory_view(base + 3 * p, p, base, 0);
        let report = describe(base, p + 11);
        field(&report, "registry_cover", "no_view_at_start");
        field(&report, "registry_shown_bytes", 11);
        field(&report, "registry_observed_alias_bytes", 11);
        let report = describe(base + p + 7, p - 7);
        field(&report, "registry_cover", "one_section_run");
        field(&report, "registry_observed_alias_bytes", p - 7);
        field(&report, "section_creation_flags", "unknown");
    }

    #[test]
    fn vq_limit_does_not_classify_the_remaining_owner_bytes() {
        use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};
        let mut info = SYSTEM_INFO::default();
        // SAFETY: sized output struct owned by this test.
        unsafe { GetSystemInfo(&mut info) };
        let p = info.dwPageSize as usize;
        let len = (MAX_REGIONS + 1) * p;
        let r = Reservation::new(len);
        // Alternating committed/reserved pages force distinct VQ regions.
        for i in (0..=MAX_REGIONS).step_by(2) {
            r.commit(i * p, p, mem::PAGE_READWRITE);
        }
        let report = describe(r.0 as usize, len);
        field(&report, "vq", "incomplete_region_limit");
        field(&report, "regions", MAX_REGIONS);
        field(&report, "unqueried_bytes", p);
        field(&report, "committed_bytes", (MAX_REGIONS / 2) * p);
        field(&report, "allocation", "unknown");
    }

    #[test]
    fn empty_and_overflowing_ranges_are_not_queried() {
        field(&describe(usize::MAX, 0), "vq", "empty");
        let bad = describe(usize::MAX - 1, 2);
        field(&bad, "vq", "incomplete_range_overflow");
        field(&bad, "unqueried_bytes", 2);
        field(&bad, "registry_cover", "not_queried");
    }
}
