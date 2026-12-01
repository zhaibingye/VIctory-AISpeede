//! A blocked DIRECT queue observes two generations of the *same* CPU sides.
//! Each list saves the card sides, including non-dirty bytes, to its own readback.

use super::{Memory, give_back, take};
use crate::host::{Host, host, transition};
use crate::shadow::{Shadow, by_address};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::Arc;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::DXGI_ADAPTER_FLAG_SOFTWARE;
use windows::core::{Interface, Result};

const BLOCK: usize = super::stream::BLOCK as usize;
const SIZE: [usize; 2] = [BLOCK + 512, 256];
const TOTAL: usize = SIZE[0] + SIZE[1];
const GUARD: u8 = 0xb7;

fn ranges(generation: usize) -> [Vec<(usize, usize)>; 2] {
    // The long copy is packed first at logical 0, not at destination 40.
    // A: an unaligned length leaves a 19-byte copy on the second block.
    // B: the aligned length leaves exactly two offset/value pairs on the
    // first block. The second short range straddles the pair-stream break.
    let long = [BLOCK + 19, BLOCK - 16][generation];
    [
        vec![
            (4, 8),
            (12, 28),
            (40, 40 + long),
            (BLOCK + 128, BLOCK + 160),
        ],
        vec![(8, 12), (24, 40), (148, 160)],
    ]
}

struct Flight {
    _allocator: ID3D12CommandAllocator,
    list: ID3D12CommandList,
    memory: Memory,
    back: ID3D12Resource,
    expected: Vec<u8>,
}

fn prepare(
    host: &Host,
    generation: usize,
    shadows: &[Arc<Shadow>; 2],
    title: &mut [Vec<u8>; 2],
    guards: &ID3D12Resource,
) -> Result<Flight> {
    let dirty = shadows
        .iter()
        .cloned()
        .zip(ranges(generation))
        .collect::<Vec<_>>();
    let mut expected = vec![GUARD; TOTAL];
    let mut base = 0;
    for (id, ((s, runs), bytes)) in dirty.iter().zip(title).enumerate() {
        for (i, b) in bytes.iter_mut().enumerate() {
            let at = (i ^ (i >> 7) ^ (i >> 16) ^ (i >> 21)) as u8;
            *b = at.wrapping_mul(41) ^ [0x12, 0xc3][id] ^ [0, 0xff][generation];
        }
        s.placed_copy(s.span().0 as usize, bytes); // replace the whole CPU side
        for &(lo, hi) in runs {
            expected[base + lo..base + hi].copy_from_slice(&bytes[lo..hi]);
        }
        base += bytes.len();
    }
    let own = take(host, &dirty, true).expect("eligible dirty sends must yield a packet");
    let (allocator, list) = host.make_prelude().expect("private DIRECT list");
    let back = host
        .read_back_buffer(TOTAL as u64)
        .expect("private readback");
    // SAFETY: fresh list, all ranges within the resources. Seeding each
    // destination in the same list establishes COPY_DEST (looked = true).
    // Both receive scatter writes and have no 'before', so finish in UAV.
    unsafe {
        allocator.Reset()?;
        list.Reset(&allocator, None)?;
        for (s, n) in shadows.iter().zip(SIZE) {
            list.CopyBufferRegion(&s.buffer, 0, guards, 0, n as u64);
        }
        own.record(host, &list, &dirty, |_| true);
        let mut at = 0;
        for (s, n) in shadows.iter().zip(SIZE) {
            list.ResourceBarrier(&[transition(
                &s.buffer,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
            list.CopyBufferRegion(&back, at, &s.buffer, 0, n as u64);
            at += n as u64;
        }
        list.Close()?;
    }
    let memory = own.memory();
    assert!(
        memory.segmented(),
        "contiguous fallback is not a stream proof"
    );
    Ok(Flight {
        _allocator: allocator,
        list: list.cast()?,
        memory,
        back,
        expected,
    })
}

fn verify(back: &ID3D12Resource, expected: &[u8], generation: usize) -> Result<()> {
    // SAFETY: called only after the queue fence; no mapped reference survives
    // Unmap. Report the first bad byte rather than dumping an 8 MiB buffer.
    let mismatch = unsafe {
        let mut ptr = std::ptr::null_mut();
        back.Map(0, None, Some(&mut ptr))?;
        let seen = std::slice::from_raw_parts(ptr.cast::<u8>(), TOTAL);
        let mismatch = seen
            .iter()
            .zip(expected)
            .position(|(a, b)| a != b)
            .map(|i| (i, seen[i], expected[i]));
        back.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
        mismatch
    };
    assert_eq!(
        mismatch, None,
        "generation {generation}: (offset, GPU byte, expected byte)"
    );
    Ok(())
}

fn unavailable(why: &str) -> Result<()> {
    assert!(
        std::env::var_os("VICTORY_REQUIRE_NATIVE_STREAM").is_none_or(|v| v != "1"),
        "native stream proof required: {why}"
    );
    eprintln!("skipping native stream proof: {why}");
    Ok(())
}

#[test]
fn native_segmented_sends_freeze_runs_and_pairs() -> Result<()> {
    // The route switch is cached process-wide. Don't mutate it in a parallel
    // test runner; ordinary cargo test can exercise the opt-in in a child.
    const NAME: &str = "host::send::stream_native::native_segmented_sends_freeze_runs_and_pairs";
    if std::env::var_os("VICTORY_STREAM_SEND").is_none_or(|v| v != "1") {
        assert!(
            std::env::var_os("VICTORY_REQUIRE_NATIVE_STREAM").is_none_or(|v| v != "1"),
            "required run must set VICTORY_STREAM_SEND=1"
        );
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([NAME, "--exact", "--nocapture"])
            .env("VICTORY_STREAM_SEND", "1")
            .output()
            .expect("start stream fixture");
        let stderr = String::from_utf8_lossy(&output.stderr);
        eprint!("{stderr}");
        assert!(
            output.status.success() && stderr.lines().any(|line| line == NAME),
            "isolated {NAME}: {}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout)
        );
        return Ok(());
    }
    eprintln!("{NAME}");
    native_two_generations(false)
}

#[test]
#[ignore = "requires VICTORY_BVH_CPU_IMAGE=1, VICTORY_STREAM_SEND=1 and a hardware device"]
fn native_private_cpu_images_freeze_runs_and_pairs() -> Result<()> {
    assert!(crate::switch::on("VICTORY_REQUIRE_NATIVE_STREAM"));
    native_two_generations(true)
}

fn native_two_generations(private: bool) -> Result<()> {
    let Some(host) = host() else {
        return unavailable("no D3D12 host");
    };
    // SAFETY: plain queries of live COM objects. An unidentified adapter or
    // device loss must not be mistaken for an optional hardware skip.
    unsafe {
        host.device.GetDeviceRemovedReason()?;
        let adapter = host.adapter.as_ref().expect("identify D3D12 adapter");
        if adapter.GetDesc1()?.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
            return unavailable("software adapter");
        }
    }

    let mut title = SIZE.map(|n| vec![0u8; n]);
    let shadows = title.each_ref().map(|v| {
        // Unpublished real two-sided Shadows: no entry in the registry, no
        // global dirty list and no fake COM pointers as in Shadow::unbacked.
        let owner = if private { crate::shadow::by_address_joined(v.len() as u64) }
            else { by_address(v.as_ptr() as u64, v.len() as u64) }.expect("create two-sided Shadow");
        let s = owner.shadow().clone();
        assert_eq!(s.private_cpu_side(), private);
        assert_eq!(s.card_sides().unwrap().0.is_none(), private);
        let mut heap = D3D12_HEAP_PROPERTIES::default();
        // SAFETY: query a live resource. Require the shader side on DEFAULT.
        unsafe { s.buffer.GetHeapProperties(Some(&mut heap), None) }
            .expect("query destination heap");
        assert_eq!(heap.Type, D3D12_HEAP_TYPE_DEFAULT);
        s
    });
    let (guards, ptr) = host.upload_buffer(SIZE[0] as u64).expect("guard upload");
    // SAFETY: exclusive fresh upload and independent DIRECT queue/fences.
    let (queue, gate, done) = unsafe {
        ptr.write_bytes(GUARD, SIZE[0]);
        let queue: ID3D12CommandQueue =
            host.device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                ..Default::default()
            })?;
        let gate: ID3D12Fence = host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
        let done: ID3D12Fence = host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
        (queue, gate, done)
    };
    let mut flights = Vec::with_capacity(2);
    // SAFETY: each flight and every resource it references survive the final
    // signal. Separate Execute calls allow buffer-state decay between lists.
    unsafe {
        queue.Wait(&gate, 1)?;
    }
    let submitted = catch_unwind(AssertUnwindSafe(|| -> Result<()> {
        for generation in 0..2 {
            flights.push(prepare(host, generation, &shadows, &mut title, &guards)?);
            // SAFETY: one closed list and its live flight, held through the drain below.
            unsafe {
                queue.ExecuteCommandLists(&[Some(flights[generation].list.clone())]);
                queue.Signal(&done, generation as u64 + 1)?;
            }
        }
        // Neither packet can be reading the mutable staging sides now. Poison
        // *both* after B's freeze to catch a live source even in the last list.
        for (s, bytes) in shadows.iter().zip(&mut title) {
            bytes.fill(0xe5);
            s.placed_copy(s.span().0 as usize, bytes);
        }
        Ok(())
    }));
    // Open and drain even if packet B failed to prepare. A null event waits
    // synchronously. Only this queue signals done; never pool on a wake alone.
    // SAFETY: queue and all outstanding list/packet/resource owners still live.
    let pending = unsafe {
        let pending = done.GetCompletedValue();
        gate.Signal(1)
            .and_then(|()| queue.Signal(&done, 3))
            .and_then(|()| done.SetEventOnCompletion(3, HANDLE::default()))
            .unwrap_or_else(|e| {
                crate::host::fail(format_args!("native stream fixture could not drain: {e}"))
            });
        host.device.GetDeviceRemovedReason()?;
        assert_eq!(
            done.GetCompletedValue(),
            3,
            "incomplete queue fence or device-removal sentinel"
        );
        pending
    };
    submitted.unwrap_or_else(|e| resume_unwind(e))?;
    assert_eq!(pending, 0, "queue passed closed gate or device was removed");
    for (generation, flight) in flights.into_iter().enumerate() {
        verify(&flight.back, &flight.expected, generation)?;
        give_back(flight.memory);
    }
    Ok(())
}
