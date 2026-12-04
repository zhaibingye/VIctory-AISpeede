//! In-memory readback for the isolated native test. Arm exactly the next SDK
//! ID; never turn a later frame or a device-removed fence into a passing test.
use super::*;

struct Capture {
    id: u64,
    fence: ID3D12Fence,
    cuts: Option<Arc<Cuts>>,
}

static CAPTURE: Mutex<Option<Capture>> = Mutex::new(None);
pub(super) static TEST_PIXELS: OnceLock<Stats> = OnceLock::new();

pub(super) fn arm_pixels() {
    let guard = live();
    let live = guard.as_ref().expect("live fixture swap chain");
    let mut capture = crate::streamline::lock(&CAPTURE);
    assert!(capture.is_none() && TEST_PIXELS.get().is_none());
    *capture = Some(Capture {
        id: live.id.checked_add(1).unwrap(),
        fence: live.fence.clone(),
        cuts: None,
    });
}

const SLOTS: usize = 6;
pub(super) fn cuts(h: &Host, size: [u32; 2], live: &Live) -> Option<Arc<Cuts>> {
    let mut guard = crate::streamline::lock(&CAPTURE);
    let capture = guard.as_mut()?;
    if capture.id != live.id || capture.fence != live.fence || capture.cuts.is_some() {
        return None;
    }
    let pitch = (size[0] as usize * 4).next_multiple_of(256);
    let stride = pitch.checked_mul(size[1] as usize)?.next_multiple_of(512);
    let len = stride.checked_mul(SLOTS)?;
    if len > 64 << 20 {
        return None;
    }
    let cuts = Arc::new(Cuts {
        size,
        dst: h.read_back_buffer(len as u64)?,
        stride,
        pitch,
        prior: live.serial,
        mask: Default::default(),
    });
    capture.cuts = Some(cuts.clone());
    Some(cuts)
}

pub(in crate::streamline::fsr) fn presented(live: &Live, confirmed: bool) {
    let mut guard = crate::streamline::lock(&CAPTURE);
    let Some(capture) = guard.as_ref() else { return };
    if !confirmed || capture.id != live.id || capture.fence != live.fence {
        return;
    }
    let Some(cuts) = &capture.cuts else { return };
    // All six copies were recorded for this ID, and submit_pins signalled
    // after both lists. Wait on *that* signal, not host-list completion.
    if cuts.mask.load(Acquire) == 15
        && live.serial > cuts.prior
        && live.waited(live.serial)
        && let Some(stats) = cuts.measure()
    {
        TEST_PIXELS.set(stats).expect("only one fixture readback");
        *guard = None;
    }
}

// If configure or Present failed, keep the destination alive through drain
// without publishing stats for the unconfirmed frame.
pub(in crate::streamline::fsr) fn drained(fence: &ID3D12Fence) {
    let mut guard = crate::streamline::lock(&CAPTURE);
    if guard.as_ref().is_some_and(|c| c.fence == *fence) {
        *guard = None;
    }
}

pub(super) struct Cuts {
    size: [u32; 2],
    dst: ID3D12Resource,
    stride: usize,
    pitch: usize,
    prior: u64,
    mask: std::sync::atomic::AtomicU8,
}
impl Cuts {
    fn copy(
        &self,
        list: &ID3D12GraphicsCommandList,
        r: &ID3D12Resource,
        state: D3D12_RESOURCE_STATES,
        slot: usize,
    ) {
        unsafe {
            let src = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(r),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    SubresourceIndex: 0,
                },
            };
            let to = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&self.dst),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: (slot * self.stride) as u64,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                            Format: FORMAT,
                            Width: self.size[0],
                            Height: self.size[1],
                            Depth: 1,
                            RowPitch: self.pitch as u32,
                        },
                    },
                },
            };
            let from = D3D12_RESOURCE_STATE_COPY_SOURCE;
            list.ResourceBarrier(&[transition(r, state, from)]);
            list.CopyTextureRegion(&to, 0, 0, 0, &src, None);
            list.ResourceBarrier(&[transition(r, from, state)]);
        }
    }
    pub(super) fn title_ui(&self, l: &ID3D12GraphicsCommandList, r: &ID3D12Resource) {
        self.copy(l, r, DEST, 5);
        self.mask.fetch_or(8, Release);
    }
    pub(super) fn base(
        &self,
        l: &ID3D12GraphicsCommandList,
        scene: &ID3D12Resource,
        ui: &ID3D12Resource,
        base: &ID3D12Resource,
    ) {
        self.copy(l, scene, READ, 0);
        self.copy(l, ui, PIXEL, 1);
        self.copy(l, base, DEST, 2);
        self.mask.fetch_or(1, Release);
    }
    pub(super) fn mid(&self, l: &ID3D12GraphicsCommandList, r: &ID3D12Resource) {
        self.copy(l, r, UAV, 3);
        self.mask.fetch_or(2, Release);
    }
    pub(super) fn extra(&self, l: &ID3D12GraphicsCommandList, r: &ID3D12Resource) {
        self.copy(l, r, UAV, 4);
        self.mask.fetch_or(4, Release);
    }
    fn measure(&self) -> Option<Stats> {
        let mut p = std::ptr::null_mut();
        unsafe {
            self.dst.Map(
                0,
                Some(&D3D12_RANGE {
                    Begin: 0,
                    End: self.stride * SLOTS,
                }),
                Some(&mut p),
            )
        }
        .ok()?;
        if p.is_null() {
            unsafe { self.dst.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 })) };
            return None;
        }
        let mut s = Stats::default();
        for y in 0..self.size[1] as usize {
            for x in 0..self.size[0] as usize {
                let at = y * self.pitch + x * 4;
                let px = |slot: usize| unsafe {
                    p.cast::<[u8; 4]>()
                        .byte_add(slot * self.stride + at)
                        .read_unaligned()
                };
                let [a, u, b, m, g, title] = [0, 1, 2, 3, 4, 5].map(px);
                s.title_zero += u32::from(title == [0; 4]);
                s.title_opaque += u32::from(title[3] == 255);
                s.title_partial += u32::from(title[3] > 0 && title[3] < 255);
                s.ink_changed += u32::from(title != u);
                let expect = |bg: [u8; 4]| {
                    std::array::from_fn::<_, 4, _>(|i| {
                        if i == 3 {
                            255
                        } else {
                            (u[i] as u32 + (bg[i] as u32 * (255 - u[3] as u32) + 127) / 255)
                                .min(255) as u8
                        }
                    })
                };
                let err = |a: [u8; 4], b: [u8; 4]| {
                    a.into_iter()
                        .zip(b)
                        .map(|(a, b)| a.abs_diff(b))
                        .max()
                        .unwrap()
                };
                let ca = expect(a);
                let cm = expect(m);
                let eb = err(ca, b);
                let eg = err(cm, g);
                s.pixels += 1;
                s.base_bad += u32::from(eb > 2);
                s.extra_bad += u32::from(eg > 2);
                s.max_base = s.max_base.max(eb);
                s.max_extra = s.max_extra.max(eg);
                if u[3] > 0 && u[3] < 255 {
                    s.translucent += 1;
                    if err(cm, ca) > 4 {
                        s.decisive += 1;
                        s.midpoint += u32::from(eg <= 2);
                        s.current += u32::from(err(ca, g) <= 2);
                    }
                }
            }
        }
        unsafe { self.dst.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 })) };
        Some(s)
    }
}

#[derive(Debug, Default)]
pub(super) struct Stats {
    pub pixels: u32,
    pub translucent: u32,
    pub title_zero: u32,
    pub title_opaque: u32,
    pub title_partial: u32,
    pub ink_changed: u32,
    pub decisive: u32,
    pub midpoint: u32,
    pub current: u32,
    pub base_bad: u32,
    pub extra_bad: u32,
    pub max_base: u8,
    pub max_extra: u8,
}
