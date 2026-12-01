//! Interpose the guest FidelityFX loader, keeping its own context for queries,
//! configuration and safe fallback. A native PC SDK context, when requested and
//! preflighted on the render device, dispatches on the translated command list;
//! neither a guest device nor a guest handle is ever passed to the native DLL.
//!
//! The description layouts are the FidelityFX SDK's API (MIT) as DexNom's fork
//! reads them (DexNom/VIctory, `crates/victory-hle/src/modules/fidelityfx.rs`,
//! GPL-3.0-or-later), from which they are ported.
#![allow(non_snake_case)]
// Title code calls these through its import table.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use victory_gpu::object::Object;
use victory_gpu::streamline::{self, Taken, Upscale, plan::Camera};
use victory_loader::{ImportResolver, Provenance, Resolution};
use victory_pe::ImportSymbol;

/// The DLL the title imports the API from (it loads the upscaler itself).
pub const LOADER_DLL: &str = "amd_fidelityfx_loader_xbox.dll";

// Return codes.
const OK: u32 = 0;
const PARAMETER: u32 = 6;

// Description types.
const CREATE_UPSCALE: u64 = 0x1_0000;
const DISPATCH_UPSCALE: u64 = 0x1_0001;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct Header {
    kind: u64,
    next: *mut Header,
}

/// An upscaler context: flags, largest render and output sizes, a message
/// callback.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct CreateUpscale {
    header: Header,
    flags: u32,
    max_render: [u32; 2],
    max_output: [u32; 2],
    message: usize,
}

/// A resource, its description (type, format, sizes, mips, flags, usage)
/// and the state it is in.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct Resource {
    resource: *mut c_void,
    description: [u32; 8],
    state: u32,
}

/// One upscaling: the command list, then colour, depth, motion vectors,
/// exposure, reactive mask, transparency mask and output; jitter,
/// motion-vector scale, sizes, sharpening, frame time (ms), pre-exposure,
/// reset, camera and flags. (The C `bool`s are read as bytes.)
#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct DispatchUpscale {
    header: Header,
    list: *mut c_void,
    resources: [Resource; 7],
    jitter: [f32; 2],
    motion_scale: [f32; 2],
    render_size: [u32; 2],
    upscale_size: [u32; 2],
    enable_sharpening: u8,
    sharpness: f32,
    frame_time_delta: f32,
    pre_exposure: f32,
    reset: u8,
    camera_near: f32,
    camera_far: f32,
    camera_fov_angle_vertical: f32,
    view_space_to_meters_factor: f32,
    flags: u32,
}

const _: () = assert!(size_of::<CreateUpscale>() == 0x30);
const _: () = assert!(size_of::<Resource>() == 0x30);
const _: () = assert!(size_of::<DispatchUpscale>() == 0x1b0);

type Create = unsafe extern "C" fn(*mut *mut c_void, *mut Header, *const c_void) -> u32;
type Destroy = unsafe extern "C" fn(*mut *mut c_void, *const c_void) -> u32;
/// Configure, query and dispatch.
type Call = unsafe extern "C" fn(*mut *mut c_void, *mut Header) -> u32;

/// The title's own functions, by [`NAMES`].
static ORIGINALS: [AtomicUsize; 5] = [const { AtomicUsize::new(0) }; 5];
const NAMES: [&str; 5] = ["ffxCreateContext", "ffxDestroyContext", "ffxConfigure", "ffxQuery", "ffxDispatch"];

/// An upscaler context the title made: its creation flags and largest
/// sizes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Created {
    flags: u32,
    max_render: [u32; 2],
    max_output: [u32; 2],
    /// Made smaller than asked for the shipping FSR4 (DLSS on): the title's
    /// own upscaling must not run on it at the size asked.
    clamped: bool,
}

static CONTEXTS: Mutex<Option<HashMap<usize, Created>>> = Mutex::new(None);

macro_rules! once {
    ($level:ident, $($arg:tt)*) => {{
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::$level!($($arg)*));
    }};
}

mod pc;
pub use pc::init_pc;

/// Binds the title's imports of [`LOADER_DLL`] to the functions here when
/// DLSS or frame generation is on, keeping what `inner` binds them to (the
/// title's own DLL) for them to call; otherwise binds as `inner` does.
pub struct Interpose<'a> {
    pub inner: &'a dyn ImportResolver,
}

impl ImportResolver for Interpose<'_> {
    fn resolve(&self, dll: &str, symbol: &ImportSymbol) -> Resolution {
        let found = self.inner.resolve(dll, symbol);
        if !dll.eq_ignore_ascii_case(LOADER_DLL) || !(streamline::serving() || pc::active()) {
            return found;
        }
        match (&found, symbol) {
            (&Resolution::Found { address, .. }, ImportSymbol::Name { name, .. }) => match interpose(name, address) {
                Some(ours) => Resolution::Found { address: ours, provenance: Provenance::Hle },
                None => found,
            },
            _ => found,
        }
    }
}

/// Keeps `original` as the title's `name` and gives ours, if we have one.
fn interpose(name: &str, original: usize) -> Option<usize> {
    let i = NAMES.iter().position(|n| *n == name)?;
    ORIGINALS[i].store(original, Relaxed);
    let ours = [
        ffxCreateContext as *const () as usize,
        ffxDestroyContext as *const () as usize,
        ffxConfigure as *const () as usize,
        ffxQuery as *const () as usize,
        ffxDispatch as *const () as usize,
    ][i];
    tracing::info!(name, original = format_args!("{original:#x}"), "FidelityFX: the title's import goes through ours (DLSS / frame generation)");
    Some(ours)
}

fn original(i: usize) -> Option<*const ()> {
    let address = ORIGINALS[i].load(Relaxed);
    (address != 0).then_some(address as *const ())
}

fn contexts<T>(f: impl FnOnce(&mut HashMap<usize, Created>) -> T) -> T {
    let mut contexts = CONTEXTS.lock().unwrap_or_else(|e| e.into_inner());
    f(contexts.get_or_insert_with(HashMap::new))
}

/// The largest output the title's shipping FSR4 accepts: it carries only the
/// fixed-resolution quality shader tables of the Series S (1280x720 in,
/// 1920x1080 out). Other sizes fail the context's creation ("Shipping FSR4
/// configuration mismatch: maxUpscaleSize must be 1920x1080", "maxRenderSize
/// must be 1280x720 for a tight fixed-resolution allocation or 1920x1080 for
/// the legacy allocation"), and the title, which does not look at the result,
/// divides by zero at its first upscaling (2026-11-26, 4070 SUPER).
const SHIPPING_MAX_OUTPUT: [u32; 2] = [1920, 1080];
const SHIPPING_MAX_RENDER: [u32; 2] = [1280, 720];

/// The sizes the title's shipping FSR4 accepts for a context, if `render` and
/// `output` are not those: (render, output).
fn shipping_sizes(render: [u32; 2], output: [u32; 2]) -> Option<([u32; 2], [u32; 2])> {
    (!(output == SHIPPING_MAX_OUTPUT && matches!(render, SHIPPING_MAX_RENDER | SHIPPING_MAX_OUTPUT)))
        .then_some((SHIPPING_MAX_RENDER, SHIPPING_MAX_OUTPUT))
}

/// API descriptors may be preceded by the Xbox backend descriptor. Never copy
/// a pNext chain into a host SDK call. Limit traversal on malformed cycles.
fn find(mut desc: *mut Header, kind: u64) -> Option<*mut Header> {
    for _ in 0..16 {
        // SAFETY: caller supplies a valid chain of at least its common headers.
        let header = unsafe { desc.as_ref() }?;
        if header.kind == kind { return Some(desc); }
        desc = header.next;
    }
    None
}

extern "C" fn ffxCreateContext(context: *mut *mut c_void, desc: *mut Header, memory: *const c_void) -> u32 {
    let Some(create) = original(0) else { return PARAMETER };
    // SAFETY: the title's own function, with its arguments.
    let call = |desc: *mut Header| unsafe { std::mem::transmute::<*const (), Create>(create)(context, desc, memory) };
    let Some(upscale) = find(desc, CREATE_UPSCALE) else { return call(desc) };
    // SAFETY: a descriptor of the checked type in the caller's chain.
    let asked = unsafe { upscale.cast::<CreateUpscale>().read() };
    // The guest handle remains real and usable for its own queries even when only
    // the native backend can dispatch at the requested output dimensions.
    let shipping = (streamline::upscaling() || pc::active()).then(|| shipping_sizes(asked.max_render, asked.max_output)).flatten();
    let clamped = shipping.is_some();
    let code = if let Some((render, output)) = shipping {
        let mut fitted = asked;
        fitted.max_render = render;
        fitted.max_output = output;
        let code = if upscale == desc {
            call(&mut fitted.header)
        } else {
            // Preserve the Xbox backend prefix and any extension chain. This is the
            // guest's writable create description, borrowed for this synchronous call.
            unsafe { upscale.cast::<CreateUpscale>().write(fitted) };
            let code = call(desc);
            unsafe { upscale.cast::<CreateUpscale>().write(asked) };
            code
        };
        tracing::info!(
            asked_render = ?asked.max_render,
            asked_output = ?asked.max_output,
            made_render = ?fitted.max_render,
            made_output = ?fitted.max_output,
            code,
            "FidelityFX: 仅为游戏查询创建兼容尺寸的上下文；实际请求尺寸由宿主升频处理"
        );
        code
    } else {
        call(desc)
    };
    if code != OK || context.is_null() {
        tracing::error!(code, max_render = ?asked.max_render, max_output = ?asked.max_output, "游戏自身的 FidelityFX 上下文未能创建");
        return code;
    }
    // SAFETY: the context was made.
    let handle = unsafe { *context } as usize;
    if handle == 0 { return PARAMETER; }
    let created = Created { flags: asked.flags, max_render: asked.max_render, max_output: asked.max_output, clamped };
    tracing::info!(
        context = format_args!("{handle:#x}"),
        flags = format_args!("{:#x}", created.flags),
        max_render = ?created.max_render,
        max_output = ?created.max_output,
        "FidelityFX: the title made its upscaler"
    );
    if pc::active() && let Err(why) = pc::create(handle, &asked) {
        tracing::warn!("PC FidelityFX：{why}。仅在游戏支持的实际尺寸下回退");
    }
    contexts(|c| c.insert(handle, created));
    code
}

extern "C" fn ffxDestroyContext(context: *mut *mut c_void, memory: *const c_void) -> u32 {
    let Some(destroy) = original(1) else { return PARAMETER };
    if !context.is_null() {
        // SAFETY: the title passes its context.
        let handle = unsafe { *context } as usize;
        if contexts(|c| c.remove(&handle)).is_some() {
            pc::remove(handle); // recorded lists still own their native context
            streamline::upscaler_destroyed(handle);
        }
    }
    // SAFETY: the title's own function, with its arguments.
    unsafe { std::mem::transmute::<*const (), Destroy>(destroy)(context, memory) }
}

extern "C" fn ffxConfigure(context: *mut *mut c_void, desc: *mut Header) -> u32 {
    let Some(configure) = original(2) else { return PARAMETER };
    // SAFETY: the title's own function, with its arguments.
    unsafe { std::mem::transmute::<*const (), Call>(configure)(context, desc) }
}

extern "C" fn ffxQuery(context: *mut *mut c_void, desc: *mut Header) -> u32 {
    let Some(query) = original(3) else { return PARAMETER };
    if !desc.is_null() {
        // SAFETY: the title passes a description.
        let kind = unsafe { (*desc).kind };
        static SEEN: Mutex<Vec<u64>> = Mutex::new(Vec::new());
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        if !seen.contains(&kind) && seen.len() < 32 {
            seen.push(kind);
            tracing::info!(kind = format_args!("{kind:#x}"), "FidelityFX: the title asks a query of this kind (answered by its own DLL)");
        }
    }
    // SAFETY: the title's own function, with its arguments.
    unsafe { std::mem::transmute::<*const (), Call>(query)(context, desc) }
}

extern "C" fn ffxDispatch(context: *mut *mut c_void, desc: *mut Header) -> u32 {
    let Some(dispatch) = original(4) else { return PARAMETER };
    // SAFETY: the title's own function, with its arguments.
    let own = || unsafe { std::mem::transmute::<*const (), Call>(dispatch)(context, desc) };
    if context.is_null() || desc.is_null() {
        return own();
    }
    // SAFETY: the caller supplies a live guest context slot.
    let handle = unsafe { *context as usize };
    let Some(created) = contexts(|c| c.get(&handle).copied()) else { return own() };
    let Some(asked) = find(desc, DISPATCH_UPSCALE) else {
        // Other effects run on their own guest contexts. Do not dispatch any
        // size-dependent ancillary work on a placeholder with smaller tables.
        return if created.clamped { PARAMETER } else { own() };
    };
    // SAFETY: an upscaling, by its type.
    let d = unsafe { asked.cast::<DispatchUpscale>().read() };
    first_dispatch(&d, &created);
    let up = upscale(&d, &created, handle);
    let pc = pc::active();
    let why = if pc {
        let within = |size: [u32; 2], max: [u32; 2]| (0..2).all(|i| size[i] != 0 && size[i] <= max[i]);
        let result = if desc != asked { Err("未识别的升频描述前缀") }
            else if !within(up.camera.render, created.max_render) || !within(up.camera.output, created.max_output) { Err("升频尺寸超出创建范围") }
            else { pc::dispatch(handle, d, &up) };
        match result {
            Ok(()) => {
                // Queue the FG note on the *same guest command list*, never at
                // context creation or by treating a recorded list as submitted.
                streamline::note_fsr_inputs_with_units(&up, d.view_space_to_meters_factor);
                return OK;
            }
            Err(why) => why,
        }
    } else {
        match streamline::upscale_with_units(&up, d.view_space_to_meters_factor) {
            Taken::Dlss => return OK,
            Taken::NeedsGuest => "插帧等待游戏自身的升频输出",
            Taken::No(why) => why,
        }
    };
    let series_s = crate::console::current() == crate::console::Console::SeriesS;
    if !guest_dispatch_fits(series_s, &created, &up, &d) {
        once!(warn, ?why, render = ?up.camera.render, output = ?up.camera.output,
            "宿主未接管，实际尺寸不支持游戏自带 FidelityFX；拒绝越界调度。请关闭宿主升频并重新启动，以使用游戏原始渲染路径");
        return PARAMETER;
    }
    streamline::forwarded();
    refused(why);
    let code = if pc && pc::remove(handle) {
        // Sticky fallback for this context. Histories are backend-private: the guest
        // must not sample the history from its last frame before the host took over.
        // Preserve the caller's whole chain while changing only its temporal reset.
        let reset = unsafe { &raw mut (*asked.cast::<DispatchUpscale>()).reset };
        unsafe { reset.write(1) };
        let code = own();
        unsafe { reset.write(d.reset) };
        code
    } else { own() };
    if code == OK { streamline::note_fsr_inputs_with_units(&up, d.view_space_to_meters_factor); }
    code
}

/// Shipping shader tables cover 720p → 1080p; a legacy 1080p *allocation*
/// alone does not establish that the dispatch is safe. Check the actual inputs.
fn guest_dispatch_fits(series_s: bool, created: &Created, up: &Upscale, desc: &DispatchUpscale) -> bool {
    let covers = |i: usize, required: [u32; 2]| {
        let r = desc.resources[i];
        let actual = [r.description[2], r.description[3]];
        // The legacy allocation may cover 1080p even for the fixed 720p dispatch;
        // do not assume that arbitrary larger allocations have compatible shader tables.
        !r.resource.is_null() && (actual == required || actual == SHIPPING_MAX_OUTPUT)
    };
    series_s && !created.clamped && created.max_output == SHIPPING_MAX_OUTPUT
        && matches!(created.max_render, SHIPPING_MAX_RENDER | SHIPPING_MAX_OUTPUT)
        && up.camera.render == SHIPPING_MAX_RENDER && up.camera.output == SHIPPING_MAX_OUTPUT
        && covers(streamline::COLOUR, SHIPPING_MAX_RENDER) && covers(streamline::DEPTH, SHIPPING_MAX_RENDER)
        && covers(streamline::MOTION, up.camera.motion_size()) && covers(streamline::OUTPUT, SHIPPING_MAX_OUTPUT)
        && [streamline::REACTIVE, 5].into_iter().all(|i| desc.resources[i].resource.is_null() || covers(i, SHIPPING_MAX_RENDER))
}

/// Each reason the title's own upscaling ran instead, once.
fn refused(why: &'static str) {
    static SEEN: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if !seen.contains(&why) {
        seen.push(why);
        tracing::warn!("FidelityFX：{why}；使用已验证尺寸的游戏自带升频");
    }
}

/// The first upscale dispatch, all of it.
fn first_dispatch(d: &DispatchUpscale, created: &Created) {
    once!(
        info,
        render = ?d.render_size,
        output = ?d.upscale_size,
        max_render = ?created.max_render,
        max_output = ?created.max_output,
        create_flags = format_args!("{:#x}", created.flags),
        flags = format_args!("{:#x}", d.flags),
        jitter = ?d.jitter,
        motion_vector_scale = ?d.motion_scale,
        near = d.camera_near,
        far = d.camera_far,
        fov = d.camera_fov_angle_vertical,
        frame_ms = d.frame_time_delta,
        pre_exposure = d.pre_exposure,
        reset = d.reset != 0,
        sharpening = d.enable_sharpening != 0,
        resources = ?d.resources.iter().map(|r| (r.resource as usize != 0, r.description[1], r.description[2], r.description[3], r.state)).collect::<Vec<_>>(),
        "FidelityFX: the title's first upscale dispatch (resources: present, format, width, height, state)"
    );
}

/// An upscaling in `victory_gpu::streamline`'s terms. The output size is the
/// context's largest when the dispatch names none (as FidelityFX reads it).
fn upscale(d: &DispatchUpscale, created: &Created, context: usize) -> Upscale {
    let output = if d.upscale_size == [0, 0] { created.max_output } else { d.upscale_size };
    Upscale {
        context,
        list: d.list.cast::<Object>().cast_const(),
        resources: d.resources.map(|r| (r.resource.cast::<Object>().cast_const(), r.state)),
        camera: Camera {
            jitter: d.jitter,
            motion_scale: d.motion_scale,
            render: d.render_size,
            output,
            near: d.camera_near,
            far: d.camera_far,
            fov_y: d.camera_fov_angle_vertical,
            reset: d.reset != 0,
            flags: created.flags,
        },
        pre_exposure: d.pre_exposure,
        frame_ms: d.frame_time_delta,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::offset_of;
    use std::ptr::null_mut;

    #[test]
    fn descriptions_lay_out_as_the_sdk() {
        assert_eq!(offset_of!(CreateUpscale, flags), 0x10);
        assert_eq!(offset_of!(CreateUpscale, max_output), 0x1c);
        assert_eq!(offset_of!(Resource, state), 0x28);
        assert_eq!(offset_of!(DispatchUpscale, list), 0x10);
        assert_eq!(offset_of!(DispatchUpscale, resources), 0x18);
        assert_eq!(offset_of!(DispatchUpscale, jitter), 0x168);
        assert_eq!(offset_of!(DispatchUpscale, render_size), 0x178);
        assert_eq!(offset_of!(DispatchUpscale, upscale_size), 0x180);
        assert_eq!(offset_of!(DispatchUpscale, enable_sharpening), 0x188);
        assert_eq!(offset_of!(DispatchUpscale, frame_time_delta), 0x190);
        assert_eq!(offset_of!(DispatchUpscale, reset), 0x198);
        assert_eq!(offset_of!(DispatchUpscale, camera_near), 0x19c);
        assert_eq!(offset_of!(DispatchUpscale, flags), 0x1ac);
    }

    fn resource(at: usize, state: u32) -> Resource {
        Resource { resource: at as *mut c_void, description: [1, 10, 2560, 1440, 1, 1, 0, 0], state }
    }

    pub(super) fn dispatch(output: [u32; 2]) -> DispatchUpscale {
        DispatchUpscale {
            header: Header { kind: DISPATCH_UPSCALE, next: null_mut() },
            list: 0x1000 as *mut c_void,
            resources: [
                resource(0x10, 0xc),
                resource(0x20, 0xc),
                resource(0x30, 0xc),
                resource(0, 0),
                resource(0x50, 0xc),
                resource(0, 0),
                resource(0x70, 0x2),
            ],
            jitter: [0.25, -0.125],
            motion_scale: [1706.0, 960.0],
            render_size: [1706, 960],
            upscale_size: output,
            enable_sharpening: 0,
            sharpness: 0.0,
            frame_time_delta: 33.3,
            pre_exposure: 1.5,
            reset: 1,
            camera_near: 0.1,
            camera_far: 5000.0,
            camera_fov_angle_vertical: 0.9,
            view_space_to_meters_factor: 1.0,
            flags: 0,
        }
    }

    /// A dispatch reads as the upscaling it names; without an output size
    /// the context's largest is the output.
    #[test]
    fn a_dispatch_reads_as_its_upscaling() {
        let created = Created { flags: 0x29, max_render: [2560, 1440], max_output: [2560, 1440], clamped: false };
        let up = upscale(&dispatch([2560, 1440]), &created, 0xabc);
        assert_eq!(up.context, 0xabc);
        assert_eq!(up.list as usize, 0x1000);
        assert_eq!(up.resources[streamline::COLOUR], (0x10 as *const Object, 0xc));
        assert_eq!(up.resources[streamline::EXPOSURE].0 as usize, 0);
        assert_eq!(up.resources[streamline::OUTPUT], (0x70 as *const Object, 0x2));
        assert_eq!(up.camera.render, [1706, 960]);
        assert_eq!(up.camera.output, [2560, 1440]);
        assert_eq!(up.camera.flags, 0x29);
        assert!(up.camera.reset && up.camera.depth_inverted());
        assert_eq!((up.pre_exposure, up.frame_ms), (1.5, 33.3));
        let up = upscale(&dispatch([0, 0]), &Created { max_output: [1920, 1080], ..created }, 0);
        assert_eq!(up.camera.output, [1920, 1080]);
    }

    /// A context at other sizes than the shipping FSR4's is made at those
    /// (1280x720 in, 1920x1080 out); one at them is left as it is.
    #[test]
    fn contexts_are_made_at_the_shipping_sizes() {
        let shipping = Some(([1280, 720], [1920, 1080]));
        assert_eq!(shipping_sizes([1706, 960], [2560, 1440]), shipping);
        assert_eq!(shipping_sizes([2560, 1440], [2560, 1440]), shipping);
        assert_eq!(shipping_sizes([1280, 720], [2560, 1440]), shipping);
        assert_eq!(shipping_sizes([1280, 720], [1920, 1080]), None);
    }

    #[test]
    fn fallback_needs_real_series_s_render_output_and_inputs() {
        let c = Created { max_render: SHIPPING_MAX_OUTPUT, max_output: SHIPPING_MAX_OUTPUT, flags: 0, clamped: false };
        let fits = |d: &DispatchUpscale, series_s: bool, c: &Created| guest_dispatch_fits(series_s, c, &upscale(d, c, 1), d);
        let mut d = dispatch([0, 0]); // the context's maximum output
        d.render_size = SHIPPING_MAX_RENDER;
        for r in &mut d.resources { r.description[2..4].copy_from_slice(&SHIPPING_MAX_RENDER); }
        d.resources[streamline::OUTPUT].description[2..4].copy_from_slice(&SHIPPING_MAX_OUTPUT);
        assert!(fits(&d, true, &c));
        assert!(!fits(&d, false, &c));
        assert!(!fits(&d, true, &Created { clamped: true, ..c }));
        d.resources[streamline::DEPTH].description[3] = 1;
        assert!(!fits(&d, true, &c));
        d.resources[streamline::DEPTH].description[3] = 720;
        d.render_size = [960, 540];
        assert!(!fits(&d, true, &c));
        d.render_size = SHIPPING_MAX_RENDER;
        d.upscale_size = [3840, 2160];
        assert!(!fits(&d, true, &c));
    }

    struct Fixed;
    impl ImportResolver for Fixed {
        fn resolve(&self, dll: &str, _: &ImportSymbol) -> Resolution {
            if dll.eq_ignore_ascii_case(LOADER_DLL) {
                Resolution::Found { address: 0x1234, provenance: Provenance::Title }
            } else {
                Resolution::Missing
            }
        }
    }

    /// Without Streamline the title's imports bind as before; the names we
    /// serve are the API's five.
    #[test]
    fn without_streamline_the_titles_own_binds() {
        let name = |n: &str| ImportSymbol::Name { hint: 0, name: n.into() };
        let interposed = Interpose { inner: &Fixed };
        assert_eq!(
            interposed.resolve("AMD_FIDELITYFX_LOADER_XBOX.DLL", &name("ffxDispatch")),
            Resolution::Found { address: 0x1234, provenance: Provenance::Title }
        );
        assert_eq!(interposed.resolve("other.dll", &name("ffxDispatch")), Resolution::Missing);
        assert_eq!(interpose("ffxGetVersion", 1), None);
        assert!(interpose("ffxQuery", 0x5678).is_some());
        assert_eq!(original(3), Some(0x5678 as *const ()));
        ORIGINALS[3].store(0, Relaxed);
    }
}
