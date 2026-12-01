//! Synthetic direct-queue relay fetch. Two card buffers cover the same logical
//! title addresses. Physical copy order is free; the landing order is not.

use super::{direct_packet, host, wait_relay_fetch};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::System::Threading::CreateEventW;
use windows::core::{Interface, Owned, Result};

const SIZE: usize = 64;
const GUARD: u8 = 0xfe;
// (resource, lo, hi), in logical landing order. B's representative is piece
// index 2, not resource index 1. A has a disjoint piece, a nested piece,
// a partial overlap, and an adjacent piece. No source requests [44, 56).
const PIECES: [(usize, usize, usize); 6] = [
    (0, 56, 61),
    (0, 8, 32),
    (1, 16, 40),
    (0, 20, 25),
    (0, 28, 36),
    (0, 36, 44),
];

fn verify_landing(packed: &[u8], offsets: &[u64], source: &[[u8; SIZE]; 2]) {
    assert_eq!(offsets.len(), PIECES.len());
    let mut title = [GUARD; SIZE];
    for (&(id, lo, hi), &at) in PIECES.iter().zip(offsets) {
        let at = usize::try_from(at).unwrap();
        let piece = &packed[at..at + (hi - lo)];
        // Includes bytes of earlier logical pieces that later get overwritten.
        assert_eq!(
            piece,
            &source[id][lo..hi],
            "wrong packed view for {id}:{lo}..{hi}"
        );
        title[lo..hi].copy_from_slice(piece);
    }
    // Independent last-writer oracle, including the untouched prefix, suffix
    // and internal hole. Neither A-then-B nor B-then-A reproduces this.
    let mut expected = [GUARD; SIZE];
    for (id, lo, hi) in [
        (0, 8, 16), (1, 16, 20), (0, 20, 25), (1, 25, 28), (0, 28, 44), (0, 56, 61),
    ] {
        expected[lo..hi].copy_from_slice(&source[id][lo..hi]);
    }
    assert_eq!(title, expected);
}

#[test]
fn native_direct_packet_fenced_reuse_preserves_aba_and_holes() -> Result<()> {
    let Some(host) = host() else {
        assert!(
            std::env::var_os("VICTORY_REQUIRE_NATIVE_PACKET").is_none_or(|v| v != "1"),
            "native D3D12 host required"
        );
        eprintln!("skipping native direct packet fixture: no D3D12 host");
        return Ok(());
    };

    let card: [ID3D12Resource; 2] =
        std::array::from_fn(|_| host.uav_buffer(SIZE as u64).expect("device-local source"));
    // Opaque, distinct copy identities; deliberately *not* the title address.
    let packet = direct_packet::plan(PIECES.map(|(id, lo, hi)| ([41, 7][id], lo, hi)))
        .expect("valid packet");
    let mut regions: Vec<_> = packet.regions.iter().map(|r| (PIECES[r.source].0, r.lo, r.hi)).collect();
    regions.sort_unstable();
    assert_eq!(regions, [(0, 8, 44), (0, 56, 61), (1, 16, 40)]);
    let physical: usize = regions.iter().map(|(_, lo, hi)| hi - lo).sum();
    let logical: usize = PIECES.iter().map(|(_, lo, hi)| hi - lo).sum();
    assert_eq!((regions.len(), physical), (3, 65));
    assert_eq!((PIECES.len(), logical), (6, 74));
    assert_eq!(packet.bytes, physical as u64);
    for r in &packet.regions {
        assert!(r.dst <= packet.bytes - (r.hi - r.lo) as u64, "copy outside packet");
    }

    // Use the relay's mapped scratch kind, with a guard beyond the packed
    // extent. Leave prior contents intact for the second fetch.
    let capacity = physical + 19;
    let (scratch, mapped) = host.shared_buffer(capacity as u64).expect("mapped relay scratch");
    // SAFETY: exclusively owned CPU-visible allocation, not yet submitted.
    unsafe { mapped.write_bytes(GUARD, capacity) };
    let mut producer = crate::inplace::Rig::new(&host.device)?;
    let (allocator, list) = host.make_prelude().expect("direct list");
    // SAFETY: independent direct queue so the gate never blocks a host submission.
    let (queue, fence, gate, event) = unsafe {
        let queue: ID3D12CommandQueue = host.device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
            Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
            ..Default::default()
        })?;
        let fence: ID3D12Fence = host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
        let gate: ID3D12Fence = host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
        (queue, fence, gate, Owned::new(CreateEventW(None, false, false, None)?))
    };

    for generation in 0..2u8 {
        // Unique values across offset, resource and submission. store() waits
        // for each producer copy; the fetch sees completed card writes.
        let source: [[u8; SIZE]; 2] = std::array::from_fn(|id| {
            std::array::from_fn(|i| (generation << 7) | ((id as u8) << 6) | i as u8)
        });
        for (buffer, bytes) in card.iter().zip(&source) {
            producer.store(buffer, 0, bytes)?;
        }
        let sent = u64::from(generation) + 1;
        // SAFETY: same allocator, list and buffers, reused only after the
        // preceding wait and all CPU views ended. Copy extents checked above.
        let pending = unsafe {
            allocator.Reset()?;
            list.Reset(&allocator, None)?;
            for r in &packet.regions {
                let buffer = &card[PIECES[r.source].0];
                list.CopyBufferRegion(&scratch, r.dst, buffer, r.lo as u64, (r.hi - r.lo) as u64);
            }
            list.Close()?;
            let lists = [Some(list.cast::<ID3D12CommandList>()?)];
            queue.Wait(&gate, sent)?;
            queue.ExecuteCommandLists(&lists);
            let signalled = queue.Signal(&fence, sent);
            let pending = fence.GetCompletedValue(); // do not read mapped scratch here
            gate.Signal(sent)?; // release before any assertion, even if queue.Signal failed
            signalled?;
            pending
        };
        wait_relay_fetch(&fence, sent, *event)?; // rejects removed-device sentinel
        assert_eq!(pending, sent - 1, "fetch passed a closed gate");
        // SAFETY: confirmed completion, live mapping, no concurrent GPU write.
        // This immutable view ends before the next submission reuses scratch.
        let bytes = unsafe { std::slice::from_raw_parts(mapped.cast_const(), capacity) };
        assert!(
            bytes[physical..].iter().all(|&b| b == GUARD),
            "wrote past packed extent"
        );
        verify_landing(&bytes[..physical], &packet.offsets, &source);
    }
    Ok(())
}
