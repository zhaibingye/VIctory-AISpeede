//! Opt-in, no-title integration test. The only fake API is the guest DLL: its dispatch
//! is a tripwire. All resource copies, the replacement pass, readback and FG are real.
use super::*;
use std::mem::ManuallyDrop;
use std::time::{Duration, Instant};
use victory_gpu::device;
use windows::Win32::Graphics::{Direct3D12::*, Dxgi::Common::*};
use windows::core::Interface;

const IN: [u32; 2] = [320, 192];
const OUT: [u32; 2] = [640, 384];
const SWATCHES: [[u8; 4]; 4] = [
    [224, 16, 16, 255],
    [16, 224, 16, 255],
    [16, 16, 224, 255],
    [224, 224, 16, 255],
];

fn quadrant(x: u32, y: u32, [w, h]: [u32; 2]) -> usize {
    usize::from(x >= w / 2) + 2 * usize::from(y >= h / 2)
}

static REAL_DISPATCH: OnceLock<Call> = OnceLock::new();
static SDK_CALLS: AtomicUsize = AtomicUsize::new(0);
static GUEST_CALLS: AtomicUsize = AtomicUsize::new(0);
static GUEST_HANDLE: u8 = 0;

unsafe extern "C" fn count_sdk(ctx: *mut *mut c_void, desc: *mut Header) -> u32 {
    SDK_CALLS.fetch_add(1, Relaxed);
    // SAFETY: tail call to the verified module, with exactly its original ABI.
    unsafe { REAL_DISPATCH.get().unwrap()(ctx, desc) }
}
unsafe extern "C" fn guest_create(ctx: *mut *mut c_void, _: *mut Header, _: *const c_void) -> u32 {
    unsafe { ctx.write((&raw const GUEST_HANDLE).cast_mut().cast()) };
    OK
}
unsafe extern "C" fn guest_dispatch(_: *mut *mut c_void, _: *mut Header) -> u32 {
    GUEST_CALLS.fetch_add(1, Relaxed);
    PARAMETER
}
unsafe extern "C" fn guest_destroy(ctx: *mut *mut c_void, _: *const c_void) -> u32 {
    unsafe { ctx.write(null_mut()) };
    OK
}

/// Base device/list/queue interfaces: the PC-compatible prefix of the actual Xbox wrappers.
/// No native test objects passed off as guest resources or test-only command-list hooks.
fn title_device() -> ID3D12Device {
    let mut d = null();
    assert_eq!(
        device::create(null(), &device::CHECKED_VERSION, &device::IID, &mut d),
        0
    );
    unsafe { ID3D12Device::from_raw(d.cast_mut().cast()) }
}

fn resource(
    device: &ID3D12Device,
    size: [u32; 2],
    format: DXGI_FORMAT,
    uav: bool,
) -> ID3D12Resource {
    let buffer = format == DXGI_FORMAT_UNKNOWN;
    let desc = D3D12_RESOURCE_DESC {
        Dimension: if buffer {
            D3D12_RESOURCE_DIMENSION_BUFFER
        } else {
            D3D12_RESOURCE_DIMENSION_TEXTURE2D
        },
        Width: size[0].into(),
        Height: size[1],
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: if buffer {
            D3D12_TEXTURE_LAYOUT_ROW_MAJOR
        } else {
            D3D12_TEXTURE_LAYOUT_UNKNOWN
        },
        Flags: if uav {
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS
        } else if format == DXGI_FORMAT_D32_FLOAT {
            D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL
        } else {
            D3D12_RESOURCE_FLAG_NONE
        },
        ..Default::default()
    };
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_DEFAULT,
        CreationNodeMask: 1,
        VisibleNodeMask: 1,
        ..Default::default()
    };
    let mut r = None;
    unsafe {
        device
            .CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut r,
            )
            .unwrap()
    };
    r.unwrap()
}

fn copy_rows(
    list: &ID3D12GraphicsCommandList,
    buffer: &ID3D12Resource,
    texture: &ID3D12Resource,
    upload: bool,
) {
    // All fixture formats are 4 bytes/texel; both widths give aligned D3D12 row pitches.
    let desc = unsafe { texture.GetDesc() };
    let pitch = 4 * desc.Width as u32;
    assert_eq!(pitch % D3D12_TEXTURE_DATA_PITCH_ALIGNMENT, 0);
    let mut tex = D3D12_TEXTURE_COPY_LOCATION {
        pResource: ManuallyDrop::new(Some(texture.clone())),
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: Default::default(),
    };
    let mut rows = D3D12_TEXTURE_COPY_LOCATION {
        pResource: ManuallyDrop::new(Some(buffer.clone())),
        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                Offset: 0,
                Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                    Format: desc.Format,
                    Width: desc.Width as u32,
                    Height: desc.Height,
                    Depth: 1,
                    RowPitch: pitch,
                },
            },
        },
    };
    // SAFETY: matching footprints and subresources. The caller retains both resources through its fence.
    unsafe {
        let (dst, src) = if upload { (&tex, &rows) } else { (&rows, &tex) };
        list.CopyTextureRegion(dst, 0, 0, 0, src, None);
        ManuallyDrop::drop(&mut rows.pResource);
        ManuallyDrop::drop(&mut tex.pResource);
    }
}

/// Read/write a guest buffer's unified memory only before submission or after its queue fence.
fn mapped<T>(buffer: &ID3D12Resource, f: impl FnOnce(&mut [u8]) -> T) -> T {
    unsafe {
        let bytes = buffer.GetDesc().Width as usize;
        let mut p = null_mut();
        buffer.Map(0, None, Some(&mut p)).unwrap();
        assert!(!p.is_null());
        let result = f(std::slice::from_raw_parts_mut(p.cast(), bytes));
        buffer.Unmap(0, None);
        result
    }
}

fn fence(queue: &ID3D12CommandQueue, f: &ID3D12Fence, n: u64) {
    unsafe { queue.Signal(f, n).unwrap() };
    let start = Instant::now();
    loop {
        match unsafe { f.GetCompletedValue() } {
            u64::MAX => panic!("removed device"),
            v if v == n => break,
            _ => {}
        }
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "queue fence {n} did not complete"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn submit(queue: &ID3D12CommandQueue, list: &ID3D12GraphicsCommandList) {
    unsafe {
        list.Close().unwrap();
        queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
    }
}

fn present(queue: &ID3D12CommandQueue, output: &ID3D12Resource) {
    // PresentX, single-plane ABI on the base (not ID3D12Device11) guest queue.
    #[repr(C)]
    struct Plane {
        token: u64,
        count: u32,
        resources: *const *mut c_void,
    }
    type Present = unsafe extern "system" fn(*mut c_void, u32, *const Plane, *const c_void) -> i32;
    let r = output.as_raw();
    let p = Plane {
        token: 0,
        count: 1,
        resources: &r,
    };
    unsafe {
        let table = *queue.as_raw().cast::<*const *const ()>();
        let call: Present = std::mem::transmute(*table.add(30));
        assert_eq!(call(queue.as_raw(), 1, &p, null()), 0);
    }
}

fn run(fg: bool) {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
                "warn,victory_gpu::streamline=info,victory_hle::modules::fidelityfx=info".into()
            }),
        )
        .init();
    let dir = std::env::var_os("VICTORY_FIDELITYFX_DIR")
        .expect("set VICTORY_FIDELITYFX_DIR to the signed SDK 2.4.0 DX12 DLL folder");
    if fg {
        let asked = streamline::Asked::from_env().unwrap();
        assert!(streamline::init(&asked).fsr_framegen);
    }
    // Use the production signature check / host device / provider enumeration. Wrap only
    // the export pointer for counting before publishing the API to the interposed path.
    let mut api = load(Path::new(&dir)).unwrap();
    REAL_DISPATCH.set(api.dispatch).unwrap();
    api.dispatch = count_sdk;
    assert!(API.set(api).is_ok());
    interpose("ffxCreateContext", guest_create as *const () as usize).unwrap();
    interpose("ffxDestroyContext", guest_destroy as *const () as usize).unwrap();
    interpose("ffxDispatch", guest_dispatch as *const () as usize).unwrap();
    let mut ctx = null_mut();
    let mut create = CreateUpscale {
        header: Header::new(CREATE_UPSCALE),
        flags: 0x20,
        max_render: IN,
        max_output: OUT,
        message: 0,
    };
    assert_eq!(ffxCreateContext(&mut ctx, &mut create.header, null()), OK);

    let device = title_device();
    let (queue, alloc, f): (ID3D12CommandQueue, ID3D12CommandAllocator, ID3D12Fence) = unsafe {
        (
            device
                .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default())
                .unwrap(),
            device
                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                .unwrap(),
            device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap(),
        )
    };
    let list = || -> ID3D12GraphicsCommandList {
        unsafe {
            device
                .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None)
                .unwrap()
        }
    };
    let uploads = list();
    let images = [
        DXGI_FORMAT_R8G8B8A8_UNORM,
        DXGI_FORMAT_D32_FLOAT,
        DXGI_FORMAT_R16G16_FLOAT,
        DXGI_FORMAT_R8G8B8A8_UNORM,
    ]
    .into_iter()
    .enumerate()
    .map(|(i, fmt)| {
        let s = if i == 3 { OUT } else { IN };
        let texture = resource(&device, s, fmt, i == 3);
        let staging = resource(&device, [s[0] * s[1] * 4, 1], DXGI_FORMAT_UNKNOWN, false);
        mapped(&staging, |bytes| {
            for (n, p) in bytes.chunks_exact_mut(4).enumerate() {
                let q = quadrant(n as u32 % s[0], n as u32 / s[0], s);
                p.copy_from_slice(&match i {
                    0 => SWATCHES[q],
                    1 => (0.25 + 0.1 * q as f32).to_le_bytes(),
                    2 => [0; 4],             // static scene: zero pixel motion
                    _ => [255, 0, 255, 255], // canary even if the native pass were to write nothing
                });
            }
        });
        copy_rows(&uploads, &staging, &texture, true);
        (texture, staging)
    })
    .collect::<Vec<_>>();
    submit(&queue, &uploads);
    fence(&queue, &f, 1);
    let output = &images[3].0;
    if fg {
        present(&queue, output); // establish the real proxy; not an upscale dispatch
        fence(&queue, &f, 2);
    }
    assert_eq!(
        streamline::sr_smoke_observations(),
        (0, None, fg.then_some(1))
    );

    let pass = list();
    let mut d = super::super::tests::dispatch(OUT);
    d.list = pass.as_raw();
    d.render_size = IN;
    d.motion_scale = [1.0; 2];
    d.jitter = [0.0; 2];
    d.pre_exposure = 1.0;
    d.camera_near = 0.1;
    d.camera_far = 1000.0;
    d.view_space_to_meters_factor = 0.5;
    d.resources.fill(Resource {
        resource: null_mut(),
        description: [0; 8],
        state: 0,
    });
    for (i, &(ref texture, _)) in images.iter().enumerate() {
        let slot = [
            streamline::COLOUR,
            streamline::DEPTH,
            streamline::MOTION,
            streamline::OUTPUT,
        ][i];
        let [w, h] = if i == 3 { OUT } else { IN };
        d.resources[slot] = Resource {
            resource: texture.as_raw(),
            description: [
                2,
                [10, 28, 18, 10][i],
                w,
                h,
                1,
                1,
                0,
                if i == 3 { 2 } else { 0 },
            ],
            state: if i == 3 { 2 } else { 0xc },
        };
    }
    assert_eq!(ffxDispatch(&mut ctx, &mut d.header), OK);
    assert_eq!(ffxDestroyContext(&mut ctx, null()), OK); // recorded work must retain its native context
    assert_eq!(
        streamline::sr_smoke_observations(),
        (u64::from(fg), None, fg.then_some(1))
    );
    let readback = resource(
        &device,
        [OUT[0] * OUT[1] * 4, 1],
        DXGI_FORMAT_UNKNOWN,
        false,
    );
    copy_rows(&pass, &readback, output, false); // same list, *before* Present or any post-processing
    submit(&queue, &pass);
    fence(&queue, &f, 3);
    mapped(&readback, |bytes| {
        // Match all four plateaux at their *scaled* coordinates, including pixels outside
        // the input extent. Neither a clear nor a low-res subrect copy can satisfy this.
        let [w, h] = OUT;
        assert_eq!(bytes.len(), (w * h * 4) as usize);
        for (i, pixel) in bytes.chunks_exact(4).enumerate() {
            let (x, y) = (i as u32 % w, i as u32 / w);
            // A temporal filter may ring at a colour discontinuity. Do not lock in one shader version.
            if x.abs_diff(w / 2) < 8 || y.abs_diff(h / 2) < 8 {
                continue;
            }
            let expected = SWATCHES[quadrant(x, y, OUT)];
            assert!(
                pixel[..3]
                    .iter()
                    .zip(expected)
                    .all(|(&n, e)| n.abs_diff(e) < 32),
                "({x},{y}): got {pixel:?}, expected {expected:?}"
            );
        }
    });
    assert_eq!(
        SDK_CALLS.load(Relaxed),
        1,
        "one native dispatch already completed before Present"
    );
    assert_eq!(
        streamline::sr_smoke_observations(),
        (
            u64::from(fg),
            fg.then_some(d.view_space_to_meters_factor),
            fg.then_some(1)
        )
    );
    if fg {
        present(&queue, output);
        fence(&queue, &f, 4);
        assert_eq!(
            streamline::sr_smoke_observations(),
            (1, None, Some(2)),
            "no confirmed interpolated present"
        );
        present(&queue, output);
        fence(&queue, &f, 5);
        assert_eq!(
            streamline::sr_smoke_observations(),
            (1, None, Some(1)),
            "stale note reused"
        );
    }
    unsafe { device.GetDeviceRemovedReason().unwrap() };
    assert_eq!(GUEST_CALLS.load(Relaxed), 0);
    assert_eq!(
        SDK_CALLS.load(Relaxed),
        1,
        "replacement, not a second enlargement in Present"
    );
}

#[test]
#[ignore = "Windows hardware + signed SDK 2.4.0 in VICTORY_FIDELITYFX_DIR; FG opens a synthetic window"]
fn pc_sr_replaces_one_guest_pass() {
    const CHILD: &str = "VICTORY_SR_SMOKE_CHILD";
    if let Ok(mode) = std::env::var(CHILD) {
        run(mode == "fg");
        return;
    }
    // Renderer, guest resolver and provider DLLs are process-lifetime state. Do not
    // interfere with other libtests, user settings, or rely on their execution order.
    let qualified = std::any::type_name_of_val(&pc_sr_replaces_one_guest_pass);
    let (_, name) = qualified.split_once("::").unwrap(); // libtest names omit the crate name
    let dir = std::env::var_os("VICTORY_FIDELITYFX_DIR").expect("signed SDK directory required");
    for (mode, enabled) in [("sr", "0"), ("fg", "1")] {
        let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("VICTORY_") {
                cmd.env_remove(key);
            }
        }
        let status = cmd
            .args(["--ignored", "--exact", name, "--nocapture"])
            .env(CHILD, mode)
            .env("VICTORY_FIDELITYFX_DIR", &dir)
            .env("VICTORY_FSR_FRAMEGEN", enabled)
            .env("VICTORY_THIN", enabled)
            .env("VICTORY_LATE_WAIT", if mode == "fg" { "3" } else { "0" })
            .status()
            .unwrap();
        assert!(status.success(), "{mode} child: {status}");
    }
}
