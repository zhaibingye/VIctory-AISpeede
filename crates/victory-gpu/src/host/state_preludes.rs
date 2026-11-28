//! Retire state-prelude allocators and lists on the Direct queue's own fence.
//! Callers serialize submissions and pool access with the same lock.

use std::collections::VecDeque;

/// Keep a bounded warm reserve rather than holding a large completed burst.
const MAX_IDLE: usize = 64;

pub(super) struct Pool<T> {
    retired: VecDeque<(u64, Vec<T>)>,
    pending_items: usize,
    idle: Vec<T>,
}

impl<T> Default for Pool<T> {
    fn default() -> Self {
        Self {
            retired: VecDeque::new(),
            pending_items: 0,
            idle: Vec::new(),
        }
    }
}

impl<T> Pool<T> {
    /// Take one object safe to reset, pruning completed objects above the spare limit.
    pub(super) fn take(&mut self, completed: u64) -> Option<T> {
        if completed == u64::MAX {
            // GetCompletedValue uses this sentinel for device removal, not completion.
            return None;
        }
        while self
            .retired
            .front()
            .is_some_and(|(fence, _)| *fence <= completed)
        {
            let (_, objects) = self.retired.pop_front().unwrap();
            self.pending_items -= objects.len();
            // There is room for one extra object that this call will return.
            let room = MAX_IDLE + 1 - self.idle.len();
            self.idle.extend(objects.into_iter().take(room));
        }
        self.idle.pop()
    }

    /// Return a batch after successfully signaling this value on the Direct queue.
    /// Signals are ordered by the submission lock; batches may share a fence value.
    pub(super) fn retire(&mut self, fence: u64, objects: Vec<T>) {
        if objects.is_empty() {
            return;
        }
        debug_assert!(fence != u64::MAX);
        debug_assert!(self.retired.back().is_none_or(|(last, _)| *last <= fence));
        self.pending_items += objects.len();
        self.retired.push_back((fence, objects));
    }

    /// Counts of pending and idle objects, as of the most recent valid sample
    /// passed to `take` (new retirements count as pending until sampled).
    pub(super) fn counts(&self) -> (usize, usize) {
        (self.pending_items, self.idle.len())
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_IDLE, Pool};

    #[test]
    fn delayed_completion_and_reuse() {
        #[derive(Debug, PartialEq, Eq)]
        struct Work(u8); // No Default bound on the object.

        let mut pool = Pool::default();
        assert_eq!(pool.take(0), None);
        pool.retire(2, vec![Work(1)]);
        pool.retire(4, vec![Work(2)]);
        assert_eq!(pool.counts(), (2, 0));
        assert_eq!(pool.take(1), None);
        assert_eq!(pool.counts(), (2, 0));
        let work = pool.take(2).unwrap();
        assert_eq!(work, Work(1));
        assert_eq!(pool.take(3), None);
        pool.retire(5, vec![work]);
        assert_eq!(pool.take(4), Some(Work(2)));
        assert_eq!(pool.take(4), None);
        assert_eq!(pool.take(5), Some(Work(1)));
        assert_eq!(pool.counts(), (0, 0));
    }

    #[test]
    fn immediate_completion_and_device_removed_sample() {
        let mut pool = Pool::default();
        pool.retire(1, vec![1]);
        pool.retire(1, vec![2]);
        pool.retire(2, vec![]);
        pool.retire(3, vec![3]);
        assert_eq!(pool.take(2), Some(2));
        assert_eq!(pool.counts(), (1, 1));
        assert_eq!(pool.take(u64::MAX), None);
        assert_eq!(pool.counts(), (1, 1));
        assert_eq!(pool.take(2), Some(1));
        assert_eq!(pool.take(3), Some(3));
    }

    #[test]
    fn trims_only_completed_spares() {
        use std::rc::Rc;

        let completed = Rc::new(());
        let pending = Rc::new(());
        let mut pool = Pool::default();
        pool.retire(1, vec![completed.clone(); MAX_IDLE + 10]);
        pool.retire(2, vec![pending.clone(); MAX_IDLE + 10]);
        let taken = pool.take(1).unwrap();
        assert!(Rc::ptr_eq(&taken, &completed));
        assert_eq!(pool.counts(), (MAX_IDLE + 10, MAX_IDLE));
        assert_eq!(Rc::strong_count(&completed), MAX_IDLE + 2); // Reserve, returned object and test reference.
        assert_eq!(Rc::strong_count(&pending), MAX_IDLE + 11);
    }

    #[cfg(windows)]
    #[test]
    fn native_direct_queue_reuses_completed_prelude() {
        use std::time::{Duration, Instant};
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::Win32::Graphics::Dxgi::{
            CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter, IDXGIFactory4,
        };
        use windows::core::Interface;

        fn wait(fence: &ID3D12Fence, value: u64) -> u64 {
            let start = Instant::now();
            loop {
                // SAFETY: a query of the test's own completion fence.
                let completed = unsafe { fence.GetCompletedValue() };
                assert_ne!(completed, u64::MAX, "D3D12 device removed");
                if completed >= value {
                    return completed;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(10),
                    "Direct queue never signaled {value}"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        // SAFETY: these objects belong to the test alone, the list is closed
        // before each submission, and the allocator is reset only after the
        // Direct queue's own fence reports completion. No resources are needed.
        unsafe {
            let mut device: Option<ID3D12Device> = None;
            if D3D12CreateDevice(None, D3D_FEATURE_LEVEL_11_0, &mut device).is_err() {
                // Exercise native D3D12 synchronization on CI without a physical adapter, too.
                let factory: IDXGIFactory4 =
                    CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).unwrap();
                let warp: IDXGIAdapter = factory.EnumWarpAdapter().unwrap();
                D3D12CreateDevice(&warp, D3D_FEATURE_LEVEL_11_0, &mut device).unwrap();
            }
            let device = device.unwrap();
            let queue: ID3D12CommandQueue = device
                .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                    ..Default::default()
                })
                .unwrap();
            let gate: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            let allocator: ID3D12CommandAllocator = device
                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                .unwrap();
            let list: ID3D12GraphicsCommandList = device
                .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)
                .unwrap();
            list.ClearState(None);
            list.Close().unwrap();
            let allocator_id = allocator.as_raw();
            let list_id = list.as_raw();
            let commands: [Option<ID3D12CommandList>; 1] = [Some(list.cast().unwrap())];
            let mut pool = Pool::default();

            queue.Wait(&gate, 1).unwrap();
            queue.ExecuteCommandLists(&commands);
            if let Err(error) = queue.Signal(&fence, 1) {
                let _ = gate.Signal(1);
                panic!("could not enqueue the Direct queue fence signal: {error}");
            }
            pool.retire(1, vec![(allocator, list)]);
            let blocked = fence.GetCompletedValue();
            let early = pool.take(blocked);
            let pending = pool.counts();

            // Only the separate gate is signaled by the CPU; the pool uses
            // actual completion values from the queue's fence for both samples.
            gate.Signal(1).unwrap();
            let completed = wait(&fence, 1);
            assert_eq!(blocked, 0);
            assert!(early.is_none());
            assert_eq!(pending, (1, 0));
            let (allocator, list) = pool.take(completed).unwrap();
            assert_eq!(allocator.as_raw(), allocator_id);
            assert_eq!(list.as_raw(), list_id);
            assert_eq!(pool.counts(), (0, 0));
            allocator.Reset().unwrap();
            list.Reset(&allocator, None).unwrap();
            list.ClearState(None);
            list.Close().unwrap();
            queue.ExecuteCommandLists(&commands);
            queue.Signal(&fence, 2).unwrap();
            wait(&fence, 2);
        }
    }
}
