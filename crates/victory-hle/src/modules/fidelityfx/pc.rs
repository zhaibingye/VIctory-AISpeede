//! PC FidelityFX SDK 2.4.0 upscaler. Based on Marvisak/VIctory #2751 and
//! VIctory-NVIDIA dfab42ad (GPL-3.0-or-later). The guest handle always belongs
//! to its own DLL: its queries, callbacks and allocators never cross the ABI.
use super::*;
use std::ffi::{CStr, c_char};
use std::os::windows::{
    ffi::OsStrExt,
    fs::{MetadataExt, OpenOptionsExt},
};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::{Arc, OnceLock};
use windows_sys::Win32::Foundation::FreeLibrary;
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleHandleW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};

const DLL: &str = "amd_fidelityfx_upscaler_dx12.dll";
const GET_VERSIONS: u64 = 4;
const GET_PROVIDER_VERSION: u64 = 6;
const CREATE_BACKEND_DX12: u64 = 2;

impl Header {
    fn new(kind: u64) -> Self {
        Self {
            kind,
            next: null_mut(),
        }
    }
}

#[repr(C)]
struct Versions {
    header: Header,
    effect: u64,
    device: *mut c_void,
    count: *mut u64,
    ids: *mut u64,
    names: *mut *const c_char,
}
#[repr(C)]
struct ProviderVersion {
    header: Header,
    id: u64,
    name: *const c_char,
}
#[repr(C)]
struct Backend {
    header: Header,
    device: *mut c_void,
}
const _: () = {
    assert!(size_of::<Versions>() == 56);
    assert!(size_of::<ProviderVersion>() == 32);
    assert!(size_of::<Backend>() == 24);
};

struct Module(usize);
impl Drop for Module {
    fn drop(&mut self) {
        // SAFETY: one owned reference from LoadLibraryExW.
        unsafe { FreeLibrary(self.0 as _) };
    }
}

struct Api {
    create: Create,
    destroy: Destroy,
    query: Call,
    dispatch: Call,
    // Process-lifetime render device, never a guest device or test adapter.
    device: usize,
    providers: Vec<(u64, Vec<u8>)>,
    _module: Module,
}
static API: OnceLock<Api> = OnceLock::new();
static CONTEXTS: Mutex<Option<HashMap<usize, Arc<Context>>>> = Mutex::new(None);

struct Context {
    handle: Mutex<usize>,
    destroy: Destroy,
}
impl Drop for Context {
    fn drop(&mut self) {
        let mut h = *self.handle.get_mut().unwrap_or_else(|e| e.into_inner()) as *mut c_void;
        // SAFETY: no SDK calls/queued or recorded lists retain us, and our allocator was null.
        unsafe { (self.destroy)(&mut h, null()) };
    }
}

fn load(dir: &Path) -> Result<Api, String> {
    use std::path::{
        Component::Prefix,
        Prefix::{Disk, VerbatimDisk},
    };
    let dir = std::path::absolute(dir).map_err(|e| format!("无法解析 SDK 目录：{e}"))?;
    if !matches!(dir.components().next(), Some(Prefix(p)) if matches!(p.kind(), Disk(_) | VerbatimDisk(_)))
    {
        return Err("仅从本地磁盘加载 FidelityFX SDK".into());
    }
    // Pin the canonical directory route against rename, and reject reparse points
    // on it. A locked file alone doesn't prevent an ancestor directory being swapped.
    let dir = dir
        .canonicalize()
        .map_err(|e| format!("找不到 SDK 2.4.0 目录：{e}"))?;
    if !matches!(dir.components().next(), Some(Prefix(p)) if matches!(p.kind(), VerbatimDisk(_))) {
        return Err("FidelityFX SDK 的实际目录不是本地磁盘目录".into());
    }
    let mut route = Vec::new();
    for parent in dir.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let h = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(3)
            .custom_flags(0x0200_0000 | 0x0020_0000)
            .open(parent)
            .map_err(|e| format!("无法固定 SDK 目录：{e}"))?;
        if h.metadata().map_err(|e| e.to_string())?.file_attributes() & 0x400 != 0 {
            return Err("SDK 目录包含重解析点".into());
        }
        route.push(h);
    }
    let path = dir.join(DLL);
    let locked = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .custom_flags(0x0020_0000)
        .open(&path)
        .map_err(|e| format!("无法打开 SDK 2.4.0 的 {DLL}：{e}"))?;
    if locked
        .metadata()
        .map_err(|e| e.to_string())?
        .file_attributes()
        & 0x400
        != 0
    {
        return Err("不加载重解析点 DLL".into());
    }
    streamline::verify_amd_signature(&path)?;
    let basename: Vec<u16> = DLL.encode_utf16().chain([0]).collect();
    // SAFETY: reject an unverified same-name module already present in the process.
    if !unsafe { GetModuleHandleW(basename.as_ptr()) }.is_null() {
        return Err(format!("已载入同名 {DLL}，不能确认来源"));
    }
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: verified, absolute name. Never resolve a dependency from the game/CWD/PATH.
    let raw = unsafe { LoadLibraryExW(wide.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
    if raw.is_null() {
        return Err(format!(
            "无法加载 {DLL}：{}",
            std::io::Error::last_os_error()
        ));
    }
    let module = Module(raw as usize);
    let export = |name: &CStr| {
        // SAFETY: loaded module, nul-terminated export name.
        unsafe { GetProcAddress(raw, name.as_ptr().cast()) }
            .map(|f| f as *const ())
            .ok_or_else(|| format!("{DLL} 缺少 {}", name.to_string_lossy()))
    };
    // SAFETY: signatures from the FidelityFX C API. No Xbox functions here.
    let mut api = unsafe {
        Api {
            create: std::mem::transmute::<*const (), Create>(export(c"ffxCreateContext")?),
            destroy: std::mem::transmute::<*const (), Destroy>(export(c"ffxDestroyContext")?),
            query: std::mem::transmute::<*const (), Call>(export(c"ffxQuery")?),
            dispatch: std::mem::transmute::<*const (), Call>(export(c"ffxDispatch")?),
            device: streamline::host_upscale_device().ok_or("无法获得渲染所用的 D3D12 设备")?
                as usize,
            providers: vec![],
            _module: module,
        }
    };
    api.providers = providers(api.query, api.device)?;
    Ok(api)
}

fn providers(query: Call, device: usize) -> Result<Vec<(u64, Vec<u8>)>, String> {
    let mut count = 0;
    let mut req = Versions {
        header: Header::new(GET_VERSIONS),
        effect: CREATE_UPSCALE,
        device: device as _,
        count: &mut count,
        ids: null_mut(),
        names: null_mut(),
    };
    // SAFETY: two-pass SDK enumeration for precisely the UPSCALE effect and host device.
    if unsafe { query(null_mut(), &mut req.header) } != OK || !(1..=64).contains(&count) {
        return Err("此显卡没有报告可用的 FidelityFX 升频提供程序".into());
    }
    let mut ids = vec![0; count as usize];
    let mut names = vec![null(); count as usize];
    req.ids = ids.as_mut_ptr();
    req.names = names.as_mut_ptr();
    // SAFETY: the input count gives the capacity of both writable arrays.
    if unsafe { query(null_mut(), &mut req.header) } != OK || count > ids.len() as u64 {
        return Err("无法枚举此显卡的 FidelityFX 升频提供程序".into());
    }
    let result: Vec<_> = ids
        .into_iter()
        .zip(names)
        .take(count as usize)
        .filter_map(|(id, name)| {
            if id == 0 || name.is_null() {
                return None;
            }
            // SAFETY: static NUL-terminated provider name from the SDK.
            let name = unsafe { CStr::from_ptr(name) }.to_bytes();
            (!name.is_empty()).then(|| (id, name.to_vec()))
        })
        .collect();
    if result.is_empty() {
        Err("升频提供程序未返回有效的标识及版本".into())
    } else {
        Ok(result)
    }
}

impl Api {
    fn make(
        &self,
        flags: u32,
        max_render: [u32; 2],
        max_output: [u32; 2],
    ) -> Result<Context, String> {
        let mut backend = Backend {
            header: Header::new(CREATE_BACKEND_DX12),
            device: self.device as _,
        };
        let mut req = CreateUpscale {
            header: Header {
                kind: CREATE_UPSCALE,
                next: &mut backend.header,
            },
            flags,
            max_render,
            max_output,
            message: 0,
        };
        let mut handle = null_mut();
        // SAFETY: a newly built native-only chain and host-owned context/allocator.
        let code = unsafe { (self.create)(&mut handle, &mut req.header, null()) };
        if code != OK || handle.is_null() {
            return Err(format!(
                "无法创建 PC 升频上下文（{code}，{max_render:?} → {max_output:?}）"
            ));
        }
        let context = Context {
            handle: Mutex::new(handle as usize),
            destroy: self.destroy,
        };
        let mut ver = ProviderVersion {
            header: Header::new(GET_PROVIDER_VERSION),
            id: 0,
            name: null(),
        };
        // SAFETY: query of the *created* context, not the count from enumeration.
        if unsafe { (self.query)(&mut handle, &mut ver.header) } == OK && !ver.name.is_null() {
            // SAFETY: SDK-owned NUL-terminated version string.
            let version = unsafe { CStr::from_ptr(ver.name) };
            if self
                .providers
                .iter()
                .any(|(id, name)| *id == ver.id && name == version.to_bytes())
            {
                tracing::info!(provider = %version.to_string_lossy(), ?max_render, ?max_output, "PC FidelityFX：已确认升频提供程序");
                return Ok(context);
            }
        }
        Err("创建后的 PC 升频提供程序不在此设备的枚举结果中".into())
    }
}

/// Validate a real native context *before* asking Series X to select renderer 7.
pub fn init_pc(dir: &Path, render: [u32; 2], output: [u32; 2]) -> Result<(), String> {
    let api = load(dir)?;
    // HDR, inverted depth and auto exposure as used by the title. The actual context below
    // is created with the exact flags and maxima it asks for, never this probe handle.
    drop(api.make(0x29, render, output)?);
    API.set(api)
        .map_err(|_| "PC FidelityFX 已初始化".to_owned())
}

pub(super) fn active() -> bool {
    API.get().is_some()
}
pub(super) fn create(key: usize, asked: &CreateUpscale) -> Result<(), String> {
    let api = API.get().ok_or("PC FidelityFX 未初始化")?;
    let context = api.make(asked.flags, asked.max_render, asked.max_output)?;
    CONTEXTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashMap::new)
        .insert(key, Arc::new(context));
    Ok(())
}
pub(super) fn remove(key: usize) -> bool {
    CONTEXTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_mut()
        .is_some_and(|map| map.remove(&key).is_some())
}

struct Dispatch(DispatchUpscale);
// SAFETY: constructed below only after clearing *all* guest pointers (including pNext).
unsafe impl Send for Dispatch {}
impl Dispatch {
    fn record(
        mut self,
        context: &Context,
        list: *mut c_void,
        textures: [Option<streamline::PcTexture>; 7],
        call: Call,
    ) -> u32 {
        self.0.list = list;
        for (r, t) in self.0.resources.iter_mut().zip(textures) {
            if let Some(t) = t {
                r.resource = t.raw;
                r.description = t.description;
            }
        }
        let guard = context.handle.lock().unwrap_or_else(|e| e.into_inner());
        let mut h = *guard as *mut c_void;
        // SAFETY: the GPU bridge holds the native list/textures in the declared states and
        // keeps the context until that list retires. SDK external resources return to those states.
        let code = unsafe { call(&mut h, &mut self.0.header) };
        if code == OK {
            once!(
                info,
                "PC FidelityFX：已在游戏命令列表上录制首个宿主升频 dispatch"
            );
        }
        code
    }
}

pub(super) fn dispatch(
    key: usize,
    mut d: DispatchUpscale,
    up: &Upscale,
) -> Result<(), &'static str> {
    let api = API.get().ok_or("PC FidelityFX 未初始化")?;
    let context = CONTEXTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|c| c.get(&key).cloned())
        .ok_or("没有可用的 PC 升频上下文")?;
    if !d.header.next.is_null() {
        return Err("PC 升频不支持游戏传入的扩展描述");
    }
    d.list = null_mut();
    for r in &mut d.resources {
        r.resource = null_mut();
        r.description = [0; 8];
    }
    let d = Dispatch(d);
    streamline::record_host_upscale(*up, context, move |c, list, textures| {
        d.record(c, list, textures, api.dispatch)
    })
}

#[cfg(test)]
#[path = "pc_tests.rs"]
mod pc_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn missing_or_unsigned_sdk_never_reaches_the_device() {
        let folder = tempfile::tempdir().unwrap();
        assert!(load(folder.path()).is_err());
        std::fs::write(folder.path().join(DLL), b"not a signed AMD PE").unwrap();
        assert!(load(folder.path()).is_err());
    }

    // Two-pass FX-scoped enumeration, not simply "there is a DLL by this name".
    unsafe extern "C" fn query_versions(ctx: *mut *mut c_void, h: *mut Header) -> u32 {
        let r = unsafe { &mut *h.cast::<Versions>() };
        if !ctx.is_null()
            || r.header.kind != GET_VERSIONS
            || r.effect != CREATE_UPSCALE
            || r.device as usize != 72
        {
            return PARAMETER;
        }
        unsafe {
            if r.ids.is_null() {
                *r.count = 2;
            } else {
                *r.ids = 7;
                *r.names = c"4.0.2".as_ptr();
                // A string without a provider ID must be ignored.
                *r.ids.add(1) = 0;
                *r.names.add(1) = c"imaginary".as_ptr();
            }
        }
        OK
    }

    #[test]
    fn enumerates_effect_providers_on_the_render_device() {
        assert_eq!(
            providers(query_versions, 72).unwrap(),
            vec![(7, b"4.0.2".to_vec())]
        );
        assert!(providers(query_versions, 0).is_err());
    }

    static CALLED: AtomicBool = AtomicBool::new(false);
    unsafe extern "C" fn native_dispatch(h: *mut *mut c_void, header: *mut Header) -> u32 {
        let d = unsafe { &*header.cast::<DispatchUpscale>() };
        if unsafe { *h } as usize != 9
            || d.list as usize != 12
            || !d.header.next.is_null()
            || d.header.kind != DISPATCH_UPSCALE
            || d.jitter != [0.25, -0.125]
            || d.resources[0].description != [2, 4, 1706, 960, 1, 1, 0, 0]
            || d.resources[0].state != 0xc
            || d.resources[0].resource as usize != 101
            || !d.resources[3].resource.is_null()
        {
            return PARAMETER;
        }
        CALLED.store(true, Ordering::Relaxed);
        OK
    }
    unsafe extern "C" fn destroy(_: *mut *mut c_void, _: *const c_void) -> u32 {
        OK
    }

    #[test]
    fn native_dispatch_receives_host_resources_and_the_guest_camera() {
        let context = Context {
            handle: Mutex::new(9),
            destroy,
        };
        let mut d = super::super::tests::dispatch([2560, 1440]);
        // Synthetic host addresses (never dereferenced); an SDK call, not a selection flag.
        for resource in &mut d.resources {
            resource.resource = null_mut();
        }
        let textures = std::array::from_fn(|i| {
            (i != 3).then(|| streamline::PcTexture {
                raw: (101 + i) as *mut c_void,
                description: [2, 4, 1706, 960, 1, 1, 0, 0],
            })
        });
        assert_eq!(
            Dispatch(d).record(&context, 12 as _, textures, native_dispatch),
            OK
        );
        assert!(CALLED.load(Ordering::Relaxed));
    }
}
