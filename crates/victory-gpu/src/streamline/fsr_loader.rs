//! Only the two AMD signedbin files from FidelityFX-SDK v2.4.0,
//! commit 7539ae8b6568ad29ed78a753404351daf3b5cca7. No directory search for effects.
use std::ffi::{CStr, c_void};
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows::Win32::Graphics::Direct3D12::ID3D12Device;
use windows::core::Interface;
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleHandleW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};

use super::super::{Library, verify_signature, wide};
use super::abi::*;

const LOADER: &str = "amd_fidelityfx_loader_dx12.dll";
const EFFECT: &str = "amd_fidelityfx_framegeneration_dx12.dll";
// The separate SR path can install its signed upscaler in this directory. It
// is not requested, loaded, queried or configured by this module.
const UPSCALER: &str = "amd_fidelityfx_upscaler_dx12.dll";
const UPSCALER_SHA: &str = "aad4fccccb29084a655f9a4f9f613bd22c8c03fb4a0f8840148cc6543b4ccace";
const LOADER_SHA: &str = "e2191d3c0828be45eb8affd4e3ec0378f2293adc345b772a7170edcf3b021ecb";
const EFFECT_SHA: &str = "e6843252f58b0341a0d80f6a20bc0d840643ee95bc48c22cac08745344577bb6";

pub(super) struct Ffx {
    pub(super) create: Create,
    pub(super) destroy: Destroy,
    pub(super) configure: Configure,
    pub(super) dispatch: Dispatch,
    query: Query,
    pub(super) dir: PathBuf,
    _loader: Library,
    _effect: Library,
    _pins: Vec<File>,
}

fn sha256(bytes: &[u8]) -> Result<String, String> {
    use windows_sys::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};
    let mut digest = [0u8; 32];
    let len = u32::try_from(bytes.len()).map_err(|_| "file too large")?;
    // SAFETY: Windows 10 SHA-256 pseudo handle, live buffers with their exact lengths.
    let code = unsafe {
        BCryptHash(
            BCRYPT_SHA256_ALG_HANDLE,
            null(),
            0,
            bytes.as_ptr(),
            len,
            digest.as_mut_ptr(),
            32,
        )
    };
    if code < 0 {
        return Err(format!("BCryptHash failed ({code:#x})"));
    }
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}

fn verify(path: &Path, expected: &str) -> Result<File, String> {
    let mut file = OpenOptions::new()
        .read(true)
        .share_mode(1 /* FILE_SHARE_READ */)
        .custom_flags(0x0020_0000 /* FILE_FLAG_OPEN_REPARSE_POINT */)
        .open(path)
        .map_err(|e| e.to_string())?;
    let metadata = file.metadata().map_err(|e| e.to_string())?;
    if !metadata.is_file() || metadata.file_attributes() & 0x400 != 0 {
        return Err("SDK DLL is not a regular file".into());
    }
    if metadata.len() > 64 * 1024 * 1024 {
        return Err("oversized SDK DLL".into());
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    (&mut file)
        .take(64 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > 64 * 1024 * 1024 || sha256(&bytes)? != expected {
        return Err(format!("wrong SDK 2.4.0 SHA-256: {}", path.display()));
    }
    drop(bytes);
    verify_signature(path)?;
    Ok(file) // deny write/delete across both checks, LoadLibraryExW and subsequent SDK calls
}

fn open(path: &Path) -> Result<Library, String> {
    let full = wide(path);
    // SAFETY: verified, locked absolute path. No PATH/CWD, application directory or
    // SDK directory for CRT/system imports. The one effect is preloaded by full path.
    let h = unsafe { LoadLibraryExW(full.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
    if h.is_null() {
        Err(format!(
            "{}: {}",
            path.display(),
            std::io::Error::last_os_error()
        ))
    } else {
        Ok(Library(h))
    }
}

impl Ffx {
    pub(super) fn load(dir: &Path) -> Result<Self, String> {
        use std::path::{Component, Prefix};
        if !dir.is_absolute()
            || !matches!(dir.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        {
            return Err("an absolute local FidelityFX SDK directory is required".into());
        }
        let dir = dir.canonicalize().map_err(|e| e.to_string())?;
        if !matches!(dir.components().next(), Some(std::path::Component::Prefix(p)) if matches!(p.kind(), std::path::Prefix::VerbatimDisk(_)))
        {
            return Err("SDK directory must be on a local drive".into());
        }
        let mut pins = Vec::new();
        // Prevent the verified path being retargeted by renaming a parent. Reject
        // reparse points on the canonical route (including DLL symlinks).
        for parent in dir.ancestors().collect::<Vec<_>>().into_iter().rev() {
            let handle = OpenOptions::new()
                .read(true)
                .share_mode(3)
                .custom_flags(0x0200_0000 | 0x0020_0000)
                .open(parent)
                .map_err(|e| e.to_string())?; // BACKUP_SEMANTICS | OPEN_REPARSE_POINT
            if handle
                .metadata()
                .map_err(|e| e.to_string())?
                .file_attributes()
                & 0x400
                != 0
            {
                return Err("SDK directory has a reparse point".into());
            }
            pins.push(handle);
        }
        // Do not give AMD's dynamic effect discovery an untrusted sibling or
        // a local copy of a system dependency. Keep the installer directory dedicated.
        for entry in dir.read_dir().map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            if path
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("dll"))
            {
                let name = entry.file_name();
                if name.eq_ignore_ascii_case(UPSCALER) {
                    pins.push(verify(&path, UPSCALER_SHA)?);
                } else if !name.eq_ignore_ascii_case(LOADER) && !name.eq_ignore_ascii_case(EFFECT) {
                    return Err("unexpected DLL in FidelityFX directory".into());
                }
            }
        }
        let loader_path = dir.join(LOADER);
        let effect_path = dir.join(EFFECT);
        // Check BOTH before executing either one. Reject a basename collision
        // (Windows can bind a subsequent import to an already resident module).
        for (name, path, hash) in [
            (EFFECT, &effect_path, EFFECT_SHA),
            (LOADER, &loader_path, LOADER_SHA),
        ] {
            let basename = wide(Path::new(name));
            // SAFETY: read-only module lookup.
            if !unsafe { GetModuleHandleW(basename.as_ptr()) }.is_null() {
                return Err(format!("{name} is already resident before validation"));
            }
            pins.push(verify(path, hash)?);
        }
        let effect = open(&effect_path)?;
        let loader = open(&loader_path)?;
        let export = |name: &CStr| {
            // SAFETY: the pinned loader and a static NUL-terminated export name.
            unsafe { GetProcAddress(loader.0, name.as_ptr().cast()) }
                .map(|f| f as *const c_void)
                .ok_or_else(|| format!("missing loader export {}", name.to_string_lossy()))
        };
        macro_rules! get {
            ($name:literal, $t:ty) => {{
                // SAFETY: exact public export signature from SDK 2.4.0 ffx_api.h.
                unsafe { std::mem::transmute::<*const c_void, $t>(export($name)?) }
            }};
        }
        Ok(Self {
            create: get!(c"ffxCreateContext", Create),
            destroy: get!(c"ffxDestroyContext", Destroy),
            configure: get!(c"ffxConfigure", Configure),
            dispatch: get!(c"ffxDispatch", Dispatch),
            query: get!(c"ffxQuery", Query),
            dir,
            _effect: effect,
            _loader: loader,
            _pins: pins,
        })
    }

    /// A driver override/default can select a different algorithm. Check the exact
    /// bundled provider before create, override by ID, then query the *live* context.
    pub(super) fn offers(&self, device: &ID3D12Device, provider: Provider) -> bool {
        let mut count = 0;
        let mut versions = Versions {
            header: Header::new(GET_VERSIONS),
            effect: provider.effect,
            device: device.as_raw(),
            count: &mut count,
            ids: null_mut(),
            names: null_mut(),
        };
        // SAFETY: null context requests enumeration, both arrays absent for the count.
        if unsafe { (self.query)(null_mut(), &mut versions.header) } != OK
            || !(1..=64).contains(&count)
        {
            return false;
        }
        let mut ids = vec![0; count as usize];
        let mut names = vec![null(); count as usize];
        versions.ids = ids.as_mut_ptr();
        versions.names = names.as_mut_ptr();
        // SAFETY: capacity in count, matching writable ID and name arrays.
        if unsafe { (self.query)(null_mut(), &mut versions.header) } != OK
            || count as usize > ids.len()
        {
            return false;
        }
        ids.into_iter()
            .zip(names)
            .take(count as usize)
            .any(|(id, name)| provider.matches(id, name))
    }

    pub(super) fn interpolation_output(&self,mut proxy:Context)->Option<Resource>{
        #[repr(C)] struct Output {header:Header, resource:*mut Resource}
        let mut out=Resource::NONE;let mut q=Output{header:Header::new(0x0003_0004),resource:&mut out};
        // Query only. Unlike requesting an interpolation *list*, this does not
        // register commands or take ownership of the proxy's COM reference.
        (unsafe{(self.query)(&mut proxy,&mut q.header)}==OK && !out.resource.is_null()).then_some(out)
    }
    pub(super) fn active(&self, context: &mut Context, provider: Provider) -> bool {
        let mut actual = Actual {
            header: Header::new(GET_PROVIDER_VERSION),
            id: 0,
            name: null(),
        };
        // SAFETY: live context and writable version descriptor.
        unsafe {
            (self.query)(context, &mut actual.header) == OK
                && provider.matches(actual.id, actual.name)
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Provider {
    effect: u64,
    pub(super) id: u64,
    name: &'static CStr,
}
impl Provider {
    fn matches(self, id: u64, name: *const std::ffi::c_char) -> bool {
        // SAFETY: only called with a static, NUL-terminated name returned by the verified SDK.
        id == self.id && !name.is_null() && unsafe { CStr::from_ptr(name) } == self.name
    }
}
// SDK framegeneration/fsr3 providers; names AND IDs checked against the signed binary.
// These are algorithm/provider IDs, not the (newer) header/descriptor ABI versions.
pub(super) const GENERATOR: Provider = Provider {
    effect: CREATE_FRAMEGENERATION,
    id: 0xf600_0000_00c0_1006,
    name: c"3.1.6",
};
pub(super) const PROXY: Provider = Provider {
    effect: CREATE_SWAPCHAIN_FOR_HWND_DX12,
    id: 0xf65c_dd12_00c0_1007,
    name: c"3.1.7",
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pins_digest_algorithm_and_both_parts_of_provider_identity() {
        assert_eq!(
            sha256(b"abc").unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(GENERATOR.matches(GENERATOR.id, c"3.1.6".as_ptr()));
        assert!(!GENERATOR.matches(PROXY.id, c"3.1.6".as_ptr()));
        assert!(!GENERATOR.matches(GENERATOR.id, c"4.0.2".as_ptr()));
    }
}
