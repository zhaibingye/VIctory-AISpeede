//! Bounded one-shot Direct Queue timestamps for the comparison stage. No
//! additional command-list submission, host wait, or reuse of a query slot.
//! GPU times are not the submitting thread's wait times.
use super::{Host, consumer_audit};
use std::sync::{OnceLock, atomic::{AtomicU32, Ordering}};
use windows::{Win32::Graphics::Direct3D12::*, core::Result};

const PAIRS: u32 = 512;
struct Pool { heap: ID3D12QueryHeap, back: ID3D12Resource, mapped: usize, frequency: u64, next: AtomicU32 }
// These free-threaded objects and mapping live until process exit. Mapped
// pair i is read only after its own fence completes, never allocated again.
unsafe impl Send for Pool {}
unsafe impl Sync for Pool {}
static POOL: OnceLock<Option<Pool>> = OnceLock::new();
pub(super) struct Pair { pool: &'static Pool, index: u32, phase: u8 }

fn qpc_hz() -> i64 {
    static FREQ: OnceLock<i64> = OnceLock::new();
    *FREQ.get_or_init(|| { let mut x = 0; unsafe { windows_sys::Win32::System::Performance::QueryPerformanceFrequency(&mut x) }; x })
}
pub(super) fn pc_us() -> Option<i128> {
    let mut q = 0;
    let ok = unsafe { windows_sys::Win32::System::Performance::QueryPerformanceCounter(&mut q) };
    (ok != 0 && qpc_hz() > 0).then(|| i128::from(q)*1_000_000/i128::from(qpc_hz()))
}

fn calibrated_us(stamp: u64, gpu: u64, pc: u64, gpu_hz: u64, pc_hz: i64) -> Option<i128> {
    if gpu_hz == 0 || pc_hz <= 0 { return None; }
    Some(i128::from(pc)*1_000_000/i128::from(pc_hz) + (i128::from(stamp)-i128::from(gpu))*1_000_000/i128::from(gpu_hz))
}

#[cfg(test)]
mod tests {
    #[test] fn maps_ticks_before_and_after_calibration_with_different_frequencies() {
        use super::calibrated_us as f;
        assert_eq!(f(490,500,600,1000,2000), Some(290_000));
        assert_eq!(f(510,500,600,1000,2000), Some(310_000));
        assert_eq!(f(1,2,3,0,4),None); assert_eq!(f(1,2,3,4,0),None);
    }
}

fn make(host: &Host) -> Result<Pool> {
    // SAFETY: creation of a private heap and matching readback allocation.
    unsafe {
        let mut heap = None;
        host.device.CreateQueryHeap(&D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: PAIRS*2, NodeMask: 0 }, &mut heap)?;
        let heap = heap.ok_or_else(windows::core::Error::empty)?;
        let back = host.read_back_buffer(u64::from(PAIRS)*16).ok_or_else(windows::core::Error::empty)?;
        let mut map = std::ptr::null_mut(); back.Map(0, None, Some(&mut map))?;
        let frequency = host.queue.GetTimestampFrequency()?;
        if map.is_null() || frequency == 0 { return Err(windows::core::Error::empty()); }
        Ok(Pool { heap, back, mapped: map as usize, frequency, next: AtomicU32::new(0) })
    }
}

impl Pair {
    pub(super) fn reserve(host: &Host) -> Option<Self> {
        let phase = consumer_audit::phase()?;
        let pool = POOL.get_or_init(|| make(host).inspect_err(|e| tracing::warn!(error=%e, "no compare timestamp pool")).ok()).as_ref()?;
        let index = pool.next.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| (n < PAIRS).then(|| n+1)).ok()?;
        Some(Self { pool, index, phase })
    }
    pub(super) fn mark(&self, list: &ID3D12GraphicsCommandList, end: bool) {
        let i = self.index * 2;
        // SAFETY: query indices are reserved only for this open compare list.
        unsafe {
            list.EndQuery(&self.pool.heap, D3D12_QUERY_TYPE_TIMESTAMP, i+u32::from(end));
            if end { list.ResolveQueryData(&self.pool.heap, D3D12_QUERY_TYPE_TIMESTAMP, i, 2, &self.pool.back, u64::from(i)*8); }
        }
    }
    pub(super) fn report(&self, host: &Host, fence: u64, pieces: u64) {
        // SAFETY: read only these two timestamp words, after explicit confirmation
        // of this flight's fence on the Direct Queue. No wraparound reuse.
        let (a,b) = unsafe {
            let done = host.fence.GetCompletedValue();
            if done == u64::MAX || done < fence || fence == 0 { return; }
            let p = (self.pool.mapped as *const u64).add(self.index as usize * 2);
            (p.read_volatile(), p.add(1).read_volatile())
        };
        if let Some(delta) = b.checked_sub(a) && a != 0 {
            let us = (u128::from(delta)*1_000_000)/u128::from(self.pool.frequency);
            let (mut gpu, mut pc) = (0, 0);
            // A paired calibration of this exact Direct Queue, not a CPU wake time.
            let end_pc_us = unsafe { host.queue.GetClockCalibration(&mut gpu, &mut pc) }.ok()
                .and_then(|_| calibrated_us(b, gpu, pc, self.pool.frequency, qpc_hz()));
            tracing::info!("direct compare timing: interval={} flight_fence={} compared_pieces={} gpu_us={} end_pc_us={end_pc_us:?}", self.phase, fence, pieces, us);
        }
    }
}
