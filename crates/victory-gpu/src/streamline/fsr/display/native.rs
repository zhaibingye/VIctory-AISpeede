//! Synthetic moving geometry. This drives the ordinary host and FSR callback;
//! it does not replace ffxConfigure, ffxDispatch or the present callback.
use super::*;
use crate::streamline as sl;
use windows::Win32::Foundation::RECT;

mod base_pixels;
pub(in crate::streamline) use base_pixels::Validation;
pub(crate) use base_pixels::observe_base;

const W: usize = 768;
const H: usize = 432;
const READ: u32 = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE.0 as u32;
const X: [i32; 8] = [144, 144, 156, 168, 180, 192, 204, 216];
const GLASS: RECT = RECT {
    left: 120,
    top: 220,
    right: 444,
    bottom: 228,
};
const HUD: RECT = RECT {
    left: 198,
    top: 198,
    right: 246,
    bottom: 216,
};

struct Scene {
    base: ID3D12Resource,
    scaled: Option<ID3D12Resource>,
    hud: ID3D12Resource,
    depth: ID3D12Resource,
    mv: ID3D12Resource,
    rtv: [D3D12_CPU_DESCRIPTOR_HANDLE; 3],
    dsv: D3D12_CPU_DESCRIPTOR_HANDLE,
}
impl Scene {
    fn new(host: &Host, hud_format: DXGI_FORMAT, dlss: bool) -> Self {
        let tex =
            |size, fmt, flags, state| sl::texture(&host.device, size, fmt, flags, state).unwrap();
        let display = [W as u32, H as u32];
        let render = sl::Mode::Quality.render_size(display);
        assert_eq!(render, [512, 288]);
        let scaled = dlss.then(|| {
            tex(
                display,
                DXGI_FORMAT_R8G8B8A8_UNORM,
                D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                sl::UNORDERED,
            )
        });
        let base = tex(
            if dlss { render } else { display },
            if dlss {
                DXGI_FORMAT_R16G16B16A16_FLOAT
            } else {
                DXGI_FORMAT_R8G8B8A8_UNORM
            },
            D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            READ,
        );
        let hud = tex(
            display,
            hud_format,
            D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            READ,
        );
        let mv = tex(
            render,
            DXGI_FORMAT_R16G16_FLOAT,
            D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            READ,
        );
        let depth = tex(
            render,
            DXGI_FORMAT_R32G8X24_TYPELESS,
            D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL,
            READ,
        );
        let dsv = host.dsv(
            &depth,
            Some(&D3D12_DEPTH_STENCIL_VIEW_DESC {
                Format: DXGI_FORMAT_D32_FLOAT_S8X24_UINT,
                ViewDimension: D3D12_DSV_DIMENSION_TEXTURE2D,
                ..Default::default()
            }),
        );
        for (r,name) in [(&base,"test scene"),(&hud,"test HUD"),(&mv,"test motion"),(&depth,"test depth")] {
            unsafe { r.SetName(&windows::core::HSTRING::from(name)) }.unwrap();
        }
        let rtv = [&base, &hud, &mv].map(|r| host.rtv(Some(r), None));
        Self {
            base,
            scaled,
            hud,
            depth,
            mv,
            rtv,
            dsv,
        }
    }
    fn record(&self, list: &HostList, i: usize, fresh: bool) {
        let (x, id) = (X[i], i as u64 + 1);
        let dx = x - X[i.saturating_sub(1)];
        let cut = i == 0;
        let area = RECT {
            left: x,
            top: 180,
            right: x + 96,
            bottom: 252,
        };
        let small = RECT {
            left: area.left * 2 / 3,
            top: area.top * 2 / 3,
            right: area.right * 2 / 3,
            bottom: area.bottom * 2 / 3,
        };
        // The host may still be drawing when a fixture assertion fails. Keep
        // the recording's resources with its allocator until this flight lands.
        for r in [&self.base, &self.hud, &self.mv, &self.depth]
            .into_iter()
            .chain(self.scaled.iter())
        {
            list.keep(r);
        }
        let l = &list.list;
        let sr = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
        let changes = [
            (&self.base, D3D12_RESOURCE_STATE_RENDER_TARGET),
            (&self.hud, D3D12_RESOURCE_STATE_RENDER_TARGET),
            (&self.mv, D3D12_RESOURCE_STATE_RENDER_TARGET),
            (&self.depth, D3D12_RESOURCE_STATE_DEPTH_WRITE),
        ];
        // SAFETY: dedicated fixture resources in the same queue order; clear
        // the depth and motion of the moving object at the *render* resolution.
        unsafe {
            l.ResourceBarrier(&changes.map(|(r, s)| transition(r, sr, s)));
            l.ClearRenderTargetView(self.rtv[0], &[0.125, 0.125, 0.5, 1.], None);
            let object = if self.scaled.is_some() { small } else { area };
            l.ClearRenderTargetView(self.rtv[0], &[0.875, 0.75, 0.125, 1.], Some(&[object]));
            l.ClearRenderTargetView(self.rtv[1], &[0.; 4], None);
            // Asymmetric red/blue also detects a swapped BGRA fallback view.
            l.ClearRenderTargetView(self.rtv[1], &[1., 0., 0.25, 1.], Some(&[HUD]));
            l.ClearRenderTargetView(self.rtv[1], &[0., 0.5, 0., 0.5], Some(&[GLASS]));

            l.ClearRenderTargetView(self.rtv[2], &[0.; 4], None);
            l.ClearRenderTargetView(
                self.rtv[2],
                &[if cut { 0. } else { -(dx as f32) * 2. / 3. }, 0., 0., 0.],
                Some(&[small]),
            );
            l.ClearDepthStencilView(self.dsv, D3D12_CLEAR_FLAG_DEPTH, 0.125, 0, None);
            l.ClearDepthStencilView(self.dsv, D3D12_CLEAR_FLAG_DEPTH, 0.875, 0, Some(&[small]));
            l.ResourceBarrier(&changes.map(|(r, s)| transition(r, s, sr)));
        }
        let camera = sl::plan::Camera {
            jitter: [0.; 2],
            motion_scale: [1.; 2],
            render: [512, 288],
            output: [W as u32, H as u32],
            near: 10000.,
            far: 0.15,
            fov_y: 0.9,
            reset: cut,
            flags: sl::plan::FFX_DEPTH_INVERTED | sl::plan::FFX_AUTO_EXPOSURE,
        };
        if let Some(out) = &self.scaled {
            let mut tex: sl::Textures = Default::default();
            for (slot, r, st) in [
                (sl::COLOUR, &self.base, READ),
                (sl::DEPTH, &self.depth, READ),
                (sl::MOTION, &self.mv, READ),
                (sl::OUTPUT, out, sl::UNORDERED),
            ] {
                tex[slot] = Some((r.clone(), st));
            }
            let recorded =
                sl::record(l.as_raw(), &tex, &camera, 1., id).expect("real local DLSS evaluation");
            assert_eq!(sl::plan::sl_mode_name(recorded.mode), "quality");
        }
        if fresh {
            list.mark_upscale(sl::Noted {
                id,
                depth: sl::Source::Fixed(self.depth.clone(), READ),
                motion: sl::Source::Fixed(self.mv.clone(), READ),
                camera,
                frame_ms: 16.7,
                meters: 1.,
            });
        }
    }

    fn present(&self, h: &Host, i: usize, dual: bool, fresh: bool) {
        submit_recording(h, |l| self.record(l, i, fresh));
        let (base, state) = self
            .scaled
            .as_ref()
            .map_or((&self.base, READ), |s| (s, sl::UNORDERED));
        assert!(
            h.present_planes(base, state, dual.then_some((&self.hud, READ)), i as u64 + 1)
                .is_some(),
            "base Present did not return S_OK on frame {}",
            i + 1
        );
    }
}

// Use the real host submission frontier (including its note publication), not a
// CPU wait for each synthetic draw. The relay owns each detached recording.
pub(in crate::streamline) fn submit_recording(h: &Host, record: impl FnOnce(&HostList)) {
    use crate::{
        list,
        object::{IUNKNOWN, S_OK, This, slot},
    };
    assert!(
        crate::host::late_free_present(),
        "use VICTORY_RELAY=2 for nonblocking fixture submissions"
    );
    let null = std::ptr::null();
    let (mut allocator, mut cmd) = (null, null);
    assert_eq!(
        list::create_allocator(null, 0, &IUNKNOWN, &mut allocator),
        S_OK
    );
    assert_eq!(
        list::create_list(null, 0, 0, allocator, null, &IUNKNOWN, &mut cmd),
        S_OK
    );
    let l = list::host_list(cmd).expect("native recording");
    record(l);
    l.close();
    let (owned, order) = list::detach(&[cmd]);
    assert_eq!(order, [0]);
    h.execute_late(owned, order, Some(0));
    for p in [cmd, allocator] {
        assert_eq!(slot::<extern "system" fn(This) -> u32>(p, 0x10)(p), 0);
    }
}

// Only a successful generation dispatch updates last_samples. Couple it to the
// SDK ID actually confirmed by S_OK to distinguish a sampled pair from ordinary
// interpolation with a null HUD-less color (also a valid configuration).
pub(in crate::streamline) fn assert_generation(
    id: u64,
    sampled: bool,
    hud: Option<&ID3D12Resource>,
) {
    assert_eq!(shown_per_frame(), Some(2), "confirmed generation for {id}");
    assert_eq!(
        sl::lock(&TEST_HUD_CONFIG).take(),
        Some((id, hud.map_or(0, |r| r.as_raw() as usize))),
        "SDK HUD-less color for {id}"
    );
    let guard = live();
    let live = guard.as_ref().unwrap();
    assert_eq!(live.id, id);
    let g = live.generator.as_ref().unwrap();
    assert_eq!(
        g.callback.last_samples.load(Acquire),
        if sampled { 2 } else { 1 },
        "callback's successful interpolation source on {id}"
    );
}

#[test]
#[ignore = "signed local AMD SDK, D3D12 debug layer and an isolated visible window"]
fn signed_proxy_preserves_the_base_across_generation_fallbacks() {
    assert!(init(&sl::fidelityfx_dir().unwrap()));
    sl::CHECKING.store(true, Release);
    sl::set_framegen(2);
    let h = crate::host::host().unwrap();
    let validation = Validation::listen(h);
    let rgba = Scene::new(h, FORMAT, false);
    // Legal ordinary composition, but the BGRA HUD view cannot use the
    // RGBA8-only sampled pair. Its scene is still a valid SDK HUD-less color.
    let legacy = Scene::new(h, DXGI_FORMAT_B8G8R8A8_UNORM, false);
    let dual = [true, false, true, true, true, true];
    base_pixels::arm();
    for (i, dual) in dual.into_iter().enumerate() {
        let scene = if i == 4 { &legacy } else { &rgba };
        // Frame 3 renders new pixels with no submitted camera note. Frame 4
        // has a fresh note but FG was turned off on the already live proxy.
        sl::set_framegen(if i == 3 { 0 } else { 2 });
        scene.present(h, i, dual, i != 2);
        assert!(
            live_swap_chain(),
            "unexpected native-chain substitution on frame {}",
            i + 1
        );
        assert!(
            sl::lock(&sl::SUBMITTED).is_none(),
            "unused camera escaped frame {}",
            i + 1
        );
        match i {
            0 | 5 => assert_generation(i as u64 + 1, true, None),
            1 => assert_generation(2, false, None),
            2 | 3 => {
                assert_eq!(
                    shown_per_frame(),
                    None,
                    "unexpected extra on frame {}",
                    i + 1
                );
                assert_eq!(
                    sl::lock(&TEST_HUD_CONFIG).take(),
                    None,
                    "unexpected enabled configuration"
                );
            }
            4 => assert_generation(5, false, Some(&legacy.base)),
            _ => unreachable!(),
        }
    }
    assert!(h.drop_presenter());
    assert!(!live_swap_chain());
    base_pixels::check(h, &dual);
    validation.finish(h);
}

#[test]
#[ignore = "native DXGI, D3D12 debug layer and an isolated visible window; no SDK required"]
fn default_dxgi_presents_the_complete_base_and_ui() {
    let asked = sl::Asked::from_env().unwrap();
    assert!(
        !asked.any(),
        "run with default (no SDK features requested) settings"
    );
    assert_eq!(sl::init(&asked), sl::Available::default());
    let h = crate::host::host().unwrap();
    let validation = Validation::listen(h);
    let scene = Scene::new(h, FORMAT, false);
    let dual = [true, false, true];
    base_pixels::arm();
    for (i, dual) in dual.into_iter().enumerate() {
        scene.present(h, i, dual, false);
        assert!(
            !loaded() && sl::SL.get().is_none(),
            "native path loaded an SDK"
        );
        assert!(!live_swap_chain() && !sl::SWAP_CHAIN_PROXIED.load(Acquire));
        assert_eq!(sl::shown_per_frame(), 1);
    }
    eprintln!("no-FG: before drop_presenter");
    assert!(h.drop_presenter());
    eprintln!("no-FG: presenter retired; checking base");
    base_pixels::check(h, &dual);
    validation.finish(h);
}

#[test]
#[ignore = "signed local SDK and D3D12 debug layer; isolated process"]
fn actual_generation_uses_the_sampled_layers() {
    let asked = sl::Asked::from_env().unwrap();
    if asked.dlss {
        assert!(sl::load_and_init(&asked, false).unwrap().dlss);
    }
    assert!(init(&sl::fidelityfx_dir().unwrap()));
    sl::CHECKING.store(true, Release);
    sl::set_framegen(2);
    let h = crate::host::host().unwrap();
    let validation = Validation::listen(h);
    let scene = Scene::new(h, FORMAT, asked.dlss);
    // Keep the measured geometry on frame 5. The study waits only for its
    // own six readbacks, on the last frame of this fixture.
    for i in 0..=4 {
        if i == 4 {
            study::arm_pixels();
        }
        scene.present(h, i, true, true);
        assert_generation(i as u64 + 1, true, None);
    }
    assert!(h.drop_presenter());
    let r = study::TEST_PIXELS
        .get()
        .expect("completed pixels from actual FSR generation");
    eprintln!("actual path DLSS={} {r:?}", asked.dlss);
    assert_eq!(r.pixels as usize, W * H);
    assert_eq!(r.title_partial, 2592);
    assert!(r.title_zero > 0 && r.title_opaque > 0);
    assert!(r.decisive >= 16 && r.midpoint == r.decisive && r.current == 0);
    assert_eq!((r.base_bad, r.extra_bad), (0, 0));
    if asked.dlss {
        assert!(!sl::FSR_TEST_MISSED_PRESENT.load(Relaxed));
        assert_eq!(unsafe { (sl::SL.get().unwrap().shutdown)() }, 0);
    }
    validation.finish(h);
}
