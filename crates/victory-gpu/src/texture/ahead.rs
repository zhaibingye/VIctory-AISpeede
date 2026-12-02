//! Caller-only bridge for the retired first-upload copy queue. Remove with
//! its draw and descriptor callers; uploads now use the ordinary list path.

use std::sync::Arc;

use crate::object::This;

pub(crate) enum Job {}

impl Job {
    pub(crate) fn then(&self, _f: impl FnOnce() + Send + 'static) {
        match *self {}
    }
}

#[allow(dead_code)] // The draw caller still matches these variants.
pub(crate) enum Taken {
    New(Arc<Job>),
    Known(Arc<Job>),
}

pub(crate) fn take(_resource: This, _first: u32, _there: u64) -> Option<Taken> {
    None
}

pub(crate) fn send(job: &Arc<Job>) -> bool {
    match **job {}
}

pub(crate) fn there(_resource: This) -> bool {
    false
}

pub(crate) fn drain() -> usize {
    0
}
