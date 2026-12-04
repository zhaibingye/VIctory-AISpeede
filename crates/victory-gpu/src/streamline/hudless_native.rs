//! A late recording and a repeated submission can both overwrite the native
//! ring. Check the color of the actual consumer resource, not just the IDs.
use super::*;
use crate::host::{Host, HostList, transition};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM;

fn solid(host: &Host, size: [u32; 2], rgba: [f32; 4]) -> ID3D12Resource {
    let rt = D3D12_RESOURCE_STATE_RENDER_TARGET;
    let source = texture(
        &host.device,
        size,
        DXGI_FORMAT_R8G8B8A8_UNORM,
        D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        rt.0 as u32,
    )
    .unwrap();
    let list = host.new_list().unwrap();
    // SAFETY: matching RTV and states; we wait for this list before dropping the heap.
    unsafe {
        let heap: ID3D12DescriptorHeap = host
            .device
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                NumDescriptors: 1,
                ..Default::default()
            })
            .unwrap();
        let rtv = heap.GetCPUDescriptorHandleForHeapStart();
        host.device.CreateRenderTargetView(&source, None, rtv);
        list.list.ClearRenderTargetView(rtv, &rgba, None);
        list.list
            .ResourceBarrier(&[transition(&source, rt, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
        list.close();
        host.execute_sync_internal(&list);
    }
    source
}

fn record(host: &Host, target: &ID3D12Resource) -> (HostList, ID3D12Resource) {
    let list = host.new_list().unwrap();
    assert!(record_hudless(&list, target, || {})); // solid() left it in COPY_SOURCE
    list.close();
    let copy = lock(&HUD_TEXTURES).as_ref().unwrap().textures
        [(HUD_NEXT_ID.load(Relaxed) % 2) as usize]
        .clone();
    (list, copy)
}

fn color(host: &Host, copy: &ID3D12Resource) -> [u8; 4] {
    let list = host.new_list().unwrap();
    let (dst, src) = (
        D3D12_RESOURCE_STATE_COPY_DEST,
        D3D12_RESOURCE_STATE_COPY_SOURCE,
    );
    // SAFETY: this synthetic round is serial; restore the ring texture to its
    // production state and confirm the real readback list's fence before Map.
    unsafe {
        list.list.ResourceBarrier(&[transition(copy, dst, src)]);
        let (back, f) = crate::capture::read_back(&host.device, &list.list, copy).unwrap();
        list.list.ResourceBarrier(&[transition(copy, src, dst)]);
        list.close();
        host.execute_sync_internal(&list);
        let mut p = std::ptr::null_mut();
        let start = f.Offset as usize;
        let pitch = f.Footprint.RowPitch as usize;
        back.Map(
            0,
            Some(&D3D12_RANGE {
                Begin: start,
                End: start + 3 * pitch + 16,
            }),
            Some(&mut p),
        )
        .unwrap();
        let first = p.cast::<u8>().add(start).cast::<[u8; 4]>().read();
        for y in 0..4 {
            for x in 0..4 {
                assert_eq!(
                    p.cast::<u8>()
                        .add(start + y * pitch + x * 4)
                        .cast::<[u8; 4]>()
                        .read(),
                    first
                );
            }
        }
        back.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
        first
    }
}

#[test]
#[ignore = "isolated native Direct queue; mutates the process-wide HUD capture ring"]
fn original_copy_follows_the_submitted_recording() {
    let host = crate::host::host().expect("D3D12 host");
    let a = solid(host, [4, 4], [1., 0., 0., 1.]);
    let b = solid(host, [4, 4], [0., 0., 1., 1.]);
    let (red, blue) = ([255, 0, 0, 255], [0, 0, 255, 255]);
    let select = |target| hudless_for(target).map(|img| color(host, &img));
    let mut results = Vec::new();
    // Both lists write the same physical ring resource. In the second arm,
    // A actually ran once, and its first presentation consumed that tag.
    for replay in [false, true] {
        discard_fg_inputs();
        let (old, slot) = record(host, &a);
        if replay {
            host.execute_sync_internal(&old);
            assert_eq!(select(&a), Some(red));
        }
        let gap = if replay { 1 } else { 17 };
        for _ in 0..gap {
            drop(record(host, &a));
        } // abandoned, never executed
        let (recent, shared) = record(host, &b);
        assert_eq!(slot, shared);
        host.execute(&[&recent, &old]);
        assert_eq!(color(host, &slot), red);
        let result = (select(&b), select(&a));
        eprintln!("{replay:?} replay, abandoned={gap}: physical red; B/A selection {result:?}");
        results.push(result);
    }
    // Reset of a closed, never-submitted A removes its native copy as well
    // as its receipt. B is again the last writer when both lists run.
    discard_fg_inputs();
    let (old, slot) = record(host, &a);
    drop(record(host, &a));
    let (recent, shared) = record(host, &b);
    assert_eq!(slot, shared);
    old.reset();
    old.close();
    host.execute(&[&recent, &old]);
    assert_eq!(color(host, &slot), blue);
    assert_eq!((select(&a), select(&b)), (None, Some(blue)));
    assert!(unsafe { host.device.GetDeviceRemovedReason() }.is_ok());
    assert!(host.log_messages().is_none(), "D3D12 validation");
    assert_eq!(results, [(None, Some(red)); 2]);
}

// No title data or SR replacement: supply the same synthetic submitted camera
// contract as the existing signed-proxy test. This tests handoff, not FG quality.
#[test]
#[ignore = "isolated window and signed AMD frame-generation runtime required"]
fn signed_proxy_accepts_only_the_current_hudless_owner() {
    use fsr::display::native::{Validation, assert_generation, submit_recording};
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT_R16G16_FLOAT, DXGI_FORMAT_R32G8X24_TYPELESS,
    };
    assert!(fsr::init(&fidelityfx_dir().unwrap()));
    CHECKING.store(true, Release);
    set_framegen(2);
    let host = crate::host::host().unwrap();
    let validation = Validation::listen(host);
    let output = [640, 360];
    let a = solid(host, output, [1., 0., 0., 1.]);
    let b = solid(host, output, [0., 0., 1., 1.]);
    let render = Mode::Quality.render_size(output);
    let depth = texture(
        &host.device,
        render,
        DXGI_FORMAT_R32G8X24_TYPELESS,
        D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL,
        SHADER_READ,
    )
    .unwrap();
    let mv = texture(
        &host.device,
        render,
        DXGI_FORMAT_R16G16_FLOAT,
        D3D12_RESOURCE_FLAG_NONE,
        SHADER_READ,
    )
    .unwrap();
    let camera = plan::Camera {
        jitter: [0.; 2],
        motion_scale: render.map(|n| n as f32),
        render,
        output,
        near: 1000.,
        far: 0.1,
        fov_y: 1.,
        reset: false,
        flags: plan::FFX_DEPTH_INVERTED | plan::FFX_AUTO_EXPOSURE,
    };
    let (old, slot) = record(host, &a);
    for _ in 0..17 {
        drop(record(host, &a));
    }
    let (recent, shared) = record(host, &b);
    assert_eq!(slot, shared);
    let present = |frame,
                   base: &ID3D12Resource,
                   overlay: Option<&ID3D12Resource>,
                   sampled,
                   accepted_hud: Option<&ID3D12Resource>| {
        submit_recording(host, |list| {
            list.mark_upscale(Noted {
                id: frame,
                depth: Source::Fixed(depth.clone(), SHADER_READ),
                motion: Source::Fixed(mv.clone(), SHADER_READ),
                camera,
                frame_ms: 16.7,
                meters: 1.,
            })
        });
        let state = D3D12_RESOURCE_STATE_COPY_SOURCE.0 as u32;
        let overlay = overlay.map(|r| (r, state));
        assert!(
            host.present_planes(base, state, overlay, frame).is_some(),
            "base Present {frame}"
        );
        assert_generation(frame, sampled, accepted_hud);
    };
    host.execute(&[&recent, &old]);
    assert_eq!(color(host, &slot), [255, 0, 0, 255]);
    present(1, &b, None, false, None); // never interpolate B with A's image
    host.execute_sync_internal(&recent);
    assert_eq!(color(host, &slot), [0, 0, 255, 255]);
    present(2, &b, None, false, Some(&slot)); // repeated copy of B really ran
    host.execute(&[&recent, &old]);
    assert_eq!(color(host, &slot), [255, 0, 0, 255]);
    present(3, &a, None, false, Some(&slot));
    host.execute_sync_internal(&old);
    assert!(
        lock(&HUD_SUBMITTED)
            .iter()
            .any(|receipt| receipt.target == a && receipt.texture == slot)
    );
    // solid() made two distinct RGBA8_UNORM inputs. Legacy dual-plane FG
    // would configure B as hudless_color; the sampled callback uses neither
    // B nor the pending ring copy there. Check its actual dispatch mode too.
    assert_eq!(
        [&a, &b].map(|r| unsafe { r.GetDesc() }.Format),
        [DXGI_FORMAT_R8G8B8A8_UNORM; 2]
    );
    present(4, &b, Some(&a), true, None);
    assert!(
        lock(&HUD_SUBMITTED).is_empty(),
        "dual-plane present did not retire A's receipt"
    );
    // Same null HUD color, different dispatch: A must now use the ordinary
    // single-plane input, with neither the ring tag nor frame 4's sampled UI.
    present(5, &a, None, false, None);
    assert!(host.drop_presenter());
    assert!(!fsr::live_swap_chain());
    validation.finish(host);
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter1, IDXGIFactory4,
    };
    // SAFETY: identify the adapter of this actual present device.
    let adapter = unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).unwrap();
        let a: IDXGIAdapter1 = factory
            .EnumAdapterByLuid(host.device.GetAdapterLuid())
            .unwrap();
        a.GetDesc1().unwrap()
    };
    eprintln!(
        "signed FSR3: adapter={} pid={}, five confirmed dispatches; dual sampled pair, then single with no HUD input",
        String::from_utf16_lossy(&adapter.Description).trim_end_matches('\0'),
        std::process::id()
    );
}
