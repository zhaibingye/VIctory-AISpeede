//! Opt-in AMD FidelityFX SDK 2.4.0, DX12 FSR **3.x** frame interpolation.
//! One prepare, at most one generated frame. The proxy and generator must both
//! identify as the pinned FSR3 providers. No SDK work on the ordinary present path.
use std::collections::VecDeque;
use std::ffi::c_void;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::{
    Mutex, MutexGuard, OnceLock,
    atomic::{AtomicBool, AtomicU64, Ordering::*},
};

use windows::Win32::{
    Foundation::{HANDLE, HWND},
    Graphics::{
        Direct3D12::*,
        Dxgi::{Common::*, *},
    },
};
use windows::core::Interface;

#[path = "fsr_abi.rs"]
mod abi;
#[path = "fsr_loader.rs"]
mod loader;
use abi::*;
pub(crate) mod display;
use loader::{Ffx, GENERATOR, PROXY};

static API: OnceLock<Ffx> = OnceLock::new();
static LIVE: Mutex<Option<Live>> = Mutex::new(None);
static PROXY_LIVE: AtomicBool = AtomicBool::new(false);
static LAST_DOUBLE: AtomicBool = AtomicBool::new(false);
static PREPARES: AtomicU64 = AtomicU64::new(0);
static CONFIRMED: AtomicU64 = AtomicU64::new(0);

// Updated only at the present meter boundary; the log and both overlays
// use the same confirmed count. LAST_DOUBLE remains per-frame history for FFX.
static SHOWN_TENTHS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn shown_tenths(frames: f64, extra: u64, elapsed: std::time::Duration) -> u32 {
    if extra == 0 || elapsed.is_zero() { return 0; }
    ((frames + extra as f64) * 10.0 / elapsed.as_secs_f64()).round() as u32
}

pub(super) fn sample_window(frames: f64, elapsed: std::time::Duration) -> (u64, u64) {
    let counts = (PREPARES.swap(0, Relaxed), CONFIRMED.swap(0, Relaxed));
    SHOWN_TENTHS.store(shown_tenths(frames, counts.1, elapsed), Release);
    counts
}

pub(super) fn estimated_shown() -> Option<f64> {
    let n = SHOWN_TENTHS.load(Acquire);
    (n != 0).then_some(f64::from(n) / 10.0)
}

#[test]
fn meter_uses_only_extras_confirmed_in_its_interval() {
    let elapsed = std::time::Duration::from_secs(2);
    assert_eq!(shown_tenths(10., 0, elapsed), 0);
    assert_eq!(shown_tenths(10., 3, elapsed), 65); // 5 rendered FPS, 6.5 estimated shown
    assert_eq!(shown_tenths(10., 10, elapsed), 100);
}

fn live() -> MutexGuard<'static, Option<Live>> {
    LIVE.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn init(dir: &Path) -> bool {
    // Serialize verification/preload/publication. Never adopt an unknown already-loaded DLL.
    static INIT: Mutex<()> = Mutex::new(());
    let _guard = INIT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(api) = API.get() {
        return dir.canonicalize().is_ok_and(|p| p == api.dir);
    }
    match Ffx::load(dir) {
        Ok(api) => {
            let _ = API.set(api);
            tracing::info!("FSR3: verified AMD SDK 2.4.0 runtime loaded");
            true
        }
        Err(reason) => {
            tracing::warn!(folder = %dir.display(), %reason, "无法加载签名的 AMD FidelityFX SDK 2.4.0 插帧组件，沿用普通呈现");
            false
        }
    }
}

pub(crate) fn loaded() -> bool {
    API.get().is_some()
}
pub(crate) fn live_swap_chain() -> bool {
    PROXY_LIVE.load(Acquire)
}
pub(crate) fn shown_per_frame() -> Option<u32> {
    (live_swap_chain() && LAST_DOUBLE.load(Acquire)).then_some(2)
}

#[derive(Copy, Clone, PartialEq, Eq)]
struct Key {
    display: [u32; 2],
    render: [u32; 2],
    format: u32,
    flags: u32,
}
impl Key {
    fn covers(self, new: Self) -> bool {
        self.display == new.display
            && self.format == new.format
            && self.flags == new.flags
            && self.render[0] >= new.render[0]
            && self.render[1] >= new.render[1]
    }
}
struct Callback {
    context: Context,
    armed: Mutex<Option<Armed>>,
    generated: AtomicU64,
    // OF/FI history describes either a complete display surface or captured scene samples.
    last_samples: std::sync::atomic::AtomicU8,
}

// Take the authorization and its images together; a stale callback cannot
// consume another frame's data or turn a sampled frame into ordinary FG.
struct Armed {
    id: u64,
    display: Option<display::Frame>,
}

struct Generator {
    key: Key,
    samples: OnceLock<Option<std::sync::Arc<display::Storage>>>,
    callback: Box<Callback>, // stable until *after* disable + both queue drains
}

struct Live {
    proxy: Context,
    chain: IDXGISwapChain3,
    queue: ID3D12CommandQueue,
    fence: ID3D12Fence,
    serial: u64,
    id: u64,
    last_title_frame: Option<u64>,
    generator: Option<Generator>,
    refused: Option<Key>,
    blocked: bool,
    pending: Vec<super::Source>, // pin backing allocations, including reserved resource tiles
    flight: VecDeque<(u64, Vec<super::Source>)>,
}
// SAFETY: the contexts are used under LIVE by the serialized presenter. Its only
// out-of-lock user is the synchronous non-async generate callback within Present.
// It uses an independent context handle slot and never acquires LIVE.
unsafe impl Send for Live {}

impl Live {
    fn signal(&mut self) -> Option<u64> {
        let value = self.serial.checked_add(1).filter(|&n| n != u64::MAX)?;
        // SAFETY: this fence is private to this proxy's direct queue.
        unsafe { self.queue.Signal(&self.fence, value) }.ok()?;
        self.serial = value;
        Some(value)
    }

    fn waited(&self, value: u64) -> bool {
        // SAFETY: a null event blocks the CPU until the requested value. A removed
        // device returns UINT64_MAX and is NOT a retirement proof.
        unsafe {
            let mut done = self.fence.GetCompletedValue();
            if done < value {
                if self
                    .fence
                    .SetEventOnCompletion(value, HANDLE::default())
                    .is_err()
                {
                    return false;
                }
                done = self.fence.GetCompletedValue();
            }
            done != u64::MAX && done >= value
        }
    }

    // At presented() or, for a failed/occluded Present, at the next before_present().
    // The prepare AND callback command lists have now been issued on this queue
    // (allowAsyncWorkloads=false in the pinned SDK). Do not confuse a COM CPU
    // reference going out of scope or a successful Present with GPU completion.
    fn submit_pins(&mut self) -> bool {
        if !self.pending.is_empty() {
            let Some(value) = self.signal() else {
                return false;
            };
            self.flight
                .push_back((value, std::mem::take(&mut self.pending)));
        }
        let done = unsafe { self.fence.GetCompletedValue() };
        if done == u64::MAX {
            return false;
        }
        while self.flight.front().is_some_and(|(v, _)| *v <= done) {
            self.flight.pop_front();
        }
        // Bound COM pins even on a lagging GPU. Normal path only polls the fence.
        if self.flight.len() >= 4 {
            let value = self.flight[0].0;
            if !self.waited(value) {
                return false;
            }
            self.flight.pop_front();
        }
        true
    }

    fn disarm(&self) {
        LAST_DOUBLE.store(false, Release);
        if let Some(g) = &self.generator {
            super::lock(&g.callback.armed).take();
        }
    }
}

fn destroy(api: &Ffx, ctx: &mut Context) -> bool {
    // SAFETY: successful creation and exclusive ownership; destruction uses the
    // same (default) allocator. Never pass a null context to destroy.
    let code = unsafe { (api.destroy)(ctx, null()) };
    if code != OK {
        tracing::warn!(code, "FSR3 context destruction failed");
    }
    code == OK
}

pub(crate) fn swap_chain(
    factory: &IDXGIFactory2,
    queue: &ID3D12CommandQueue,
    hwnd: HWND,
    desc: &DXGI_SWAP_CHAIN_DESC1,
) -> Option<IDXGISwapChain3> {
    let api = API.get()?;
    let observed = super::fsr_display_factory(factory);
    if super::DLSS_READY.load(Acquire) && observed.is_none() {
        tracing::warn!("FSR3: no display present observer for DLSS SR; using native presentation");
        return None;
    }
    let factory = observed.as_ref().unwrap_or(factory);
    let mut guard = live();
    // Parent already arbitrated the backend, including fallback if a DLSS-G
    // proxy was supported but actually failed to create.
    if guard.is_some() || surface_format(desc.Format) == 0 {
        return None;
    }
    let mut device = None::<ID3D12Device>;
    // SAFETY: a live D3D12 direct queue.
    unsafe { queue.GetDevice(&mut device) }.ok()?;
    let device = device?;
    if !api.offers(&device, PROXY) || !api.offers(&device, GENERATOR) {
        tracing::warn!("FSR3: adapter does not offer both SDK 2.4.0 FSR3 providers");
        return None;
    }
    let fence = unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.ok()?;
    let mut version = Version {
        header: Header::new(CREATE_SWAPCHAIN_VERSION_DX12),
        version: SWAPCHAIN_VERSION,
    };
    let mut select = Override {
        header: Header {
            kind: OVERRIDE_VERSION,
            next: &mut version.header,
        },
        id: PROXY.id,
    };
    let mut made = null_mut();
    let mut desc = *desc;
    let mut create = CreateSwapChainForHwnd {
        header: Header {
            kind: CREATE_SWAPCHAIN_FOR_HWND_DX12,
            next: &mut select.header,
        },
        swap_chain: &mut made,
        hwnd,
        desc: &mut desc,
        fullscreen: null(),
        factory: factory.as_raw(),
        queue: queue.as_raw(),
    };
    let mut proxy = null_mut();
    // SAFETY: descriptors and output slots remain valid through create; factory/queue
    // are live COM interfaces. AMD's provider AddRefs a separate proxy reference.
    let code = unsafe { (api.create)(&mut proxy, &mut create.header, null()) };
    if code != OK {
        tracing::warn!(code, "FSR3 swap chain creation failed");
        return None;
    }
    let chain = (!made.is_null())
        .then(|| unsafe { IDXGISwapChain4::from_raw(made) })
        .and_then(|c| c.cast::<IDXGISwapChain3>().ok());
    if proxy.is_null() {
        return None;
    }
    if chain.is_none() || !api.active(&mut proxy, PROXY) {
        destroy(api, &mut proxy);
        tracing::warn!("FSR3 swap chain did not confirm the expected provider");
        return None;
    }
    let chain = chain?;
    *guard = Some(Live {
        proxy,
        chain: chain.clone(),
        queue: queue.clone(),
        fence,
        serial: 0,
        id: 0,
        last_title_frame: None,
        generator: None,
        refused: None,
        blocked: false,
        pending: Vec::new(),
        flight: VecDeque::new(),
    });
    LAST_DOUBLE.store(false, Release);
    PREPARES.store(0, Relaxed);
    CONFIRMED.store(0, Relaxed);
    SHOWN_TENTHS.store(0, Release);
    PROXY_LIVE.store(true, Release);
    let hudless = super::PLAN.get().map_or_else(
        || !std::env::var("VICTORY_FRAMEGEN_HUDLESS").is_ok_and(|v| v.trim() == "0"),
        |p| p.asked.hudless,
    );
    super::HUDLESS_WANTED.store(hudless, Release);
    tracing::info!(
        fsr_swapchain_provider = "3.1.7",
        "FSR3 interpolation swap chain created and verified"
    );
    Some(chain)
}

fn create_generator(api: &Ffx, device: &ID3D12Device, key: Key) -> Option<Generator> {
    let mut backend = CreateBackend {
        header: Header::new(CREATE_BACKEND_DX12),
        device: device.as_raw(),
    };
    let mut version = Version {
        header: Header {
            kind: CREATE_FRAMEGENERATION_VERSION,
            next: &mut backend.header,
        },
        version: FRAMEGENERATION_VERSION,
    };
    let mut select = Override {
        header: Header {
            kind: OVERRIDE_VERSION,
            next: &mut version.header,
        },
        id: GENERATOR.id,
    };
    let mut create = CreateFrameGeneration {
        header: Header {
            kind: CREATE_FRAMEGENERATION,
            next: &mut select.header,
        },
        flags: key.flags,
        display_size: key.display.into(),
        max_render_size: key.render.into(),
        back_buffer_format: key.format,
    };
    let mut context = null_mut();
    // SAFETY: the descriptors are live and point to the present device.
    let code = unsafe { (api.create)(&mut context, &mut create.header, null()) };
    if code != OK || context.is_null() {
        tracing::warn!(code, "FSR3 generator creation failed");
        return None;
    }
    if !api.active(&mut context, GENERATOR) {
        destroy(api, &mut context);
        tracing::warn!("FSR3 generator did not confirm provider 3.1.6");
        return None;
    }
    tracing::info!(
        fsr_provider = "3.1.6",
        "FSR3 generator created and verified"
    );
    Some(Generator {
        key,
        samples: OnceLock::new(),
        callback: Box::new(Callback {
            context,
            armed: Mutex::new(None),
            generated: AtomicU64::new(0),
            last_samples: Default::default(),
        }),
    })
}

unsafe extern "C" fn generate(params: *mut Generate, user: *mut c_void) -> u32 {
    // SAFETY: the SDK supplies the descriptor; user points to our stable Callback.
    let Some(p) = (unsafe { params.as_mut() }) else {
        return 6;
    };
    let Some(slot) = (unsafe { user.cast::<Callback>().as_ref() }) else {
        p.count = 0;
        return 6;
    };
    if p.header.kind != DISPATCH_GENERATE
        || p.id == 0
        || p.count != 1
        || p.list.is_null()
        || p.outputs[0].resource.is_null()
        || p.color.resource.is_null()
    {
        p.count = 0;
        return 6;
    }
    let Some(armed) = super::lock(&slot.armed).take_if(|armed| armed.id == p.id) else {
        p.count = 0;
        return 6;
    };
    let Some(api) = API.get() else {
        p.count = 0;
        return 1;
    };
    let mut ctx = slot.context;
    // SAFETY: exactly one output, matching prepared/configured frame ID, live provider/command list.
    let frame = armed.display;
    let mode = if frame.is_some() { 2 } else { 1 };
    let reset = p.reset;
    p.reset |= slot.last_samples.load(Acquire) != mode;
    let code = if let Some(frame) = frame {
        frame.dispatch(api, &mut ctx, p)
    } else {
        unsafe { (api.dispatch)(&mut ctx, std::ptr::from_mut(p).cast()) }
    };
    p.reset = reset;
    if code == OK && p.count == 1 {
        slot.last_samples.store(mode, Release);
        slot.generated.store(p.id, Release);
        once!(
            info,
            fsr_generated_id = p.id,
            "FSR3 generation dispatch succeeded"
        );
        OK
    } else {
        // The pinned swapchain checks numGeneratedFrames even on a callback error.
        p.count = 0;
        slot.last_samples.store(0, Release);
        once!(warn, code, "FSR3 generation dispatch failed");
        if code == OK { 1 } else { code }
    }
}

// Successful native configuration only; a fixture checks which optional
// resource was accepted, independently of prepare and Present success.
#[cfg(all(test, feature = "diagnostics"))]
pub(super) static TEST_HUD_CONFIG: Mutex<Option<(u64, usize)>> = Mutex::new(None);

fn configure(api: &Ffx, g: &Generator, live: &Live, on: bool, hudless: Resource) -> bool {
    let size = g.key.display;
    let config = ConfigureFrameGeneration {
        header: Header::new(CONFIGURE_FRAMEGENERATION),
        swap_chain: live.chain.as_raw(),
        present_callback: null(),
        present_callback_user: null_mut(),
        frame_generation_callback: on.then_some(generate),
        frame_generation_callback_user: if on {
            (&raw const *g.callback).cast_mut().cast()
        } else {
            null_mut()
        },
        frame_generation_enabled: on,
        allow_async_workloads: false,
        hudless_color: hudless,
        flags: 0,
        only_present_generated: false,
        generation_rect: Rect {
            left: 0,
            top: 0,
            width: size[0] as i32,
            height: size[1] as i32,
        },
        frame_id: live.id,
    };
    let mut ctx = g.callback.context;
    // SAFETY: the callback owns a stable address until disable/drain; inputs pinned.
    let code = unsafe { (api.configure)(&mut ctx, &config.header) };
    #[cfg(all(test, feature = "diagnostics"))]
    if code == OK && on {
        *super::lock(&TEST_HUD_CONFIG) =
            Some((config.frame_id, config.hudless_color.resource as usize));
    }
    if code != OK {
        once!(warn, code, "FSR3 configuration failed");
    }
    code == OK
}

// False means DO NOT call ResizeBuffers/release the proxy or replace this context.
// Keep all potentially in-flight objects alive if any step cannot prove retirement.
fn retire(api: &Ffx, live: &mut Live) -> bool {
    live.disarm();
    SHOWN_TENTHS.store(0, Release);
    live.blocked = true;
    // Independently fence prior host prepares (including ones whose Present failed),
    // even on an in-place render-size change where host did not call resizing().
    if !live.signal().is_some_and(|v| live.waited(v)) {
        return false;
    }
    if let Some(g) = &live.generator {
        live.id += 1;
        if !configure(api, g, live, false, Resource::NONE) {
            return false;
        }
    }
    let wait = Header::new(DISPATCH_WAIT_FOR_PRESENTS_DX12);
    // SAFETY: the live proxy and SDK's wait-for-presents descriptor, NOT just the host fence.
    if unsafe { (api.dispatch)(&mut live.proxy, &wait) } != OK {
        return false;
    }
    // The provider does not propagate device removal via WAIT_FOR_PRESENTS.
    if !live.signal().is_some_and(|v| live.waited(v)) {
        return false;
    }
    if let Some(g) = &mut live.generator
        && !destroy(api, &mut g.callback.context)
    {
        return false;
    }
    #[cfg(all(test, feature = "diagnostics"))]
    display::study::drained(&live.fence);
    live.generator = None;
    live.refused = None;
    live.pending.clear();
    live.flight.clear();
    live.blocked = false;
    true
}

pub(crate) fn resizing() -> bool {
    let mut guard = live();
    let Some(live) = guard.as_mut() else {
        return true;
    };
    retire(API.get().expect("FSR live with no SDK"), live)
}

pub(crate) fn drop_swap_chain() -> bool {
    let mut guard = live();
    let Some(live) = guard.as_mut() else {
        return true;
    };
    let api = API.get().expect("FSR live with no SDK");
    if !retire(api, live) || !destroy(api, &mut live.proxy) {
        return false;
    }
    PROXY_LIVE.store(false, Release);
    super::HUDLESS_WANTED.store(false, Release);
    *guard = None;
    true
}

fn flags(c: &super::plan::Camera, format: DXGI_FORMAT) -> u32 {
    use super::plan::*;
    let mut flags = if format == DXGI_FORMAT_R16G16B16A16_FLOAT {
        FG_HIGH_DYNAMIC_RANGE
    } else {
        0
    };
    for (src, dst) in [
        (
            FFX_DISPLAY_RESOLUTION_MOTION_VECTORS,
            FG_DISPLAY_RESOLUTION_MV,
        ),
        (
            FFX_MOTION_VECTORS_JITTER_CANCELLATION,
            FG_MV_JITTER_CANCELLATION,
        ),
        (FFX_DEPTH_INVERTED, FG_DEPTH_INVERTED),
        (FFX_DEPTH_INFINITE, FG_DEPTH_INFINITE),
    ] {
        if c.flags & src != 0 {
            flags |= dst;
        }
    }
    flags
}

fn covers(r: Resource, size: [u32; 2]) -> bool {
    r.description.width >= size[0] && r.description.height >= size[1]
}
fn input(r: &(ID3D12Resource, u32)) -> Option<Resource> {
    Resource::texture(&r.0, ffx_state(r.1).unwrap_or(STATE_COMPUTE_READ))
}
fn barrier(list: &ID3D12GraphicsCommandList, r: &(ID3D12Resource, u32), restore: bool) {
    // Not every host texture state (e.g. DEPTH_READ | shader-read) is expressible
    // in FFX. Transition it explicitly and restore the exact original state.
    if ffx_state(r.1).is_none() {
        let (mut a, mut b) = (
            D3D12_RESOURCE_STATES(r.1 as i32),
            D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
        );
        if restore {
            std::mem::swap(&mut a, &mut b);
        }
        unsafe { list.ResourceBarrier(&[crate::host::transition(&r.0, a, b)]) };
    }
}

// FidelityFX's optional view-space scale: zero means unspecified (one meter
// per unit). Keep positive title-supplied scales; reject corrupt values.
fn meter_scale(raw: f32) -> Option<f32> {
    if raw == 0.0 { Some(1.0) } else { (raw.is_finite() && raw > 0.0).then_some(raw) }
}

fn prepare(
    api: &Ffx,
    g: &Generator,
    id: u64,
    recording: &crate::host::HostList,
    inputs: &super::Inputs,
    depth: Resource,
    motion: Resource,
) -> bool {
    let c = inputs.camera;
    let Some(meters) = meter_scale(inputs.meters) else { return false };
    let list = &recording.list;
    let p = PrepareV2 {
        header: Header::new(DISPATCH_PREPARE_V2),
        frame_id: id,
        flags: 0,
        command_list: list.as_raw(),
        render_size: c.render.into(),
        jitter_offset: Floats {
            x: c.jitter[0],
            y: c.jitter[1],
        },
        motion_vector_scale: Floats {
            x: c.motion_scale[0],
            y: c.motion_scale[1],
        },
        frame_time_delta: inputs.frame_ms,
        reset: c.reset,
        camera_near: c.near,
        camera_far: c.far,
        camera_fov_angle_vertical: c.fov_y,
        view_space_to_meters_factor: meters,
        depth,
        motion_vectors: motion,
        camera_position: [0.; 3],
        camera_up: [0., 1., 0.],
        camera_right: [1., 0., 0.],
        camera_forward: [0., 0., 1.],
    };
    // Host-owned depth and motion have the same recording/submission gap as
    // the display planes. Declare the SDK's entry/exit on the actual list.
    // If a plane already declared this allocation, restore its recorded state.
    let entry = |owner: &super::Source, state| match owner {
        super::Source::Host(copy) => recording.transition_copy(copy, state),
        super::Source::Fixed(_, _) => None,
    };
    let previous = [
        entry(&inputs.owners[0], inputs.depth.1),
        entry(&inputs.owners[1], inputs.motion.1),
    ];
    barrier(list, &inputs.depth, false);
    barrier(list, &inputs.motion, false);
    let mut ctx = g.callback.context;
    // SAFETY: inputs pinned, states match this point on the final present list.
    let code = unsafe { (api.dispatch)(&mut ctx, &p.header) };
    barrier(list, &inputs.motion, true);
    barrier(list, &inputs.depth, true);
    for (owner, previous) in inputs.owners.iter().zip(previous).rev() {
        if let (super::Source::Host(copy), Some(state)) = (owner, previous) {
            recording.transition_copy(copy, state);
        }
    }
    if code == OK {
        PREPARES.fetch_add(1, Relaxed);
        once!(info, fsr_prepare_id = id, "FSR3 prepare dispatch succeeded");
    } else {
        once!(warn, code, "FSR3 prepare dispatch failed");
    }
    code == OK
}

/// Called on the final list before close/execute, once per proxy present. This
/// consumes fresh inputs even when the UI switched FG off. No proxy => no work.
pub(crate) fn before_present(
    device: &ID3D12Device,
    chain: &IDXGISwapChain3,
    list: &crate::host::HostList,
    size: [u32; 2],
    format: DXGI_FORMAT,
    base: (&ID3D12Resource, u32),
    two_planes: bool,
    title_frame: u64,
    display: Option<display::Input<'_>>,
) -> Option<display::Frame> {
    if !live_swap_chain() {
        return None;
    }
    let api = API.get()?;
    let mut guard = live();
    let Some(live) = guard
        .as_mut()
        .filter(|s| s.chain.as_raw() == chain.as_raw())
    else {
        return None;
    };
    let previous_ok = LAST_DOUBLE.load(Acquire);
    live.disarm();
    // Some title presents have no base texture and never reach the host. On
    // a sequence gap the submitted note/copy might belong to a skipped frame.
    if live
        .last_title_frame
        .replace(title_frame)
        .is_some_and(|f| f.checked_add(1) != Some(title_frame))
    {
        super::discard_fg_inputs();
    }
    let mut fresh = super::fresh_inputs();
    // No interpolation history across menus, skipped inputs or a failed Present.
    if let Some(ref mut input) = fresh {
        input.camera.reset |= !previous_ok;
    }
    // Take (and discard if unusable) this present's HUD-less copy, never a stale
    // substitute later. A separate scene plane is already HUD-less.
    let hud = if two_planes {
        super::lock(&super::HUD_SUBMITTED).clear();
        Some((base.0.clone(), base.1))
    } else if super::hudless_wanted() {
        super::hudless_for(base.0).map(|t| (t, D3D12_RESOURCE_STATE_COPY_DEST.0 as u32))
    } else {
        super::lock(&super::HUD_SUBMITTED).clear();
        None
    };
    if live.blocked || !live.submit_pins() {
        live.blocked = true;
        once!(warn, "FSR3 disabled: prior work could not be retired");
        return None;
    }
    live.id += 1;
    let hud = hud.and_then(|(t, s)| {
        let resource = Resource::texture(&t, ffx_state(s)?)?;
        // The native compositing path may have converted FP16/10-bit to RGBA8.
        // A differently encoded scene plane is not a HUD-less display buffer.
        ([resource.description.width, resource.description.height] == size
            && resource.description.format == surface_format(format)
            && unsafe { t.GetHeapProperties(Some(&mut D3D12_HEAP_PROPERTIES::default()), None) }
                .is_ok())
        .then_some((t, resource))
    });
    let hud_res = hud.as_ref().map_or(Resource::NONE, |(_, r)| *r);
    let ready = fresh.as_ref().and_then(|i| {
        let c = i.camera;
        once!(info, render = ?c.render, output = ?c.output, present = ?size, meters = i.meters,
            "FSR3: received submitted depth and motion at Present");
        let depth = input(&i.depth)?;
        let motion = input(&i.motion)?;
        (super::framegen_wanted() != 0
            && (crate::queue::line_on() || super::CHECKING.load(Acquire))
            && size == c.output
            && c.render.into_iter().all(|n| n != 0)
            && size.into_iter().all(|n| n > 0 && n <= i32::MAX as u32)
            && c.render[0] <= size[0]
            && c.render[1] <= size[1]
            && i.depth.0.as_raw() != i.motion.0.as_raw()
            && covers(depth, c.render)
            && covers(motion, c.motion_size())
            && i.frame_ms.is_finite()
            && i.frame_ms > 0.
            && c.fov_y > 0.
            && c.fov_y < std::f32::consts::PI
            && meter_scale(i.meters).is_some()
            && c.near >= 0.
            && c.far >= 0.
            && c.near != c.far
            && (c.near.is_finite() && c.far.is_finite()
                || c.flags & super::plan::FFX_DEPTH_INFINITE != 0)
            && c.jitter
                .into_iter()
                .chain(c.motion_scale)
                .all(f32::is_finite))
        .then_some((i, depth, motion))
    });
    let mut prepared = false;
    if let Some((i, depth, motion)) = ready {
        let key = Key {
            display: size,
            render: i.camera.render,
            format: surface_format(format),
            flags: flags(&i.camera, format),
        };
        if live.generator.as_ref().is_some_and(|g| !g.key.covers(key)) && !retire(api, live) {
            return None;
        }
        if live.generator.is_none() && live.refused != Some(key) {
            live.generator = create_generator(api, device, key);
            live.refused = live.generator.is_none().then_some(key);
        }
        if let Some(g) = &live.generator {
            // Pin even on failed dispatch: the SDK may already have recorded work.
            live.pending.extend(i.owners.clone());
            prepared = prepare(api, g, live.id, list, i, depth, motion);
        }
    }
    let g = live.generator.as_ref()?;
    let samples = display
        .as_ref()
        .filter(|_| prepared && !hud_res.resource.is_null())
        .and_then(|input| display::Frame::admit(api, live, g, base.0, input));
    let sdk_hud = if prepared && samples.is_none() {
        if let Some((t, _)) = hud {
            live.pending.push(super::Source::Fixed(t, 0));
        }
        hud_res
    } else {
        Resource::NONE
    };
    if configure(api, g, live, prepared, sdk_hud) {
        if prepared {
            *super::lock(&g.callback.armed) = Some(Armed {
                id: live.id,
                display: samples.clone(),
            });
        }
        return samples;
    }
    if !configure(api, g, live, false, Resource::NONE) {
        // An old configuration may still be installed. Its callback is disarmed,
        // returns zero outputs, and both contexts stay alive until a verified drain.
        live.blocked = true;
    }
    None
}

/// Call ONLY for DXGI S_OK, not just SUCCEEDED (which includes occlusion).
/// prepare/configure, a callback alone, or a later plain present cannot claim 2x.
pub(crate) fn presented(chain: &IDXGISwapChain3, frame: u64) {
    let mut guard = live();
    let Some(live) = guard
        .as_mut()
        .filter(|s| s.chain.as_raw() == chain.as_raw())
    else {
        return;
    };
    let generated = live
        .generator
        .as_ref()
        .is_some_and(|g| live.id != 0 && g.callback.generated.swap(0, AcqRel) == live.id);
    if !live.submit_pins() {
        live.blocked = true;
    }
    let confirmed = generated && !live.blocked;
    LAST_DOUBLE.store(confirmed, Release);
    #[cfg(all(test, feature = "diagnostics"))]
    display::study::presented(live, confirmed);
    if confirmed {
        if live.generator.as_ref().is_some_and(|g| g.callback.last_samples.load(Acquire) == 2) {
            once!(info, frame, sdk = live.id, "FSR3 confirmed generation using sampled scene and UI");
        }
        CONFIRMED.fetch_add(1, Relaxed);
        once!(
            info,
            frame,
            fsr_provider = "3.1.6",
            fsr_swapchain_provider = "3.1.7",
            fsr_prepare_id = live.id,
            fsr_generated_id = live.id,
            fsr_presented_id = live.id,
            shown_per_frame = 2,
            "FSR3 generated frame and rendered frame submitted to the proxy"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn omitted_unit_scale_uses_meters_but_invalid_values_never_reach_the_sdk() {
        assert_eq!(meter_scale(0.0), Some(1.0));
        assert_eq!(meter_scale(0.01), Some(0.01));
        assert_eq!(meter_scale(-1.0), None);
        assert_eq!(meter_scale(f32::NAN), None);
        assert_eq!(meter_scale(f32::INFINITY), None);
    }

    #[test]
    fn stale_or_multi_output_callback_is_not_dispatched() {
        let slot = Callback {
            context: null_mut(),
            armed: Mutex::new(Some(Armed { id: 7, display: None })),
            generated: AtomicU64::new(0),
            last_samples: Default::default(),
        };
        // Zero is valid for all fields of the C descriptor, including pointers and bool.
        let mut p: Generate = unsafe { std::mem::zeroed() };
        p.header = Header::new(DISPATCH_GENERATE);
        p.list = std::ptr::dangling_mut::<u8>().cast();
        p.color.resource = p.list;
        p.outputs[0].resource = p.list;
        for (id, count) in [(6, 1), (7, 2), (7, 0)] {
            p.id = id;
            p.count = count;
            // The intentionally invalid list must never be passed to the SDK.
            assert_eq!(
                unsafe { generate(&mut p, (&raw const slot).cast_mut().cast()) },
                6
            );
            assert_eq!(p.count, 0);
            assert_eq!(slot.generated.load(Acquire), 0);
            assert_eq!(super::super::lock(&slot.armed).as_ref().map(|v| v.id), Some(7));
        }
    }

    // Run this test alone (--ignored --exact): process-lifetime graphics state.
    // Optional VICTORY_DLSS=1 also evaluates real DLSS on the same device, past
    // Streamline's 60-frame present watchdog. No original title data or code.
    #[test]
    #[ignore = "opens a synthetic D3D12 window; requires the signed AMD SDK"]
    fn signed_proxy_interpolates_only_fresh_inputs() {
        use crate::streamline as sl;
        let asked = sl::Asked::from_env().unwrap();
        if asked.dlss {
            let mut sr = asked.clone();
            sr.framegen = false;
            assert!(sl::load_and_init(&sr, false).unwrap().dlss);
        }
        assert!(init(&sl::fidelityfx_dir().unwrap()));
        // Even when staged together the FG loader must not pre-empt the PC SR
        // worker's own trust check and absolute-path load of the upscaler DLL.
        let upscaler = sl::wide(Path::new("amd_fidelityfx_upscaler_dx12.dll"));
        assert!(unsafe { windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(upscaler.as_ptr()) }.is_null());
        sl::CHECKING.store(true, Release);
        let host = crate::host::host().expect("D3D12 host");
        let mut frame = 0;
        let mut confirmed = 0;
        let rounds = if asked.dlss { 65 } else { 6 };
        for output in [[640, 360], [672, 384]] {
            let render = super::super::Mode::Quality.render_size(output);
            let camera = sl::plan::Camera {
                jitter: [0.; 2],
                motion_scale: render.map(|n| n as f32),
                render,
                output,
                near: 1000.,
                far: 0.1,
                fov_y: 1.0,
                reset: false,
                flags: sl::plan::FFX_DEPTH_INVERTED | sl::plan::FFX_AUTO_EXPOSURE,
            };
            let texture = |size, fmt, flags, state| {
                sl::texture(&host.device, size, fmt, flags, state).unwrap()
            };
            let depth = texture(
                render,
                DXGI_FORMAT_D32_FLOAT,
                D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL,
                sl::SHADER_READ,
            );
            let mv = texture(
                render,
                DXGI_FORMAT_R16G16_FLOAT,
                D3D12_RESOURCE_FLAG_NONE,
                sl::SHADER_READ,
            );
            let color = texture(
                render,
                DXGI_FORMAT_R16G16B16A16_FLOAT,
                D3D12_RESOURCE_FLAG_NONE,
                sl::SHADER_READ,
            );
            let overlay = texture(
                output,
                DXGI_FORMAT_R8G8B8A8_UNORM,
                D3D12_RESOURCE_FLAG_NONE,
                sl::SHADER_READ,
            );
            let output = texture(
                output,
                DXGI_FORMAT_R8G8B8A8_UNORM,
                D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                sl::UNORDERED,
            );
            let mut textures = sl::Textures::default();
            textures[sl::DEPTH] = Some((depth.clone(), sl::SHADER_READ));
            textures[sl::MOTION] = Some((mv.clone(), sl::SHADER_READ));
            textures[sl::COLOUR] = Some((color, sl::SHADER_READ));
            textures[sl::OUTPUT] = Some((output.clone(), sl::UNORDERED));
            for i in 0..rounds {
                frame += 1;
                let fresh = i != 1;
                sl::set_framegen(if i == 3 { 0 } else { 6 }); // AMD never generates >1
                let id = sl::NEXT_ID.fetch_add(1, Relaxed) + 1;
                let list = host.new_list().unwrap();
                if asked.dlss && fresh {
                    sl::record(list.list.as_raw(), &textures, &camera, 1.0, id).unwrap();
                }
                list.mark_upscale(sl::Noted {
                    id,
                    depth: sl::Source::Fixed(depth.clone(), sl::SHADER_READ),
                    motion: sl::Source::Fixed(mv.clone(), sl::SHADER_READ),
                    camera,
                    frame_ms: 16.7,
                    meters: 1.0,
                });
                list.close();
                assert!(sl::lock(&sl::SUBMITTED).is_none());
                if fresh {
                    host.execute_sync_internal(&list);
                }
                drop(list); // second round deliberately abandons a perfectly valid note
                let ui = (i % 2 == 0).then_some((&overlay, sl::SHADER_READ));
                assert!(
                    host.present_planes(&output, sl::UNORDERED, ui, frame)
                        .is_some()
                );
                assert!(live_swap_chain());
                let generated = shown_per_frame() == Some(2);
                assert_eq!(generated, fresh && i != 3, "frame {frame}");
                confirmed += u32::from(generated);
            }
        }
        assert!(host.drop_presenter());
        assert!(!live_swap_chain());
        assert!(unsafe { host.device.GetDeviceRemovedReason() }.is_ok());
        if asked.dlss {
            assert!(!sl::FSR_TEST_MISSED_PRESENT.load(Relaxed));
            let sl = sl::SL.get().unwrap();
            assert_eq!(unsafe { (sl.shutdown)() }, 0);
        }
        eprintln!(
            "synthetic rendered presents={frame}, matched FSR3 generation dispatches={confirmed}, DLSS SR={}",
            asked.dlss
        );
    }
}
