//! Pixel-level check of the heap sampler on real Direct3D.
use super::*;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, ID3DBlob};
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::{PCSTR, s};

const CODE: &str = r#"
#define RS "DescriptorTable(SRV(t0), visibility=SHADER_VISIBILITY_PIXEL), DescriptorTable(Sampler(s0, numDescriptors=2), visibility=SHADER_VISIBILITY_PIXEL)"
Texture2D<float4> image : register(t0);
SamplerState pointMip : register(s0);
SamplerState oldMip : register(s1);
[RootSignature(RS)] float4 vs(uint id : SV_VertexID) : SV_Position {
    return float4(float2((id << 1) & 2, id & 2) * float2(2, -2) + float2(-1, 1), 0, 1);
}
[RootSignature(RS)] float4 ps(float4 at : SV_Position) : SV_Target {
    // A 4x4 texture and 0.32 UV per pixel: fractional LOD between 0 and 0.5.
    float2 uv = float2(0.5, 0.5), dx = float2(0.32, 0), dy = float2(0, 0.32);
    return at.x < 1 ? image.SampleGrad(pointMip, uv, dx, dy) : image.SampleGrad(oldMip, uv, dx, dy);
}
"#;

fn compile(entry: PCSTR, target: PCSTR) -> windows::core::Result<ID3DBlob> {
    let mut code = None;
    // SAFETY: static source; valid out pointer.
    unsafe {
        D3DCompile(
            CODE.as_ptr().cast(),
            CODE.len(),
            s!("mip-fixture"),
            None,
            None,
            entry,
            target,
            0,
            0,
            &mut code,
            None,
        )?;
    }
    code.ok_or_else(windows::core::Error::empty)
}

#[test]
fn anisotropic_heap_sampler_no_longer_blends_point_mip_pixels() -> windows::core::Result<()> {
    let h = crate::host::host().expect("native D3D12 device");
    let d = &h.device;
    if !supports_point_mip(d) {
        eprintln!("not a point-mip pixel sample: Options19 not supported");
        return Ok(());
    }
    let vs = compile(s!("vs"), s!("vs_5_1"))?;
    let ps = compile(s!("ps"), s!("ps_5_1"))?;
    // SAFETY: each object and its descriptors remain alive through the real
    // Direct-queue completion; each resource starts in the specified state.
    unsafe {
        let root: ID3D12RootSignature = d.CreateRootSignature(
            0,
            std::slice::from_raw_parts(vs.GetBufferPointer().cast(), vs.GetBufferSize()),
        )?;
        let bytecode = |b: &ID3DBlob| D3D12_SHADER_BYTECODE {
            pShaderBytecode: b.GetBufferPointer(),
            BytecodeLength: b.GetBufferSize(),
        };
        let format = DXGI_FORMAT_R8G8B8A8_UNORM;
        let sample = DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        };
        let mut pd = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            VS: bytecode(&vs),
            PS: bytecode(&ps),
            SampleMask: u32::MAX,
            RasterizerState: D3D12_RASTERIZER_DESC {
                FillMode: D3D12_FILL_MODE_SOLID,
                CullMode: D3D12_CULL_MODE_NONE,
                ..Default::default()
            },
            PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
            NumRenderTargets: 1,
            SampleDesc: sample,
            ..Default::default()
        };
        pd.RTVFormats[0] = format;
        pd.BlendState.RenderTarget[0].RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8;
        let pso: ID3D12PipelineState = d.CreateGraphicsPipelineState(&pd)?;
        let tex = |width, height, mips| -> windows::core::Result<ID3D12Resource> {
            let mut r = None;
            d.CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_DEFAULT,
                    ..Default::default()
                },
                D3D12_HEAP_FLAG_NONE,
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                    Width: width,
                    Height: height,
                    DepthOrArraySize: 1,
                    MipLevels: mips,
                    Format: format,
                    SampleDesc: sample,
                    Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
                    ..Default::default()
                },
                D3D12_RESOURCE_STATE_RENDER_TARGET,
                None,
                &mut r,
            )?;
            r.ok_or_else(windows::core::Error::empty)
        };
        let image = tex(4, 4, 2)?;
        let output = tex(2, 1, 1)?;
        let heap = |kind, count| -> windows::core::Result<ID3D12DescriptorHeap> {
            d.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: kind,
                NumDescriptors: count,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })
        };
        let image_heap = heap(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, 1)?;
        d.CreateShaderResourceView(
            &image,
            None,
            image_heap.GetCPUDescriptorHandleForHeapStart(),
        );
        let samplers = heap(D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER, 2)?;
        let sam_at = samplers.GetCPUDescriptorHandleForHeapStart();
        let step = d.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER) as usize;
        let mut w = [0u32; 27];
        (w[1], w[2], w[3], w[13]) = (3, 3, 1, 8);
        w[10] = 1.0f32.to_bits();
        d.CreateSampler(&console_with_mips(&w, true), sam_at);
        d.CreateSampler(
            &console_with_mips(&w, false),
            D3D12_CPU_DESCRIPTOR_HANDLE {
                ptr: sam_at.ptr + step,
            },
        );
        let l = h.new_list()?;
        let cmds = &l.list;
        for (i, color) in [[1.0, 0.0, 0.0, 1.0], [0.0, 0.0, 1.0, 1.0]]
            .iter()
            .enumerate()
        {
            let view = D3D12_RENDER_TARGET_VIEW_DESC {
                Format: format,
                ViewDimension: D3D12_RTV_DIMENSION_TEXTURE2D,
                Anonymous: D3D12_RENDER_TARGET_VIEW_DESC_0 {
                    Texture2D: D3D12_TEX2D_RTV {
                        MipSlice: i as u32,
                        PlaneSlice: 0,
                    },
                },
            };
            cmds.ClearRenderTargetView(h.rtv(Some(&image), Some(&view)), color, None);
        }
        cmds.ResourceBarrier(&[crate::host::transition(
            &image,
            D3D12_RESOURCE_STATE_RENDER_TARGET,
            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
        )]);
        let rtv = h.rtv(Some(&output), None);
        cmds.OMSetRenderTargets(1, Some(&rtv), false, None);
        cmds.RSSetViewports(&[D3D12_VIEWPORT {
            Width: 2.0,
            Height: 1.0,
            MaxDepth: 1.0,
            ..Default::default()
        }]);
        cmds.RSSetScissorRects(&[windows::Win32::Foundation::RECT {
            left: 0,
            top: 0,
            right: 2,
            bottom: 1,
        }]);
        cmds.SetDescriptorHeaps(&[Some(image_heap.clone()), Some(samplers.clone())]);
        cmds.SetGraphicsRootSignature(&root);
        cmds.SetGraphicsRootDescriptorTable(0, image_heap.GetGPUDescriptorHandleForHeapStart());
        cmds.SetGraphicsRootDescriptorTable(1, samplers.GetGPUDescriptorHandleForHeapStart());
        cmds.SetPipelineState(&pso);
        cmds.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        cmds.DrawInstanced(3, 1, 0, 0);
        cmds.ResourceBarrier(&[crate::host::transition(
            &output,
            D3D12_RESOURCE_STATE_RENDER_TARGET,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
        )]);
        let (back, footprint) =
            crate::capture::read_back(d, cmds, &output).expect("output readback");
        l.close();
        h.execute(&[&l]);
        d.GetDeviceRemovedReason()?;
        let mut p = std::ptr::null_mut();
        back.Map(0, None, Some(&mut p))?;
        let rgb: [u8; 8] =
            std::slice::from_raw_parts(p.cast::<u8>().add(footprint.Offset as usize), 8)
                .try_into()
                .unwrap();
        back.Unmap(0, None);
        assert_eq!(&rgb[..4], &[255, 0, 0, 255]);
        assert!(
            rgb[4] > 20
                && rgb[4] < 235
                && rgb[6] > 20
                && rgb[6] < 235
                && rgb[5] == 0
                && rgb[7] == 255,
            "old mip should blend red and blue: {rgb:?}"
        );
        eprintln!("point vs old mip pixels: {rgb:?}");
    }
    if let Some(text) = h.log_messages() {
        panic!("D3D12 fixture: {text}");
    }
    Ok(())
}
