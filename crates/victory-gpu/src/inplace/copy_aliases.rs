//! One read-lock snapshot of registered physical-page aliases for the small
//! sources of a CPU Copy wait. Diagnostics only: registry coverage says nothing
//! about unregistered views, future remapping or actual CPU accesses.
use super::{K64, Views};
type Span = (usize, usize);

#[derive(Default)]
pub(crate) struct Projection {
    pub(crate) other: Vec<Span>,
    pub(crate) observed_bytes: usize,
    pub(crate) unknown_bytes: usize,
}

pub(crate) fn snapshot(sources: &[Span]) -> Projection {
    visit(&super::views(), sources, 512)
}

fn visit(views: &Views, sources: &[Span], limit: usize) -> Projection {
    let mut out = Projection::default();
    let mut pages = 0;
    for &(mut lo, end) in sources {
        while lo < end {
            if pages >= limit { out.unknown_bytes = out.unknown_bytes.saturating_add(end-lo); break; }
            pages += 1;
            let page = lo & !(K64-1);
            let hi = end.min(page.saturating_add(K64));
            let n = hi - lo;
            let members = views.views.range(..=page).next_back().and_then(|(&at, &(bytes, section, offset))| {
                let d = page - at;
                if d % K64 != 0 || hi - at > bytes { return None; }
                views.pages.get(&(section, offset.checked_add(d as u64)?))
            });
            // Never silently truncate a high-fanout page and then call it unique.
            if let Some(v) = members && v.len() <= limit - out.other.len() && v.contains(&page)
                && v.iter().all(|&a| a.checked_add(hi-page).is_some()) {
                for &a in v.iter().filter(|&&a| a != page) { out.other.push((a + (lo-page), a + (hi-page))); }
                out.observed_bytes += n;
            } else { out.unknown_bytes = out.unknown_bytes.saturating_add(n); }
            lo = hi;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    #[test]
    fn cross_page_projection_preserves_offsets_and_marks_missing_or_large_fanout_unknown() {
        let mut v = Views { views: BTreeMap::from([(2*K64, (2*K64, 7, K64 as u64))]),
            pages: BTreeMap::from([((7,K64 as u64),vec![2*K64, 11*K64]),((7,2*K64 as u64),vec![3*K64,21*K64,31*K64])]),
            pages_twice: 2, sections: vec![], whole: vec![] };
        let ranges = [(3*K64-2,3*K64+5), (4*K64,4*K64+4)];
        let p = visit(&v, &ranges, 32);
        assert_eq!((p.observed_bytes,p.unknown_bytes), (7,4));
        assert_eq!(p.other, [(12*K64-2,12*K64),(21*K64,21*K64+5),(31*K64,31*K64+5)]);
        let p = visit(&v, &ranges, 2);
        assert_eq!((p.observed_bytes,p.unknown_bytes), (2,9));
        v.pages.clear();
        assert_eq!(visit(&v, &ranges, 32).unknown_bytes, 11);
    }
}
