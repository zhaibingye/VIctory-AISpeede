//! Queue the native allocation, not a prediction of its resource state.
use crate::{host::HostList, object::This, resource::HostTexture};
use std::sync::{Arc, atomic::Ordering::Relaxed};
use windows::Win32::Graphics::Direct3D12::ID3D12Resource;

pub(crate) struct Queued {
    copy: Arc<HostTexture>,
}

impl Queued {
    pub(crate) fn pin(resource: This) -> Option<Self> {
        crate::resource::host_copy(resource).map(|copy| Self { copy })
    }

    pub(crate) fn at_present(&self) -> Input<'_> {
        Input {
            texture: &self.copy.texture,
            state: self.copy.state.load(Relaxed),
            owner: Some(&self.copy),
        }
    }
}

/// The presenter borrows the plane in this state and records a restoration
/// to that same state. Both composition and FG use this one declaration.
#[derive(Clone, Copy)]
pub(crate) struct Input<'a> {
    pub(crate) texture: &'a ID3D12Resource,
    pub(crate) state: u32,
    owner: Option<&'a Arc<HostTexture>>,
}
impl<'a> Input<'a> {
    pub(crate) fn fixed(texture: &'a ID3D12Resource, state: u32) -> Self {
        Self {
            texture,
            state,
            owner: None,
        }
    }

    pub(crate) fn record_entry(self, list: &HostList) {
        if let Some(copy) = self.owner {
            // Register the present's entry/exit on its freshly reset list.
            // If another submission changes the state after recording, the
            // normal state prelude rebases it under the real submission lock.
            list.transition_copy(copy, self.state);
        } else {
            list.keep(self.texture);
        }
    }
}
