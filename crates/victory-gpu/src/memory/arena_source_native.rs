//! Native, Copy-only fixture for an arena page and its directory entry.
//! A GPU queue gate lets the CPU recycle the single mapped slot before the
//! GPU can use the frozen A packet. No game or production submission path.

#![cfg(windows)]

use std::mem::ManuallyDrop;
use std::ptr::NonNull;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use windows::Win32::Foundation::E_OUTOFMEMORY;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::{Error, Interface};

use super::PageJournal;
use crate::host::{host, transition};

const PAGE_WORDS: usize = (64 << 10) / size_of::<u32>();
const DIR_WORDS: usize = 3;
const VIEW_WORDS: usize = PAGE_WORDS + DIR_WORDS;
const DEADLINE: Duration = Duration::from_secs(5);

type Writes<'a> = [(usize, &'a [u32])];

fn bytes(words: usize) -> u64 {
    (words * size_of::<u32>()) as u64
}

fn buffer(
    device: &ID3D12Device,
    words: usize,
    kind: D3D12_HEAP_TYPE,
    state: D3D12_RESOURCE_STATES,
) -> Result<ID3D12Resource> {
    let mut heap = D3D12_HEAP_PROPERTIES {
        Type: kind,
        CreationNodeMask: 1,
        VisibleNodeMask: 1,
        ..Default::default()
    };
    if kind == D3D12_HEAP_TYPE_CUSTOM {
        heap.CPUPageProperty = D3D12_CPU_PAGE_PROPERTY_WRITE_BACK;
        heap.MemoryPoolPreference = D3D12_MEMORY_POOL_L0;
    }
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes(words),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let mut resource = None;
    // SAFETY: valid single-node buffer description and matching heap/state.
    unsafe {
        device.CreateCommittedResource(
            &heap,
            D3D12_HEAP_FLAG_NONE,
            &desc,
            state,
            None,
            &mut resource,
        )?;
    }
    resource.context("CreateCommittedResource returned no buffer")
}

fn upload(device: &ID3D12Device, words: usize) -> Result<ID3D12Resource> {
    buffer(
        device,
        words,
        D3D12_HEAP_TYPE_UPLOAD,
        D3D12_RESOURCE_STATE_GENERIC_READ,
    )
    .context("allocate frozen UPLOAD packet")
}

struct Map<'a> {
    resource: &'a ID3D12Resource,
    data: NonNull<u32>,
    written: D3D12_RANGE,
}

impl<'a> Map<'a> {
    // The caller owns the CPU/GPU handoff and only accesses the mapped range.
    fn new(resource: &'a ID3D12Resource, words: usize, reads: bool, writes: bool) -> Result<Self> {
        let end = bytes(words) as usize;
        let read = D3D12_RANGE {
            Begin: 0,
            End: if reads { end } else { 0 },
        };
        let written = D3D12_RANGE {
            Begin: 0,
            End: if writes { end } else { 0 },
        };
        let mut data = std::ptr::null_mut();
        // SAFETY: valid CPU-accessible buffer and matching range at each call site.
        unsafe { resource.Map(0, Some(&read), Some(&mut data)) }.context("Map buffer")?;
        let Some(data) = NonNull::new(data.cast()) else {
            unsafe { resource.Unmap(0, Some(&D3D12_RANGE::default())) };
            anyhow::bail!("Map returned no CPU pointer");
        };
        Ok(Self {
            resource,
            data,
            written,
        })
    }
}

impl Drop for Map<'_> {
    fn drop(&mut self) {
        // SAFETY: this guard owns the successful Map and the resource stays live.
        unsafe { self.resource.Unmap(0, Some(&self.written)) };
    }
}

struct Capture {
    value: u64,
    readback: ID3D12Resource,
}

struct InFlight {
    value: u64,
    _allocator: ID3D12CommandAllocator,
    _list: ID3D12CommandList,
    _packet: ID3D12Resource,
    _readback: ID3D12Resource,
}

struct Queue {
    direct: ID3D12CommandQueue,
    gpu: ID3D12Resource,
    gate: ID3D12Fence,
    done: ID3D12Fence,
    pending: Vec<InFlight>,
}

struct Fixture<'a> {
    device: &'a ID3D12Device,
    native: ManuallyDrop<Queue>,
    last: u64,
    gated: bool,
    unfenced: bool,
}

impl<'a> Fixture<'a> {
    fn new(device: &'a ID3D12Device) -> Result<Self> {
        // SAFETY: test-owned device children, initialized before any submission.
        let native = unsafe {
            Queue {
                direct: device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                    ..Default::default()
                })?,
                gpu: buffer(
                    device,
                    VIEW_WORDS,
                    D3D12_HEAP_TYPE_CUSTOM,
                    D3D12_RESOURCE_STATE_COMMON,
                )
                .context("allocate GPU-authoritative view (CUSTOM/WRITE_BACK/L0)")?,
                gate: device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?,
                done: device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?,
                pending: Vec::new(),
            }
        };
        Ok(Self {
            device,
            native: ManuallyDrop::new(native),
            last: 0,
            gated: false,
            unfenced: false,
        })
    }

    fn block(&mut self) -> Result<()> {
        self.gated = true;
        self.unfenced = true;
        // SAFETY: a one-shot gate, independent of the queue's completion fence.
        unsafe { self.native.direct.Wait(&self.native.gate, 1) }.context("enqueue queue gate")
    }

    fn unblock(&mut self) -> Result<()> {
        // Only the gate, never the completion fence, is signaled from the CPU.
        unsafe { self.native.gate.Signal(1) }.context("release queue gate")?;
        self.gated = false;
        Ok(())
    }

    fn signaled_submission(&mut self) -> Result<u64> {
        let next = self.last + 1;
        // SAFETY: ordered after any previously enqueued work on our Direct queue.
        unsafe { self.native.direct.Signal(&self.native.done, next) }
            .context("signal completion fence from queue")?;
        self.last = next;
        self.unfenced = false;
        Ok(next)
    }

    fn submit(
        &mut self,
        writes: &Writes<'_>,
        allocate: impl FnOnce(&ID3D12Device, usize) -> Result<ID3D12Resource>,
    ) -> Result<Capture> {
        let words = writes.iter().map(|(_, words)| words.len()).sum();
        let packet = allocate(self.device, words)?;
        let readback = buffer(
            self.device,
            VIEW_WORDS,
            D3D12_HEAP_TYPE_READBACK,
            D3D12_RESOURCE_STATE_COPY_DEST,
        )
        .context("allocate view readback")?;
        self.native.pending.try_reserve(1)?;
        // SAFETY: this list owns one allocator; the packet is only CPU-written
        // before submission, and the GPU view returns to COMMON on each list.
        unsafe {
            let allocator: ID3D12CommandAllocator = self
                .device
                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
            let list: ID3D12GraphicsCommandList = self.device.CreateCommandList(
                0,
                D3D12_COMMAND_LIST_TYPE_DIRECT,
                &allocator,
                None,
            )?;
            let gpu = &self.native.gpu;
            list.ResourceBarrier(&[transition(
                gpu,
                D3D12_RESOURCE_STATE_COMMON,
                D3D12_RESOURCE_STATE_COPY_DEST,
            )]);
            {
                let map = Map::new(&packet, words, false, true)?;
                let mut packed_at = 0;
                for &(at, source) in writes {
                    ensure!(
                        at <= VIEW_WORDS && source.len() <= VIEW_WORDS - at && !source.is_empty(),
                        "invalid fixture copy"
                    );
                    map.data
                        .as_ptr()
                        .add(packed_at)
                        .copy_from_nonoverlapping(source.as_ptr(), source.len());
                    list.CopyBufferRegion(
                        gpu,
                        bytes(at),
                        &packet,
                        bytes(packed_at),
                        bytes(source.len()),
                    );
                    packed_at += source.len();
                }
            }
            list.ResourceBarrier(&[transition(
                gpu,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
            list.CopyBufferRegion(&readback, 0, gpu, 0, bytes(VIEW_WORDS));
            list.ResourceBarrier(&[transition(
                gpu,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
                D3D12_RESOURCE_STATE_COMMON,
            )]);
            list.Close()?;
            let commands: [Option<ID3D12CommandList>; 1] = [Some(list.cast()?)];
            self.native.pending.push(InFlight {
                value: self.last + 1,
                _allocator: allocator,
                _list: commands[0].as_ref().unwrap().clone(),
                _packet: packet,
                _readback: readback.clone(),
            });
            self.unfenced = true;
            self.native.direct.ExecuteCommandLists(&commands);
        }
        Ok(Capture {
            value: self.signaled_submission()?,
            readback,
        })
    }

    fn completed(&self) -> Result<u64> {
        let value = unsafe { self.native.done.GetCompletedValue() };
        if value == u64::MAX {
            unsafe { self.device.GetDeviceRemovedReason() }
                .context("device removed while waiting for fixture")?;
            anyhow::bail!("completion fence reported device removal");
        }
        Ok(value)
    }

    fn wait(&self, value: u64) -> Result<u64> {
        let deadline = Instant::now() + DEADLINE;
        loop {
            let done = self.completed()?;
            if done >= value {
                return Ok(done);
            }
            ensure!(
                Instant::now() < deadline,
                "queue fence stuck at {done}, expected {value} within {DEADLINE:?}"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn check(&mut self, capture: Capture, check: impl FnOnce(&[u32])) -> Result<u64> {
        let done = self.wait(capture.value)?;
        self.native.pending.retain(|p| p.value > done);
        let map = Map::new(&capture.readback, VIEW_WORDS, true, false)?;
        // SAFETY: this dedicated readback was fully written before the observed
        // queue signal and will never be written by the GPU again.
        check(unsafe { std::slice::from_raw_parts(map.data.as_ptr(), VIEW_WORDS) });
        Ok(done)
    }
}

impl Drop for Fixture<'_> {
    fn drop(&mut self) {
        // Even on a failed assertion between block and unblock, release the
        // gate before waiting. If we cannot prove completion, retain all GPU
        // objects, including submitted packets, rather than freeing in flight.
        let drained = (|| -> Result<()> {
            if self.gated {
                self.unblock()?;
            }
            if self.unfenced {
                self.signaled_submission()?;
            }
            self.wait(self.last)?;
            Ok(())
        })();
        if let Err(error) = drained {
            eprintln!("arena_source_native: retaining unretired GPU objects: {error:#}");
        } else {
            // SAFETY: every queue operation is now covered by a completed fence.
            unsafe { ManuallyDrop::drop(&mut self.native) };
        }
    }
}

fn freeze(
    fx: &mut Fixture<'_>,
    page: &mut PageJournal,
    staging: &[u32],
    directory: &[u32; DIR_WORDS],
    allocate: impl FnOnce(&ID3D12Device, usize) -> Result<ID3D12Resource>,
) -> Result<Capture> {
    let generation = u64::from(directory[1]);
    page.try_freeze(generation, staging, |ranges| {
        let mut writes: Vec<_> = ranges
            .iter()
            .map(|range| (range.start, &staging[range.clone()]))
            .collect();
        writes.push((PAGE_WORDS, directory));
        fx.submit(&writes, allocate)
    })?
    .context("freeze of stale/mismatched journal")
}

#[test]
fn native_frozen_arena_survives_slot_reuse() -> Result<()> {
    let Some(host) = host() else {
        eprintln!("arena_source_native status=skipped reason=no_host_d3d12_device");
        return Ok(());
    };
    let device = &host.device;
    let debug = std::env::var_os("VICTORY_D3D12_DEBUG").is_some_and(|value| value == "1");
    if debug {
        device
            .cast::<ID3D12InfoQueue>()
            .context("requested D3D12 debug InfoQueue")?;
        ensure!(
            host.log_messages().is_none(),
            "D3D12 debug error at fixture start"
        );
    }
    // SAFETY: query the exact adapter of the device used by the fixture.
    let desc = unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
        let adapter: IDXGIAdapter1 = factory.EnumAdapterByLuid(device.GetAdapterLuid())?;
        adapter.GetDesc1()?
    };
    let name = String::from_utf16_lossy(&desc.Description);
    let adapter = name.trim_end_matches('\0');
    let non_local = (DXGI_ADAPTER_FLAG_SOFTWARE.0 | DXGI_ADAPTER_FLAG_REMOTE.0) as u32;
    if desc.Flags & non_local != 0 {
        eprintln!(
            "arena_source_native status=skipped reason=not_local_hardware adapter={adapter:?}"
        );
        return Ok(());
    }
    eprintln!(
        "arena_source_native status=running adapter={adapter:?} vendor={:#06x} device={:#06x}",
        desc.VendorId, desc.DeviceId
    );

    const BEFORE: u32 = 0x1111_1111;
    const CPU: u32 = 0x3333_3333;
    const GPU: [u32; 3] = [0xaaaa_0000, 0xaaaa_0001, 0xaaaa_0002];
    const TAIL: u32 = 0xaaaa_ffff;
    const A: [u32; DIR_WORDS] = [0xa0, 11, 7]; // title page, generation, slot
    const B: [u32; DIR_WORDS] = [0xb0, 12, 7];
    const B_WORD: u32 = 0xbbbb_0001;
    let mut fx = Fixture::new(device)?;
    let memory = buffer(
        device,
        PAGE_WORDS,
        D3D12_HEAP_TYPE_CUSTOM,
        D3D12_RESOURCE_STATE_COMMON,
    )
    .context("allocate CPU staging (CUSTOM/WRITE_BACK/L0)")?;
    let mapped = Map::new(&memory, PAGE_WORDS, true, true)?;
    // SAFETY: initialize the full mapping before taking a slice; GPU commands
    // never reference this mapping, only packets produced by freeze.
    let staging = unsafe {
        mapped.data.as_ptr().write_bytes(0, PAGE_WORDS);
        std::slice::from_raw_parts_mut(mapped.data.as_ptr(), PAGE_WORDS)
    };
    let mut directory = A;
    let gen_a = u64::from(A[1]);
    let gen_b = u64::from(B[1]);
    let mut page = PageJournal::new(gen_a, staging, &[BEFORE; PAGE_WORDS]);
    let init = freeze(&mut fx, &mut page, staging, &directory, upload)?;
    fx.check(init, |view| {
        assert!(view[..PAGE_WORDS].iter().all(|&word| word == BEFORE));
        assert_eq!(view[PAGE_WORDS..], A);
    })?;
    // A separate native GPU write: its values are never seen in CPU staging.
    let seeded = fx.submit(&[(0, &GPU), (PAGE_WORDS - 1, &[TAIL])], upload)?;
    let seed_fence = fx.check(seeded, |view| {
        assert_eq!(view[..3], GPU);
        assert_eq!(view[PAGE_WORDS - 1], TAIL);
        assert_eq!(view[PAGE_WORDS..], A);
    })?;
    assert_eq!(staging[..4], [BEFORE; 4]);
    assert_eq!(staging[PAGE_WORDS - 1], BEFORE);

    assert!(page.observe(gen_a, staging, 0, &[BEFORE], false)); // same desired value
    assert!(page.observe(gen_a, staging, 1, &[CPU], false));
    assert!(page.observe(gen_a, staging, 1, &[BEFORE], false)); // A -> B -> A
    assert!(page.observe(gen_a, staging, 2, &[BEFORE], true)); // force, even if same
    assert!(page.observe(gen_a, staging, 3, &[CPU], false));
    assert_eq!(page.ranges(gen_a, staging).as_deref(), Some(&[2..4][..]));

    let failed = freeze(&mut fx, &mut page, staging, &directory, |_, _| {
        Err(Error::from_hresult(E_OUTOFMEMORY).into())
    });
    let Err(error) = failed else {
        anyhow::bail!("injected upload allocation failure was ignored")
    };
    assert_eq!(error.downcast_ref::<Error>().unwrap().code(), E_OUTOFMEMORY);
    assert_eq!(fx.last, seed_fence);
    assert_eq!(fx.completed()?, seed_fence);
    assert!(fx.native.pending.is_empty());
    assert_eq!(directory, A);
    assert_eq!(page.ranges(gen_a, staging).as_deref(), Some(&[2..4][..]));

    fx.block()?;
    let a = freeze(&mut fx, &mut page, staging, &directory, upload)?;
    assert!(page.ranges(gen_a, staging).unwrap().is_empty());
    assert_eq!(fx.completed()?, seed_fence);

    // Same mapped slice and same GPU slot, but the directory now names B.
    // Every old word not deliberately set must become zero in B's generation.
    {
        let mut initial_b = [0; PAGE_WORDS];
        initial_b[1] = B_WORD;
        assert!(page.reset(gen_b, staging, &initial_b));
    }
    directory = B;
    assert_eq!(
        page.ranges(gen_b, staging).as_deref(),
        Some(&[0..PAGE_WORDS][..])
    );
    let b = freeze(&mut fx, &mut page, staging, &directory, upload)?;
    // Give the Direct queue time to progress if it were not gated.
    std::thread::sleep(Duration::from_millis(20));
    let blocked = fx.completed()?;
    assert_eq!(
        blocked, seed_fence,
        "A or B ran before release of the queue gate"
    );
    let (a_value, b_value) = (a.value, b.value);
    assert_eq!(
        fx.native.pending.len(),
        2,
        "packets must remain live while gated"
    );

    fx.unblock()?;
    let a_done = fx.check(a, |view| {
        assert_eq!(view[..4], [GPU[0], GPU[1], BEFORE, CPU]);
        assert!(view[4..PAGE_WORDS - 1].iter().all(|&word| word == BEFORE));
        assert_eq!(view[PAGE_WORDS - 1], TAIL);
        assert_eq!(view[PAGE_WORDS..], A);
    })?;
    let b_done = fx.check(b, |view| {
        assert_eq!(view[..2], [0, B_WORD]);
        assert!(view[2..PAGE_WORDS].iter().all(|&word| word == 0));
        assert_eq!(view[PAGE_WORDS..], B);
    })?;
    assert!(fx.native.pending.is_empty());
    if debug && let Some(error) = host.log_messages() {
        anyhow::bail!("D3D12 debug layer reported: {error}");
    }
    eprintln!(
        "arena_source_native status=pass adapter={adapter:?} debug={debug} blocked_fence={blocked} a_fence={a_value} a_read_at={a_done} b_fence={b_value} b_read_at={b_done} allocation_failure=injected"
    );
    Ok(())
}
