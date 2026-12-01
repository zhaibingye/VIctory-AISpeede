//! C ABI subset of GPUOpen FidelityFX-SDK v2.4.0 for x64 DX12.
use std::ffi::c_void;
use windows::Win32::{
    Foundation::HWND,
    Graphics::{
        Direct3D12::*,
        Dxgi::{Common::*, DXGI_SWAP_CHAIN_DESC1},
    },
};
use windows::core::Interface;

// Structure types (ffx_api.h, ffx_framegeneration.h, ffx_api_dx12.h,
// ffx_api_framegeneration_dx12.h of FidelityFX SDK 2.4.0).
pub(super) const CREATE_BACKEND_DX12: u64 = 0x0000_0002;
pub(super) const CREATE_FRAMEGENERATION: u64 = 0x0002_0001;
pub(super) const CONFIGURE_FRAMEGENERATION: u64 = 0x0002_0002;
pub(super) const DISPATCH_PREPARE_V2: u64 = 0x0002_000c;
pub(super) const CREATE_FRAMEGENERATION_VERSION: u64 = 0x0002_000e;
pub(super) const CREATE_SWAPCHAIN_FOR_HWND_DX12: u64 = 0x0003_0006;
pub(super) const CREATE_SWAPCHAIN_VERSION_DX12: u64 = 0x0003_000b;
pub(super) const DISPATCH_WAIT_FOR_PRESENTS_DX12: u64 = 0x0003_0007;
/// The versions our structures are those of.
pub(super) const FRAMEGENERATION_VERSION: u32 = (4 << 22) | 2;
pub(super) const SWAPCHAIN_VERSION: u32 = 4 << 22;

// Frame generation context creation flags.
pub(super) const FG_DISPLAY_RESOLUTION_MV: u32 = 1 << 1;
pub(super) const FG_MV_JITTER_CANCELLATION: u32 = 1 << 2;
pub(super) const FG_DEPTH_INVERTED: u32 = 1 << 3;
pub(super) const FG_DEPTH_INFINITE: u32 = 1 << 4;
pub(super) const FG_HIGH_DYNAMIC_RANGE: u32 = 1 << 5;

// Resource states and types.
pub(super) const STATE_COMMON: u32 = 1 << 0;
pub(super) const STATE_UNORDERED_ACCESS: u32 = 1 << 1;
pub(super) const STATE_COMPUTE_READ: u32 = 1 << 2;
pub(super) const STATE_PIXEL_READ: u32 = 1 << 3;
pub(super) const STATE_COPY_SRC: u32 = 1 << 4;
pub(super) const STATE_COPY_DEST: u32 = 1 << 5;
pub(super) const STATE_RENDER_TARGET: u32 = 1 << 8;
pub(super) const STATE_DEPTH_ATTACHMENT: u32 = 1 << 9;
pub(super) const TYPE_TEXTURE2D: u32 = 2;
pub(super) const USAGE_UAV: u32 = 1 << 1;
pub(super) const USAGE_DEPTHTARGET: u32 = 1 << 2;
pub(super) const USAGE_STENCILTARGET: u32 = 1 << 5;

pub(super) const OK: u32 = 0;

#[repr(C)]
pub(super) struct Header {
    pub(super) kind: u64,
    pub(super) next: *mut Header,
}

impl Header {
    pub(super) fn new(kind: u64) -> Self {
        Header {
            kind,
            next: std::ptr::null_mut(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct Dims {
    pub(super) width: u32,
    pub(super) height: u32,
}

impl From<[u32; 2]> for Dims {
    fn from([width, height]: [u32; 2]) -> Self {
        Dims { width, height }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct Floats {
    pub(super) x: f32,
    pub(super) y: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct Rect {
    pub(super) left: i32,
    pub(super) top: i32,
    pub(super) width: i32,
    pub(super) height: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct ResourceDescription {
    pub(super) kind: u32,
    pub(super) format: u32,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) depth: u32,
    pub(super) mip_count: u32,
    pub(super) flags: u32,
    pub(super) usage: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Resource {
    pub(super) resource: *mut c_void,
    pub(super) description: ResourceDescription,
    pub(super) state: u32,
}

impl Resource {
    pub(super) const NONE: Resource = Resource {
        resource: std::ptr::null_mut(),
        description: ResourceDescription {
            kind: 0,
            format: 0,
            width: 0,
            height: 0,
            depth: 0,
            mip_count: 0,
            flags: 0,
            usage: 0,
        },
        state: STATE_COMMON,
    };

    /// `ffxApiGetResourceDX12` of a 2D texture in D3D12 state `state`.
    pub(super) fn texture(texture: &ID3D12Resource, ffx_state: u32) -> Option<Resource> {
        // SAFETY: a live resource.
        let desc = unsafe { texture.GetDesc() };
        if desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
            || desc.SampleDesc.Count != 1
            || desc.DepthOrArraySize != 1
            || desc.Width == 0
            || desc.Height == 0
            || desc.Width > u64::from(u32::MAX)
            || desc
                .Flags
                .contains(D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE)
            || surface_format(desc.Format) == 0
        {
            return None;
        }
        let usage = match desc.Format {
            DXGI_FORMAT_D16_UNORM | DXGI_FORMAT_D32_FLOAT => USAGE_DEPTHTARGET,
            DXGI_FORMAT_D24_UNORM_S8_UINT | DXGI_FORMAT_D32_FLOAT_S8X24_UINT => {
                USAGE_DEPTHTARGET | USAGE_STENCILTARGET
            }
            _ => 0,
        } | if desc
            .Flags
            .contains(D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS)
        {
            USAGE_UAV
        } else {
            0
        };
        Some(Resource {
            resource: texture.as_raw(),
            description: ResourceDescription {
                kind: TYPE_TEXTURE2D,
                format: surface_format(desc.Format),
                width: desc.Width as u32,
                height: desc.Height,
                depth: u32::from(desc.DepthOrArraySize),
                mip_count: u32::from(desc.MipLevels),
                flags: 0,
                usage,
            },
            state: ffx_state,
        })
    }
}

#[repr(C)]
pub(super) struct CreateSwapChainForHwnd {
    pub(super) header: Header,
    pub(super) swap_chain: *mut *mut c_void,
    pub(super) hwnd: HWND,
    pub(super) desc: *mut DXGI_SWAP_CHAIN_DESC1,
    pub(super) fullscreen: *const c_void,
    pub(super) factory: *mut c_void,
    pub(super) queue: *mut c_void,
}

#[repr(C)]
pub(super) struct Version {
    pub(super) header: Header,
    pub(super) version: u32,
}

#[repr(C)]
pub(super) struct CreateFrameGeneration {
    pub(super) header: Header,
    pub(super) flags: u32,
    pub(super) display_size: Dims,
    pub(super) max_render_size: Dims,
    pub(super) back_buffer_format: u32,
}

#[repr(C)]
pub(super) struct CreateBackend {
    pub(super) header: Header,
    pub(super) device: *mut c_void,
}

pub(super) type FrameGenerationCallback =
    unsafe extern "C" fn(params: *mut Generate, user: *mut c_void) -> u32;

#[repr(C)]
pub(super) struct ConfigureFrameGeneration {
    pub(super) header: Header,
    pub(super) swap_chain: *mut c_void,
    pub(super) present_callback: *const c_void,
    pub(super) present_callback_user: *mut c_void,
    pub(super) frame_generation_callback: Option<FrameGenerationCallback>,
    pub(super) frame_generation_callback_user: *mut c_void,
    pub(super) frame_generation_enabled: bool,
    pub(super) allow_async_workloads: bool,
    pub(super) hudless_color: Resource,
    pub(super) flags: u32,
    pub(super) only_present_generated: bool,
    pub(super) generation_rect: Rect,
    pub(super) frame_id: u64,
}

#[repr(C)]
pub(super) struct PrepareV2 {
    pub(super) header: Header,
    pub(super) frame_id: u64,
    pub(super) flags: u32,
    pub(super) command_list: *mut c_void,
    pub(super) render_size: Dims,
    pub(super) jitter_offset: Floats,
    pub(super) motion_vector_scale: Floats,
    pub(super) frame_time_delta: f32,
    pub(super) reset: bool,
    pub(super) camera_near: f32,
    pub(super) camera_far: f32,
    pub(super) camera_fov_angle_vertical: f32,
    pub(super) view_space_to_meters_factor: f32,
    pub(super) depth: Resource,
    pub(super) motion_vectors: Resource,
    pub(super) camera_position: [f32; 3],
    pub(super) camera_up: [f32; 3],
    pub(super) camera_right: [f32; 3],
    pub(super) camera_forward: [f32; 3],
}

pub(super) type Context = *mut c_void;
pub(super) type Create =
    unsafe extern "C" fn(context: *mut Context, desc: *mut Header, memory: *const c_void) -> u32;
pub(super) type Destroy = unsafe extern "C" fn(context: *mut Context, memory: *const c_void) -> u32;
pub(super) type Configure = unsafe extern "C" fn(context: *mut Context, desc: *const Header) -> u32;
pub(super) type Dispatch = unsafe extern "C" fn(context: *mut Context, desc: *const Header) -> u32;

pub(super) type Query = unsafe extern "C" fn(context: *mut Context, desc: *mut Header) -> u32;

pub(super) const GET_VERSIONS: u64 = 4;
pub(super) const OVERRIDE_VERSION: u64 = 5;
pub(super) const GET_PROVIDER_VERSION: u64 = 6;
pub(super) const DISPATCH_GENERATE: u64 = 0x0002_0003;

#[repr(C)]
pub(super) struct Versions {
    pub(super) header: Header,
    pub(super) effect: u64,
    pub(super) device: *mut c_void,
    pub(super) count: *mut u64,
    pub(super) ids: *mut u64,
    pub(super) names: *mut *const std::ffi::c_char,
}
#[repr(C)]
pub(super) struct Override {
    pub(super) header: Header,
    pub(super) id: u64,
}
#[repr(C)]
pub(super) struct Actual {
    pub(super) header: Header,
    pub(super) id: u64,
    pub(super) name: *const std::ffi::c_char,
}
#[repr(C)]
pub(super) struct Generate {
    pub(super) header: Header,
    pub(super) list: *mut c_void,
    pub(super) color: Resource,
    pub(super) outputs: [Resource; 4],
    pub(super) count: u32,
    pub(super) reset: bool,
    pub(super) transfer: u32,
    pub(super) luminance: [f32; 2],
    pub(super) rect: Rect,
    pub(super) id: u64,
}

// Exact inverse of ffxGetDX12StateFromResourceState, NOT a bitwise translation:
// in particular, DEPTH_ATTACHMENT is DEPTH_WRITE, never DEPTH_READ.
pub(super) fn ffx_state(state: u32) -> Option<u32> {
    let s = D3D12_RESOURCE_STATES(state as i32);
    Some(match s {
        D3D12_RESOURCE_STATE_COMMON => STATE_COMMON,
        D3D12_RESOURCE_STATE_GENERIC_READ => STATE_COPY_SRC | STATE_COMPUTE_READ,
        D3D12_RESOURCE_STATE_UNORDERED_ACCESS => STATE_UNORDERED_ACCESS,
        D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE => STATE_COMPUTE_READ,
        D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE => STATE_PIXEL_READ,
        D3D12_RESOURCE_STATE_COPY_SOURCE => STATE_COPY_SRC,
        D3D12_RESOURCE_STATE_COPY_DEST => STATE_COPY_DEST,
        D3D12_RESOURCE_STATE_RENDER_TARGET => STATE_RENDER_TARGET,
        D3D12_RESOURCE_STATE_DEPTH_WRITE => STATE_DEPTH_ATTACHMENT,
        _ if s
            == (D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE
                | D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE) =>
        {
            STATE_PIXEL_READ | STATE_COMPUTE_READ
        }
        _ => return None,
    })
}
/// `ffxApiGetSurfaceFormatDX12`.
pub(super) fn surface_format(format: DXGI_FORMAT) -> u32 {
    match format {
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
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn layouts_match_the_headers() {
        // x64 sizes of the C structures (FidelityFX SDK 2.4.0 headers).
        assert_eq!(size_of::<Header>(), 16);
        assert_eq!(size_of::<ResourceDescription>(), 32);
        assert_eq!(size_of::<Resource>(), 48);
        assert_eq!(size_of::<CreateFrameGeneration>(), 40);
        assert_eq!(size_of::<CreateSwapChainForHwnd>(), 64);
        assert_eq!(
            std::mem::offset_of!(ConfigureFrameGeneration, hudless_color),
            64
        );
        assert_eq!(
            std::mem::offset_of!(ConfigureFrameGeneration, generation_rect),
            120
        );
        assert_eq!(
            std::mem::offset_of!(ConfigureFrameGeneration, frame_id),
            136
        );
        assert_eq!(size_of::<ConfigureFrameGeneration>(), 144);
        assert_eq!(std::mem::offset_of!(PrepareV2, command_list), 32);
        assert_eq!(std::mem::offset_of!(PrepareV2, frame_time_delta), 64);
        assert_eq!(std::mem::offset_of!(PrepareV2, camera_near), 72);
        assert_eq!(std::mem::offset_of!(PrepareV2, depth), 88);
        assert_eq!(std::mem::offset_of!(PrepareV2, camera_position), 184);
        assert_eq!(size_of::<PrepareV2>(), 232);
        assert_eq!(size_of::<Versions>(), 56);
        assert_eq!(size_of::<Override>(), 24);
        assert_eq!(size_of::<Actual>(), 32);
        assert_eq!(size_of::<Generate>(), 312);
        assert_eq!(std::mem::offset_of!(Generate, count), 264);
        assert_eq!(std::mem::offset_of!(Generate, id), 304);
    }

    #[test]
    fn states_round_trip_exactly_or_not_at_all() {
        assert_eq!(ffx_state(0xc0), Some(STATE_COMPUTE_READ | STATE_PIXEL_READ));
        assert_eq!(ffx_state(0x10), Some(STATE_DEPTH_ATTACHMENT));
        assert_eq!(ffx_state(0x20), None);
        assert_eq!(ffx_state(0xe0), None);
        assert_eq!(surface_format(DXGI_FORMAT_UNKNOWN), 0);
    }
}
