//! Regression for the completion check shared by the production Direct path
//! and readback. It needs no optional copy-packet implementation.

use super::{wait_for_fence, warp_adapter};
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::System::Threading::CreateEventW;
use windows::core::{Owned, Result};

#[test]
fn a_stale_wakeup_does_not_complete_direct_work() -> Result<()> {
    let adapter = warp_adapter()?;
    // SAFETY: an isolated software device, live fences and an event of our own.
    unsafe {
        let mut device = None;
        D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut device)?;
        let device: ID3D12Device = device.expect("D3D12CreateDevice returned a device");
        let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
            Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
            ..Default::default()
        })?;
        let gate: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
        let completed: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
        let event = Owned::new(CreateEventW(None, false, true, None)?);

        // The queue's signal is blocked; the event deliberately arrives early.
        queue.Wait(&gate, 1)?;
        queue.Signal(&completed, 1)?;
        let early = wait_for_fence(&completed, 1, *event);
        gate.Signal(1)?;
        wait_for_fence(&completed, 1, *event)?;
        assert!(early.is_err(), "a wakeup claimed a Direct fence had completed");
        assert_eq!(completed.GetCompletedValue(), 1);
    }
    Ok(())
}
