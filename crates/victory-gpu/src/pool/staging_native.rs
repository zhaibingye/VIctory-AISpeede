//! The allocator is process-global. Run the named fixture alone in a fresh
//! libtest process, even when its caller is running the whole suite.

use super::{REST, STAGING, lock, staging};
use crate::host::Host;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::{Interface, Result};

const N: usize = 1024;
const WIDTH: u64 = N as u64;
const LEFT: u8 = 0x5a;
const RIGHT: u8 = 0xcf;

struct CopyQueue {
    queue: ID3D12CommandQueue,
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    gate: ID3D12Fence, // CPU signals; queue waits *before* the copy
    done: ID3D12Fence, // only the COPY queue signals, *after* the copy
}

impl CopyQueue {
    fn new(host: &Host) -> Result<Self> {
        let ty = D3D12_COMMAND_LIST_TYPE_COPY;
        // SAFETY: private, compatible queue/allocator/list and independent fences.
        unsafe {
            let queue = host.device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: ty,
                ..Default::default()
            })?;
            let allocator = host.device.CreateCommandAllocator(ty)?;
            let list: ID3D12GraphicsCommandList =
                host.device.CreateCommandList(0, ty, &allocator, None)?;
            list.Close()?;
            Ok(Self {
                queue,
                allocator,
                list,
                gate: host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?,
                done: host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?,
            })
        }
    }

    fn copy<T>(
        &mut self,
        sent: u64,
        src: &ID3D12Resource,
        base: u64,
        dst: &ID3D12Resource,
        while_blocked: impl FnOnce() -> T,
    ) -> Result<T> {
        // SAFETY: three adjacent WIDTH-byte upload pieces (guard, payload,
        // guard), and a private readback of exactly that size. All owners live
        // through completion. Previous calls drained the list before resetting.
        unsafe {
            self.allocator.Reset()?;
            self.list.Reset(&self.allocator, None)?;
            for (to, from) in [(0, base - WIDTH), (WIDTH, base), (2 * WIDTH, base + WIDTH)] {
                self.list.CopyBufferRegion(dst, to, src, from, WIDTH);
            }
            self.list.Close()?;
            let lists = [Some(self.list.cast::<ID3D12CommandList>()?)];
            self.queue.Wait(&self.gate, sent)?;
            self.queue.ExecuteCommandLists(&lists);
            let signal = self.queue.Signal(&self.done, sent);
            let pending = self.done.GetCompletedValue();
            // Even a failing assertion in the probe must open the gate and
            // drain the GPU before unwinding and destroying the live resources.
            let probe = catch_unwind(AssertUnwindSafe(while_blocked));
            if let Err(e) = self.gate.Signal(sent).and(signal).and_then(|()| {
                // A null event waits synchronously. Removal can wake it too.
                self.done.SetEventOnCompletion(sent, HANDLE::default())
            }) {
                crate::host::fail(format_args!(
                    "native staging fixture: cannot confirm COPY fence {sent}: {e}"
                ));
            }
            assert_eq!(
                self.done.GetCompletedValue(),
                sent,
                "COPY fence incomplete or device removed"
            );
            assert_eq!(pending, sent - 1, "COPY crossed a closed gate");
            Ok(probe.unwrap_or_else(|e| resume_unwind(e)))
        }
    }
}

fn check_output(back: &ID3D12Resource, expected: &[u8; N]) -> Result<()> {
    // SAFETY: called after the writing queue's fence. Copy out the whole
    // readback and unmap before asserting or submitting anything else.
    let bytes = unsafe {
        let mut ptr = std::ptr::null_mut();
        back.Map(0, None, Some(&mut ptr))?;
        let bytes = ptr.cast::<[u8; 3 * N]>().read();
        back.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
        bytes
    };
    assert!(bytes[..N].iter().all(|&b| b == LEFT), "left guard changed");
    assert_eq!(
        &bytes[N..2 * N],
        expected,
        "GPU read the wrong generation or offset"
    );
    assert!(
        bytes[2 * N..].iter().all(|&b| b == RIGHT),
        "right guard changed"
    );
    Ok(())
}

fn unavailable(reason: &str) -> Result<()> {
    assert!(
        std::env::var_os("VICTORY_REQUIRE_NATIVE_STAGING").is_none_or(|v| v != "1"),
        "native staging proof required: {reason}"
    );
    eprintln!("skipping native staging fixture: {reason}");
    Ok(())
}

#[test]
fn native_copy_fence_reuses_only_exclusive_staging() -> Result<()> {
    const NAME: &str = "pool::staging_native::native_copy_fence_reuses_only_exclusive_staging";
    let args = [NAME, "--exact", "--test-threads=1", "--nocapture"];
    if !std::env::args_os()
        .skip(1)
        .eq(args.map(std::ffi::OsString::from))
        || std::env::var_os("VICTORY_TEXTURE_POOL").is_none_or(|v| v != "1")
    {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(args)
            .env("VICTORY_TEXTURE_POOL", "1")
            .output()
            .expect("start isolated native staging fixture");
        let stderr = String::from_utf8_lossy(&output.stderr);
        eprint!("{stderr}");
        // A stale exact filter exits successfully with zero tests. Require
        // an entry marker from the child, not just libtest's exit code.
        assert!(
            output.status.success() && stderr.lines().any(|line| line == NAME),
            "isolated {NAME}: {}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout)
        );
        return Ok(());
    }
    eprintln!("{NAME}");
    let Some(host) = crate::host::host() else {
        return unavailable("no D3D12 host");
    };
    // SAFETY: plain adapter identity queries. A WARP run isn't hardware proof.
    let desc = unsafe {
        let dxgi: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
        let adapter: IDXGIAdapter1 = dxgi.EnumAdapterByLuid(host.device.GetAdapterLuid())?;
        adapter.GetDesc1()?
    };
    if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
        return unavailable("software adapter");
    }

    let mut queue = CopyQueue::new(host)?;
    let back = || host.read_back_buffer(3 * WIDTH).expect("private readback");
    let (out_a, out_b, out_late) = (back(), back(), back());
    let take = |single_ahead| staging(host, WIDTH, single_ahead).expect("pooled staging");
    let (_left, l_src, l_at, l_map) = take(false);
    let (a, src, at, map) = take(true);
    let (_right, r_src, r_at, r_map) = take(false);
    assert_eq!((&l_src, &r_src), (&src, &src));
    assert_eq!((l_at, at, r_at), (0, WIDTH, 2 * WIDTH));
    let pattern_a = std::array::from_fn(|i| ((37 * i + (i >> 8)) as u8) ^ 0xa9);
    // SAFETY: disjoint, exclusively owned pieces; no GPU reads yet.
    unsafe {
        l_map.write_bytes(LEFT, N);
        map.copy_from_nonoverlapping(pattern_a.as_ptr(), N);
        r_map.write_bytes(RIGHT, N);
    }
    let _contender = queue.copy(1, &src, at, &out_a, || {
        let contender = take(true);
        assert_eq!(contender.1, src);
        assert_eq!(
            contender.2,
            r_at + WIDTH,
            "pending A or its guards were reissued"
        );
        // SAFETY: distinct live range. Leave it taken while testing reuse.
        unsafe { contender.3.write_bytes(0xe1, N) };
        contender
    })?;
    check_output(&out_a, &pattern_a)?;
    a.copy_finished();
    let (_held, held_src, held_at, _) = take(false);
    assert_eq!(
        (&held_src, held_at),
        (&src, r_at + 2 * WIDTH),
        "completion alone released a live owner"
    );
    drop(a);
    // No sleep, fake advancement or scheduling deadline. Inspect before any
    // allocation can drain resting: even an OS pause cannot mask old REST.
    assert!(
        lock(&STAGING).resting.is_empty(),
        "exclusive finished piece took the REST path"
    );
    let (b, b_src, b_at, b_map) = take(true);
    assert_eq!(
        (&b_src, b_at),
        (&src, at),
        "first allocation must reuse A's exact range"
    );
    // B only overwrites part of the range: untouched bytes must reach the GPU
    // as zeros, not A. The two guards must survive the allocator's clearing.
    let mut pattern_b = [0; N];
    // SAFETY: A's real queue fence completed; this is B's live mapping.
    unsafe {
        assert!(
            std::slice::from_raw_parts(b_map, N).iter().all(|&b| b == 0),
            "A not cleared on reuse"
        );
        for i in 13..N - 7 {
            pattern_b[i] = !pattern_a[i];
        }
        b_map
            .add(13)
            .copy_from_nonoverlapping(pattern_b.as_ptr().add(13), N - 20);
    }
    queue.copy(2, &b_src, b_at, &out_b, || ())?;
    check_output(&out_b, &pattern_b)?;
    check_output(&out_a, &pattern_a)?;

    // A reader appears *after* B was certified finished. It uses the same B
    // bytes in another real list. The proof must remain revoked on final drop.
    b.copy_finished();
    b.shared();
    queue.copy(3, &b_src, b_at, &out_late, || ())?;
    check_output(&out_late, &pattern_b)?;
    let before_drop = super::now();
    drop(b);
    let pool = lock(&STAGING);
    assert_eq!(
        pool.resting.len(),
        1,
        "late reader failed to revoke prompt reuse"
    );
    let &(ready, piece) = pool.resting.front().unwrap();
    assert_eq!((piece.block, piece.start, piece.len), (0, b_at, WIDTH));
    assert!(
        (before_drop + REST..=super::now() + REST).contains(&ready),
        "revoked piece did not receive the old REST interval"
    );
    Ok(())
}
