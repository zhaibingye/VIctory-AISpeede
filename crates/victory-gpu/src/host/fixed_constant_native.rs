//! Fixed root CBVs: replay the same closed consumer list twice. Only the data
//! changes, and neither the CPU nor a descriptor patch relays the GPU payload.

use super::{Host, compile, host, transition, wait_relay_fetch};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::DXGI_ADAPTER_FLAG_SOFTWARE;
use windows::Win32::System::Threading::CreateEventW;
use windows::core::{Interface, Owned, Result, s};

// Two 512-byte slots, with a full alignment unit before, between and after.
const CPU_AT: usize = 256;
const GPU_AT: usize = 1024;
const SHARED_BYTES: usize = 1792;
const GUARD: u8 = 0xcd;
const SOURCE_AT: usize = 52;
const LOGICAL: usize = 267; // Ends inside both a DWORD and a cbuffer register.
const SEEN: usize = LOGICAL.next_multiple_of(16);
const RESULT_BYTES: usize = 2 * SEEN;

const PRODUCE: &str = r#"
cbuffer Params : register(b0) { uint seed; };
RWByteAddressBuffer card : register(u0);
[RootSignature("RootConstants(num32BitConstants=1, b0), UAV(u0)")]
[numthreads(256, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    card.Store(4 * id.x, seed ^ (id.x * 0x01030507u));
}
"#;

const CONSUME: &str = r#"
cbuffer First : register(b0) { uint4 a[17]; };
cbuffer Second : register(b1) { uint4 b[17]; };
RWByteAddressBuffer result : register(u0);
[RootSignature("CBV(b0), CBV(b1), UAV(u0)")]
[numthreads(17, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    result.Store4(32 * id.x, a[id.x]);
    result.Store4(32 * id.x + 16, b[id.x]);
}
"#;

fn pipeline(host: &Host, source: &str) -> Result<(ID3D12RootSignature, ID3D12PipelineState)> {
    let code = compile(source, s!("main"), s!("cs_5_1"))?;
    // SAFETY: the compiled shader contains its root signature. Both the
    // signature and the bytecode outlive the call that borrows them.
    unsafe {
        let root: ID3D12RootSignature = host.device.CreateRootSignature(0, &code)?;
        let pso = host
            .device
            .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: code.as_ptr().cast(),
                    BytecodeLength: code.len(),
                },
                ..Default::default()
            })?;
        Ok((root, pso))
    }
}

// The logical slice of the producer's DWORD stream (little endian), not its
// 256-byte-rounded storage extent. Independent of either resource mapping.
fn payload(seed: u32) -> [u8; LOGICAL] {
    std::array::from_fn(|i| {
        let at = SOURCE_AT + i;
        (seed ^ (at as u32 / 4).wrapping_mul(0x0103_0507)).to_le_bytes()[at % 4]
    })
}

fn unavailable(reason: &str) -> Result<()> {
    assert!(
        std::env::var_os("VICTORY_REQUIRE_FIXED_CONSTANT").is_none_or(|v| v != "1"),
        "fixed constant hardware proof required: {reason}"
    );
    eprintln!("skipping fixed constant hardware proof: {reason}");
    Ok(())
}

#[test]
fn native_fixed_constant_cbvs_observe_fenced_generations() -> Result<()> {
    let Some(host) = host() else {
        return unavailable("no D3D12 host");
    };
    let Some(adapter) = &host.adapter else {
        return unavailable("cannot identify hardware adapter");
    };
    // SAFETY: plain queries of live COM objects.
    let desc = unsafe { adapter.GetDesc1()? };
    if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
        return unavailable("software adapter");
    }
    let Some((shared, mapped)) = host.shared_buffer(SHARED_BYTES as u64) else {
        // Device loss is not evidence of an unsupported heap.
        unsafe { host.device.GetDeviceRemovedReason()? };
        return unavailable("cannot create/map CUSTOM WRITE_BACK L0 buffer");
    };
    let card = host.uav_buffer(1024).expect("DEFAULT producer buffer");
    let result = host
        .uav_buffer(RESULT_BYTES as u64)
        .expect("DEFAULT shader result");
    let back = host
        .read_back_buffer(RESULT_BYTES as u64)
        .expect("shader result readback");
    let (produce_root, produce_pso) = pipeline(host, PRODUCE)?;
    let (consume_root, consume_pso) = pipeline(host, CONSUME)?;
    let (pa, producer) = host.make_prelude().expect("direct producer list");
    let (ca, consumer) = host.make_prelude().expect("direct consumer list");
    // SAFETY: private objects and in-bounds byte ranges. The consumer and its
    // allocator, roots, PSOs and resources survive both queue fence waits.
    let (fence, event) = unsafe {
        let mut heap = D3D12_HEAP_PROPERTIES::default();
        shared.GetHeapProperties(Some(&mut heap), None)?;
        assert_eq!(heap.Type, D3D12_HEAP_TYPE_CUSTOM);
        assert_eq!(heap.CPUPageProperty, D3D12_CPU_PAGE_PROPERTY_WRITE_BACK);
        assert_eq!(heap.MemoryPoolPreference, D3D12_MEMORY_POOL_L0);
        card.GetHeapProperties(Some(&mut heap), None)?;
        assert_eq!(heap.Type, D3D12_HEAP_TYPE_DEFAULT);
        assert_eq!(host.queue().GetDesc().Type, D3D12_COMMAND_LIST_TYPE_DIRECT);
        let base = shared.GetGPUVirtualAddress();
        assert_ne!(base, 0);
        assert_eq!(base % 256, 0);
        ca.Reset()?;
        consumer.Reset(&ca, &consume_pso)?;
        // The preceding producer in the same ExecuteCommandLists batch leaves
        // card in COPY_SOURCE. The fresh/decayed shared buffer promotes to COPY_DEST.
        consumer.CopyBufferRegion(
            &shared,
            GPU_AT as u64,
            &card,
            SOURCE_AT as u64,
            LOGICAL as u64,
        );
        consumer.ResourceBarrier(&[transition(
            &shared,
            D3D12_RESOURCE_STATE_COPY_DEST,
            D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER,
        )]);
        consumer.SetComputeRootSignature(&consume_root);
        consumer.SetComputeRootConstantBufferView(0, base + CPU_AT as u64);
        consumer.SetComputeRootConstantBufferView(1, base + GPU_AT as u64);
        consumer.SetComputeRootUnorderedAccessView(2, result.GetGPUVirtualAddress());
        consumer.Dispatch(1, 1, 1);
        consumer.ResourceBarrier(&[transition(
            &result,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
        )]);
        consumer.CopyBufferRegion(&back, 0, &result, 0, RESULT_BYTES as u64);
        consumer.Close()?; // No bindings or commands in this list change after this point.
        mapped.write_bytes(GUARD, SHARED_BYTES);
        let fence: ID3D12Fence = host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
        (fence, Owned::new(CreateEventW(None, false, false, None)?))
    };

    let seeds = [0xa18b_73c4, 0x5e74_8c3b]; // complements: every logical byte changes on reuse
    for generation in 0..2 {
        let cpu = payload(seeds[generation]);
        let gpu_seed = seeds[1 - generation];
        let sent = generation as u64 + 1;
        // SAFETY: no prior submission, or the previous wait below completed.
        // Only the logical CPU slot is written; no CPU upload to card/GPU_AT.
        unsafe {
            mapped
                .add(CPU_AT)
                .copy_from_nonoverlapping(cpu.as_ptr(), LOGICAL);
            pa.Reset()?;
            producer.Reset(&pa, &produce_pso)?;
            producer.SetComputeRootSignature(&produce_root);
            producer.SetComputeRoot32BitConstant(0, gpu_seed, 0);
            producer.SetComputeRootUnorderedAccessView(1, card.GetGPUVirtualAddress());
            producer.Dispatch(1, 1, 1);
            producer.ResourceBarrier(&[transition(
                &card,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
            producer.Close()?;
            host.queue()
                .ExecuteCommandLists(&[Some(producer.cast()?), Some(consumer.cast()?)]);
            host.queue().Signal(&fence, sent)?;
        }
        wait_relay_fetch(&fence, sent, *event)?; // also rejects the device-removal sentinel

        let mut expected = [GUARD; SHARED_BYTES];
        expected[CPU_AT..CPU_AT + LOGICAL].copy_from_slice(&cpu);
        expected[GPU_AT..GPU_AT + LOGICAL].copy_from_slice(&payload(gpu_seed));
        // SAFETY: both GPU writers have completed. Read back the dispatch,
        // not the constants, to prove the actual addresses the shader saw.
        let output = unsafe {
            let mut data = std::ptr::null_mut();
            back.Map(0, None, Some(&mut data))?;
            let bytes = data.cast::<[u8; RESULT_BYTES]>().read();
            back.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
            bytes
        };
        for (i, pair) in output.chunks_exact(32).enumerate() {
            for (lane, at) in [(0, CPU_AT), (16, GPU_AT)] {
                let start = at + 16 * i;
                assert_eq!(
                    pair[lane..lane + 16],
                    expected[start..start + 16],
                    "generation {sent}, CBV {at}, register {i}"
                );
            }
        }
        // Includes both slots' padding, the gap and both outer guards. No
        // slice of mapped memory is retained across submissions.
        // SAFETY: live, fenced mapping of SHARED_BYTES bytes.
        assert_eq!(
            unsafe { std::slice::from_raw_parts(mapped, SHARED_BYTES) },
            &expected,
            "generation {sent}, landing"
        );
    }
    Ok(())
}
