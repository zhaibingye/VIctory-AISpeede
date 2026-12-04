//! Preserve the two display samples at the original base draw. The FSR generator
//! owns their storage until retire() drains both the proxy and the Direct queue.
use super::*;
use crate::{
    compose::Composer,
    host::{Host, HostList, transition},
};
use std::sync::Arc;

#[cfg(all(test, feature = "diagnostics"))]
pub(crate) mod native;
#[cfg(all(test, feature = "diagnostics"))]
pub(super) mod study;

const STATE_PRESENT: u32 = 1 << 7; // FFX_API_RESOURCE_STATE_PRESENT
const FORMAT: DXGI_FORMAT = DXGI_FORMAT_R8G8B8A8_UNORM;
const PIXEL: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE;
const READ: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
const RT: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_RENDER_TARGET;
const UAV: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
const DEST: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_COPY_DEST;

pub(crate) struct Input<'a> {
    host: &'a Host,
    back: &'a ID3D12Resource,
    over: &'a ID3D12Resource,
    slot: usize,
}
impl<'a> Input<'a> {
    pub(crate) fn new(
        host: &'a Host,
        base: &ID3D12Resource,
        back: &'a ID3D12Resource,
        over: &'a ID3D12Resource,
        views: [DXGI_FORMAT; 2],
        slot: usize,
    ) -> Option<Self> {
        let [b, d, o] = [base, back, over].map(|r| unsafe { r.GetDesc() });
        let simple = |r: &D3D12_RESOURCE_DESC| {
            r.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
                && r.MipLevels == 1
                && r.DepthOrArraySize == 1
                && r.SampleDesc.Count == 1
                && r.Width > 0
                && r.Height > 0
        };
        (views == [FORMAT; 2]
            && b.Format == FORMAT
            && d.Format == FORMAT
            && base != over
            && base != back
            && over != back
            && [b, d, o].iter().all(simple)
            && b.Width == d.Width
            && b.Height == d.Height
            && ![b, o]
                .iter()
                .any(|v| v.Flags.contains(D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE)))
        .then_some(Self {
            host,
            back,
            over,
            slot,
        })
    }
}

pub(super) struct Storage {
    size: [u32; 2],
    scene: ID3D12Resource,
    ui: ID3D12Resource,
    // Only the presenter changes descriptors, and only at its completed list slot.
    capture: Mutex<Composer>,
    blend: Composer,
}
impl Storage {
    fn new(h: &Host, size: [u32; 2]) -> windows::core::Result<Self> {
        let tex = |state: D3D12_RESOURCE_STATES| {
            super::super::texture(
                &h.device,
                size,
                FORMAT,
                D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
                state.0 as u32,
            )
        };
        let ui = tex(PIXEL)?;
        let scene = tex(READ)?;
        let mut blend = Composer::on_destination(h, FORMAT)?;
        blend.bind_pair(h, 0, [(&ui, FORMAT); 2])?;
        Ok(Self {
            size,
            scene,
            ui,
            capture: Mutex::new(Composer::attachments(h, FORMAT)?),
            blend,
        })
    }
}
#[derive(Clone)]
pub(crate) struct Frame {
    id: u64,
    back: usize,
    out: usize,
    slot: usize,
    images: Arc<Storage>,
    #[cfg(all(test, feature = "diagnostics"))]
    witness: Option<Arc<study::Cuts>>,
}
impl Frame {
    /// No callback, dispatch or GPU state is changed until admission succeeds.
    pub(super) fn admit(
        api: &Ffx,
        live: &Live,
        g: &Generator,
        base: &ID3D12Resource,
        input: &Input<'_>,
    ) -> Option<Self> {
        let h = input.host;
        let size = g.key.display;
        let t = api.interpolation_output(live.proxy)?;
        let out = unsafe { ID3D12Resource::from_raw_borrowed(&t.resource) }?;
        let d = unsafe { out.GetDesc() };
        let mut device = None::<ID3D12Device>;
        if t.state != STATE_UNORDERED_ACCESS
            || t.description.kind != TYPE_TEXTURE2D
            || t.description.format != surface_format(FORMAT)
            || [t.description.width, t.description.height] != size
            || d.Format != FORMAT
            || d.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
            || d.Width != u64::from(size[0])
            || d.Height != size[1]
            || d.MipLevels != 1
            || d.DepthOrArraySize != 1
            || d.SampleDesc.Count != 1
            || !d.Flags.contains(
                D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET
                    | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            )
            || out == base
            || out == input.back
            || out == input.over
            || unsafe { out.GetDevice(&mut device) }.is_err()
            || device.as_ref() != Some(&h.device)
        {
            return None;
        }
        // A failed allocation or PSO is not retried every frame for this generator.
        let images = g.samples
            .get_or_init(|| {
                Storage::new(h, size)
                    .inspect_err(|e| tracing::warn!(%e, "FSR display samples unavailable; retaining composed input"))
                    .ok()
                    .map(Arc::new)
            })
            .as_ref()?;
        super::super::lock(&images.capture)
            .bind_pair(h, input.slot, [(base, FORMAT), (input.over, FORMAT)])
            .ok()?;
        Some(Self {
            id: live.id,
            slot: input.slot,
            images: images.clone(),
            back: input.back.as_raw() as usize,
            out: t.resource as usize,
            #[cfg(all(test, feature = "diagnostics"))]
            witness: study::cuts(h, size, live),
        })
    }
    pub(crate) fn draw(&self, h: &Host, l: &HostList, back: &ID3D12Resource) {
        let s = &self.images;
        unsafe {
            l.list
                .ResourceBarrier(&[transition(&s.scene, READ, RT), transition(&s.ui, PIXEL, RT)])
        };
        super::super::lock(&s.capture).draw_bound(
            h,
            self.slot,
            &l.list,
            [back, &s.scene, &s.ui],
            s.size.into(),
        );
        unsafe {
            l.list
                .ResourceBarrier(&[transition(&s.scene, RT, READ), transition(&s.ui, RT, DEST)])
        };
        #[cfg(all(test, feature = "diagnostics"))]
        if let Some(w) = &self.witness {
            w.title_ui(&l.list, &s.ui);
        }
    }
    pub(crate) fn ui(&self) -> &ID3D12Resource {
        &self.images.ui
    }
    pub(crate) fn finish_ink(&self, list: &ID3D12GraphicsCommandList, _back: &ID3D12Resource) {
        unsafe { list.ResourceBarrier(&[transition(self.ui(), DEST, PIXEL)]) };
        #[cfg(all(test, feature = "diagnostics"))]
        if let Some(w) = &self.witness {
            w.base(list, &self.images.scene, self.ui(), _back);
        }
    }
    pub(super) fn dispatch(&self, api: &Ffx, ctx: &mut Context, p: &Generate) -> u32 {
        let s = &self.images;
        if self.id != p.id
            || self.out != p.outputs[0].resource as usize
            || self.back != p.color.resource as usize
            || p.outputs[0].state != STATE_UNORDERED_ACCESS
            || p.color.state != STATE_PRESENT
            || p.outputs[0].description.format != surface_format(FORMAT)
        {
            return 6;
        }
        let Some(h) = crate::host::host() else {
            return 6;
        };
        let (Some(list), Some(out)) = (
            unsafe { ID3D12GraphicsCommandList::from_raw_borrowed(&p.list) },
            unsafe { ID3D12Resource::from_raw_borrowed(&p.outputs[0].resource) },
        ) else {
            return 6;
        };
        let Some(color) = Resource::texture(&s.scene, STATE_COMPUTE_READ) else {
            return 6;
        };
        let mut q = Generate {
            header: Header {
                kind: p.header.kind,
                next: p.header.next,
            },
            list: p.list,
            color,
            outputs: p.outputs,
            count: 1,
            reset: p.reset,
            transfer: p.transfer,
            luminance: p.luminance,
            rect: p.rect,
            id: p.id,
        };
        let code = unsafe { (api.dispatch)(ctx, (&raw mut q).cast()) };
        if code != OK || q.count != 1 {
            return if code == OK { 1 } else { code };
        }
        #[cfg(all(test, feature = "diagnostics"))]
        if let Some(w) = &self.witness {
            w.mid(list, out);
        }
        unsafe { list.ResourceBarrier(&[transition(out, UAV, RT)]) };
        s.blend.draw_bound(h, 0, list, [out], s.size.into());
        unsafe { list.ResourceBarrier(&[transition(out, RT, UAV)]) };
        #[cfg(all(test, feature = "diagnostics"))]
        if let Some(w) = &self.witness {
            w.extra(list, out);
        }
        OK
    }
}
