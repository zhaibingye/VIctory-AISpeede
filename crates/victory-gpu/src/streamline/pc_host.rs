//! Xbox → native DX12 bridge for the PC FidelityFX upscaler. No second device or queue.
//! Based on Marvisak/VIctory #2751 and `streamline/fsr.rs` in VIctory-NVIDIA (GPL-3.0-or-later).
use super::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::IUnknown;

/// Verify trust offline with the existing system verifier, then require the *signer*,
/// not a PE version string or just any certificate in the signature, to be AMD. The
/// caller holds the same file against replacement through both checks and mapping.
pub fn verify_amd_signature(path: &Path) -> Result<(), String> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Security::Cryptography::*;
    super::verify_signature(path)?;
    let path = super::wide(path);
    let (mut store, mut msg) = (null_mut(), null_mut());
    let mut encoding = 0;
    // SAFETY: inspect only the embedded Authenticode message in the verified file.
    if unsafe {
        CryptQueryObject(
            CERT_QUERY_OBJECT_FILE,
            path.as_ptr().cast(),
            CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED,
            CERT_QUERY_FORMAT_FLAG_BINARY,
            0,
            &mut encoding,
            null_mut(),
            null_mut(),
            &mut store,
            &mut msg,
            null_mut(),
        )
    } == 0
    {
        return Err("PC 升频 DLL 没有可识别的内嵌 Authenticode 签名".into());
    }
    // SAFETY: valid message/store handles for the whole block; passing the signer's
    // issuer + serial selects its leaf, not another (possibly unrelated) certificate.
    let amd = unsafe {
        let mut len = 0;
        let valid = if CryptMsgGetParam(msg, CMSG_SIGNER_CERT_INFO_PARAM, 0, null_mut(), &mut len)
            != 0
            && (size_of::<CERT_INFO>()..=65536).contains(&(len as usize))
        {
            let mut info = vec![0usize; (len as usize).div_ceil(size_of::<usize>())];
            if CryptMsgGetParam(
                msg,
                CMSG_SIGNER_CERT_INFO_PARAM,
                0,
                info.as_mut_ptr().cast(),
                &mut len,
            ) != 0
            {
                let cert = CertFindCertificateInStore(
                    store,
                    encoding,
                    0,
                    CERT_FIND_SUBJECT_CERT,
                    info.as_ptr().cast(),
                    null(),
                );
                if !cert.is_null() {
                    let mut name = [0u16; 256];
                    let n = CertGetNameStringW(
                        cert,
                        CERT_NAME_ATTR_TYPE,
                        0,
                        szOID_ORGANIZATION_NAME.cast(),
                        name.as_mut_ptr(),
                        name.len() as u32,
                    ) as usize;
                    CertFreeCertificateContext(cert);
                    (2..name.len()).contains(&n)
                        && amd_organization(&String::from_utf16_lossy(&name[..n - 1]))
                } else {
                    false
                }
            } else {
                false
            }
        } else {
            false
        };
        CryptMsgClose(msg);
        CertCloseStore(store, 0);
        valid
    };
    if amd {
        Ok(())
    } else {
        Err("升频 DLL 的签名发布者不是 AMD".into())
    }
}

fn amd_organization(name: &str) -> bool {
    [
        "Advanced Micro Devices, Inc.",
        "Advanced Micro Devices Inc.",
        "Advanced Micro Devices, Inc",
        "Advanced Micro Devices Inc",
    ]
    .iter()
    .any(|org| name.eq_ignore_ascii_case(org))
}

/// Borrowed from the process-lifetime renderer. Only call on an actual execution request.
pub fn host_upscale_device() -> Option<*mut c_void> {
    Some(crate::host::host()?.device.as_raw())
}

/// Note inputs after a PC or compatible guest dispatch was accepted. Each FG backend
/// attaches its note to the guest list and publishes it only on actual submission.
pub fn note_pc_inputs(up: &Upscale) {
    if !upscaling() && FG_READY.load(Acquire) {
        // DLSS-G without DLSS-SR: upscale only records a note in this configuration.
        let _ = super::upscale(up);
    } else {
        super::note_fsr_inputs(up);
    }
}

/// A native resource, valid only inside the synchronous SDK recording callback. `description`
/// is FfxApiResourceDescription, derived from the native texture, not copied from the Xbox ABI.
#[derive(Clone, Copy)]
pub struct PcTexture {
    pub raw: *mut c_void,
    pub description: [u32; 8],
}

// Thin lists can run after the caller returns. Keep the *title wrapper* (used by alias,
// upload and state tracking) as well as its exact host copy until recording finishes.
struct Pinned {
    _title: IUnknown,
    copy: Arc<crate::resource::HostTexture>,
    wanted: u32,
    description: [u32; 8],
}
// SAFETY: validated runtime resource wrappers use atomic COM reference counts;
// D3D12 resource interfaces and HostTexture are free-threaded.
unsafe impl Send for Pinned {}

fn pins(up: &Upscale) -> Result<[Option<Pinned>; 7], &'static str> {
    let mut pins: [Option<Pinned>; 7] = Default::default();
    if up.list.is_null() || up.camera.render.contains(&0) || up.camera.output.contains(&0) {
        return Err("缺少命令列表或升频尺寸无效");
    }
    for (i, &(resource, state)) in up.resources.iter().enumerate() {
        if resource.is_null() {
            if matches!(i, COLOUR | DEPTH | MOTION | OUTPUT) {
                return Err("缺少颜色、深度、运动矢量或输出纹理");
            }
            continue;
        }
        if !crate::resource::is_resource(resource) {
            return Err("升频输入不是运行时管理的纹理");
        }
        let Some(copy) = crate::resource::host_copy(resource) else {
            return Err("升频纹理没有宿主副本");
        };
        let wanted = plan::host_state(state).ok_or("无法转换 FidelityFX 资源状态")?;
        if crate::host::legal_state(&copy.texture, wanted) != wanted {
            return Err("宿主纹理不支持声明的资源状态");
        }
        // SAFETY: our live native texture.
        let d = unsafe { copy.texture.GetDesc() };
        let size = [
            u32::try_from(d.Width).map_err(|_| "纹理宽度超出限制")?,
            d.Height,
        ];
        let needed = match i {
            OUTPUT => up.camera.output,
            MOTION => up.camera.motion_size(),
            EXPOSURE => [1, 1],
            _ => up.camera.render,
        };
        if d.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
            || d.DepthOrArraySize != 1
            || d.SampleDesc.Count != 1
            || size[0] < needed[0]
            || size[1] < needed[1]
        {
            return Err("升频纹理尺寸、层数或采样数不兼容");
        }
        let uav = d.Flags.contains(D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
        if (i == OUTPUT && !uav)
            || (i != OUTPUT && d.Flags.contains(D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE))
        {
            return Err("宿主纹理不支持所需的着色器读写");
        }
        if pins
            .iter()
            .flatten()
            .any(|p| p.copy.texture == copy.texture && (i == OUTPUT || wanted != p.wanted))
        {
            return Err("同一纹理不能作为升频的输入和输出，或同时处于两种状态");
        }
        let format = surface_format(d.Format).ok_or("PC FidelityFX 无法描述宿主纹理格式")?;
        let depth = d.Flags.contains(D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL);
        let stencil = matches!(
            d.Format,
            DXGI_FORMAT_R24G8_TYPELESS
                | DXGI_FORMAT_D24_UNORM_S8_UINT
                | DXGI_FORMAT_R32G8X24_TYPELESS
                | DXGI_FORMAT_D32_FLOAT_S8X24_UINT
        );
        let usage = (u32::from(uav) << 1) | (u32::from(depth) << 2) | (u32::from(stencil) << 5);
        let raw = resource.cast_mut().cast();
        // SAFETY: is_resource checked the vtable; its first three slots are IUnknown.
        // Clone borrows the caller's reference, AddRefs once and later uses its real Release.
        let title = unsafe { IUnknown::from_raw_borrowed(&raw) }
            .unwrap()
            .clone();
        pins[i] = Some(Pinned {
            _title: title,
            copy,
            wanted,
            description: [2, format, size[0], size[1], 1, d.MipLevels.into(), 0, usage],
        });
    }
    Ok(pins)
}

/// On success the dispatch occupies this place in the guest list (including thin lists).
/// A pre-recording refusal can fall back on the guest thread. A failure *inside* the native
/// SDK can leave partial commands/transitions: do not submit that list or pretend it succeeded.
pub fn record_host_upscale<T: Send + Sync + 'static>(
    up: Upscale,
    context: Arc<T>,
    record: impl FnOnce(&T, *mut c_void, [Option<PcTexture>; 7]) -> u32 + Send + 'static,
) -> Result<(), &'static str> {
    let pinned = pins(&up)?;
    if !crate::list::external(
        up.list,
        Box::new(move |host| {
            let up = &up; // keep the Send wrapper intact across deferred translation
            let mut textures = [None; 7];
            for (i, pin) in pinned.iter().enumerate() {
                let Some(pin) = pin else { continue };
                let resource = up.resources[i].0;
                if i != OUTPUT && crate::external::prepare_input(host, resource).is_none() {
                    crate::host::fail(format_args!(
                        "PC FidelityFX：被持有的输入无法准备；请关闭 PC 升频后重新启动"
                    ));
                }
                let Some((native, actual)) =
                    crate::external::host_texture(host, resource, pin.wanted)
                else {
                    crate::host::fail(format_args!("PC FidelityFX：被持有的宿主纹理已失效"));
                };
                if actual != pin.wanted || native != pin.copy.texture {
                    crate::host::fail(format_args!(
                        "PC FidelityFX：录制时的宿主纹理或状态与预检不一致"
                    ));
                }
                textures[i] = Some(PcTexture {
                    raw: native.as_raw(),
                    description: pin.description,
                });
            }
            let code = record(&context, host.list.as_raw(), textures);
            if code != 0 {
                crate::host::fail(format_args!(
                    "PC FidelityFX：宿主 ffxDispatch 失败（{code}），为避免提交资源状态未知的命令，已停止运行。请关闭 PC 升频后重新启动"
                ));
            }
            // The SDK returns external textures to their declared states, which host_texture
            // installed on this list. The renderer keeps those exact copies through its fence.
            crate::external::output_written(up.resources[OUTPUT].0);
            // Deferred steps remain on the detached host list until its fenced reset (also
            // correct if the list is abandoned, submitted later, or the title destroys its
            // context before submission). No global flush or guessed frame-count delay.
            host.defer_host(move || {
                // A following FG note on this very list may still resolve the
                // guest wrappers when thin translation continues.
                let _keep_until_list_reset = (&context, &pinned);
            });
            true // native root tables/PSO may have changed: replay the guest bindings
        }),
    ) {
        return Err("无法在游戏的命令列表上记录升频");
    }
    Ok(())
}

/// `ffxApiGetSurfaceFormatDX12` (SDK 2.x). Unknown formats are refused, never guessed.
fn surface_format(format: DXGI_FORMAT) -> Option<u32> {
    Some(match format {
        DXGI_FORMAT_R32G32B32A32_TYPELESS => 1,
        DXGI_FORMAT_R32G32B32A32_UINT => 2,
        DXGI_FORMAT_R32G32B32A32_FLOAT => 3,
        DXGI_FORMAT_R16G16B16A16_FLOAT => 4,
        DXGI_FORMAT_R32G32_FLOAT => 6,
        DXGI_FORMAT_R8_UINT
        | DXGI_FORMAT_X32_TYPELESS_G8X24_UINT
        | DXGI_FORMAT_X24_TYPELESS_G8_UINT => 7,
        DXGI_FORMAT_R32_UINT
        | DXGI_FORMAT_R24G8_TYPELESS
        | DXGI_FORMAT_D24_UNORM_S8_UINT
        | DXGI_FORMAT_R24_UNORM_X8_TYPELESS => 8,
        DXGI_FORMAT_R8G8B8A8_TYPELESS => 9,
        DXGI_FORMAT_R8G8B8A8_UNORM => 10,
        DXGI_FORMAT_R8G8B8A8_SNORM => 11,
        DXGI_FORMAT_R8G8B8A8_UNORM_SRGB => 12,
        DXGI_FORMAT_B8G8R8A8_TYPELESS => 13,
        DXGI_FORMAT_B8G8R8A8_UNORM => 14,
        DXGI_FORMAT_B8G8R8A8_UNORM_SRGB => 15,
        DXGI_FORMAT_R11G11B10_FLOAT => 16,
        DXGI_FORMAT_R10G10B10A2_UNORM => 17,
        DXGI_FORMAT_R16G16_FLOAT => 18,
        DXGI_FORMAT_R16G16_UINT => 19,
        DXGI_FORMAT_R16_FLOAT => 21,
        DXGI_FORMAT_R16_UINT => 22,
        DXGI_FORMAT_R16_UNORM | DXGI_FORMAT_D16_UNORM => 23,
        DXGI_FORMAT_R16_SNORM => 24,
        DXGI_FORMAT_R8_UNORM | DXGI_FORMAT_A8_UNORM => 25,
        DXGI_FORMAT_R8G8_UNORM => 26,
        DXGI_FORMAT_R8G8_UINT => 27,
        DXGI_FORMAT_R32_FLOAT
        | DXGI_FORMAT_D32_FLOAT
        | DXGI_FORMAT_R32G8X24_TYPELESS
        | DXGI_FORMAT_D32_FLOAT_S8X24_UINT
        | DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS => 28,
        DXGI_FORMAT_R9G9B9E5_SHAREDEXP => 29,
        DXGI_FORMAT_R16G16B16A16_TYPELESS => 30,
        DXGI_FORMAT_R32G32_TYPELESS => 31,
        DXGI_FORMAT_R10G10B10A2_TYPELESS => 32,
        DXGI_FORMAT_R16G16_TYPELESS => 33,
        DXGI_FORMAT_R16_TYPELESS => 34,
        DXGI_FORMAT_R8_TYPELESS => 35,
        DXGI_FORMAT_R8G8_TYPELESS => 36,
        DXGI_FORMAT_R32_TYPELESS => 37,
        DXGI_FORMAT_R8_SNORM => 39,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checks_publisher_exactly_and_rejects_unknown_texture_formats() {
        assert!(amd_organization("Advanced Micro Devices, Inc."));
        assert!(!amd_organization("Advanced Micro Devices Inc. Service LLC"));
        assert!(!amd_organization("Microsoft Corporation"));
        assert_eq!(surface_format(DXGI_FORMAT_R16G16_FLOAT), Some(18));
        assert_eq!(surface_format(DXGI_FORMAT_UNKNOWN), None);
    }
}
