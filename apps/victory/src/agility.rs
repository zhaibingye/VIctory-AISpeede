//! App-local Agility SDK selection for every D3D12 caller in this process,
//! including the adapter probe, the host renderer and third-party SDKs.
//! The Windows D3D12.dll loader reads these exports before device creation.

use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;

use anyhow::{Context, Result, ensure};
use windows::Win32::Foundation::E_INVALIDARG;
use windows::Win32::Graphics::{Direct3D::D3D_FEATURE_LEVEL_12_0, Direct3D12::*};
use windows::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW};
use windows::core::{PCWSTR, w};

// Microsoft.Direct3D.D3D12 1.620.2. Keep in sync with scripts/pack/stage-agility.ps1.
#[unsafe(no_mangle)]
pub static D3D12SDKVersion: u32 = 620;

// ABI: const char *, not an inline array or a Rust slice. Relative to victory.exe.
#[unsafe(no_mangle)]
pub static D3D12SDKPath: &u8 = &b".\\D3D12\\\0"[0];

pub(super) fn check(debug_layer: bool) -> Result<()> {
    // SAFETY: valid COM out-pointers; debug is enabled only before creating the device.
    let device = unsafe {
        if debug_layer {
            let mut debug: Option<ID3D12Debug> = None;
            D3D12GetDebugInterface(&mut debug).context("无法加载 D3D12 调试层")?;
            debug.context("D3D12 未返回调试接口")?.EnableDebugLayer();
        }
        let mut device: Option<ID3D12Device> = None;
        D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device).context(
            "无法创建 D3D12 设备；请保留 victory.exe 同级的 D3D12 目录，并检查 Windows 更新和显卡驱动",
        )?;
        device.context("D3D12 未返回设备")?
    };
    println!(
        "D3D12Core.dll: {}",
        module_path(w!("D3D12Core.dll"))?.to_string_lossy()
    );
    if debug_layer {
        println!(
            "d3d12SDKLayers.dll: {}",
            module_path(w!("d3d12SDKLayers.dll"))?.to_string_lossy()
        );
    }
    let model = shader_model(&device).context("无法查询 Shader Model")?;
    println!("Shader Model: {}.{}", model.0 >> 4, model.0 & 0xf);
    ensure!(
        model.0 >= D3D_SHADER_MODEL_6_6.0,
        "默认适配器低于 Shader Model 6.6；请更新显卡驱动或使用支持该能力的适配器"
    );
    Ok(())
}

fn module_path(name: PCWSTR) -> Result<OsString> {
    let mut path = vec![0; 32768];
    // SAFETY: names are static NUL-terminated strings. The caller keeps the D3D12
    // device alive while reading the path; the module handle is only borrowed.
    let length = unsafe {
        let module = GetModuleHandleW(name).context("找不到已加载的 D3D12 模块")?;
        GetModuleFileNameW(Some(module), &mut path) as usize
    };
    ensure!(
        length != 0 && length < path.len(),
        "无法读取 D3D12 模块路径"
    );
    Ok(OsString::from_wide(&path[..length]))
}

fn shader_model(device: &ID3D12Device) -> windows::core::Result<D3D_SHADER_MODEL> {
    let mut requested = D3D_SHADER_MODEL_6_9;
    loop {
        let mut model = D3D12_FEATURE_DATA_SHADER_MODEL {
            HighestShaderModel: requested,
        };
        // SAFETY: the feature and buffer type/size match.
        let result = unsafe {
            device.CheckFeatureSupport(
                D3D12_FEATURE_SHADER_MODEL,
                (&raw mut model).cast(),
                size_of_val(&model) as u32,
            )
        };
        match result {
            Ok(()) => return Ok(model.HighestShaderModel),
            // Older runtimes reject enumerants they don't know rather than negotiating them.
            Err(err) if err.code() == E_INVALIDARG && requested != D3D_SHADER_MODEL_5_1 => {
                requested = if requested == D3D_SHADER_MODEL_6_0 {
                    D3D_SHADER_MODEL_5_1
                } else {
                    D3D_SHADER_MODEL(requested.0 - 1)
                };
            }
            Err(err) => return Err(err),
        }
    }
}
