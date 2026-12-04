//! Deterministic order, without relying on how far ahead a title thread runs.
use super::*;
use crate::display_plane::Queued;
use windows::Win32::Graphics::Direct3D12::*;

fn target(width: u64) -> This {
    let null = std::ptr::null();
    let mut r = null;
    let desc = ResourceDesc {
        flags: 1,
        ..texture(width, 8, 28, 1)
    };
    assert_eq!(
        create_committed(
            null,
            &PROPERTIES,
            0,
            &desc,
            0,
            null.cast(),
            &RESOURCE_IIDS[0],
            &mut r
        ),
        S_OK
    );
    r
}

#[test]
#[ignore = "isolated native Direct queue and D3D12 debug layer"]
fn pinned_planes_follow_the_preceding_submitted_writer() {
    let h = crate::host::host().expect("native device");
    let objects = [target(16), target(8)];
    let owners = objects.map(|r| host_copy(r).unwrap());
    assert_ne!(owners[0].serial, owners[1].serial);
    let before = h.new_list().unwrap();
    let initial = [
        D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
        D3D12_RESOURCE_STATE_COPY_DEST,
    ];
    for (p, st) in owners.iter().zip(initial) {
        before.transition_copy(p, st.0 as u32);
    }
    before.close();
    h.execute_sync_internal(&before);
    let writer = h.new_list().unwrap();
    let left = [
        D3D12_RESOURCE_STATE_RENDER_TARGET,
        D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
    ];
    for (i, (p, st)) in owners.iter().zip(left).enumerate() {
        writer.transition_copy(p, D3D12_RESOURCE_STATE_RENDER_TARGET.0 as u32);
        // SAFETY: live host RTV, in RENDER_TARGET when this list executes.
        unsafe {
            writer.list.ClearRenderTargetView(
                h.rtv(Some(&p.texture), None),
                &[[1., 0., 0., 1.], [0., 1., 0., 1.]][i],
                None,
            );
        }
        writer.transition_copy(p, st.0 as u32);
    }
    writer.close();
    // The title calls Present behind an already recorded writer. The worker
    // has not submitted that writer yet. Only the pinned resources may cross.
    let planes = objects.map(|r| Queued::pin(r).unwrap());
    for obj in objects {
        assert_eq!(slot::<Release>(obj, 0x10)(obj), 0);
    }
    let states = || planes.each_ref().map(|p| p.at_present().state);
    let enqueued = states();
    assert_eq!(enqueued, initial.map(|s| s.0 as u32));
    h.execute_sync_internal(&writer); // original state prelude, clear, Direct Signal and wait
    for (p, owner) in planes.iter().zip(&owners) {
        assert_eq!(p.at_present().texture, &owner.texture);
    }
    let observed = states();
    let submitted = owners
        .each_ref()
        .map(|t| t.state.load(std::sync::atomic::Ordering::Relaxed));
    assert_eq!(submitted, left.map(|s| s.0 as u32));
    assert!(unsafe { h.device.GetDeviceRemovedReason() }.is_ok());
    assert!(h.log_messages().is_none());
    // Negative control: neither enqueue-time StateBefore would be legal now.
    // Compare on the CPU rather than issuing invalid barriers on the device.
    assert!(enqueued.into_iter().zip(submitted).all(|(old, new)| old != new));
    assert_eq!(
        observed, submitted,
        "stale StateBefore supplied to the presenter"
    );

    // A second producer runs AFTER the consumer records but BEFORE it is sent.
    // The original per-list prelude must reconcile its state, not discard this writer.
    let consumer = h.new_list().unwrap();
    let reads = planes.each_ref().map(|plane| {
        let input = plane.at_present();
        input.record_entry(&consumer);
        let previous = D3D12_RESOURCE_STATES(input.state as i32);
        let read = D3D12_RESOURCE_STATE_COPY_SOURCE;
        // SAFETY: registered entry on a fresh list, restored to its tracked exit.
        unsafe {
            consumer.list.ResourceBarrier(&[crate::host::transition(
                input.texture,
                previous,
                read,
            )]);
            let cut = crate::capture::read_back(&h.device, &consumer.list, input.texture).unwrap();
            consumer.list.ResourceBarrier(&[crate::host::transition(
                input.texture,
                read,
                previous,
            )]);
            cut
        }
    });
    consumer.close();
    let other = h.new_list().unwrap();
    for (i, p) in owners.iter().enumerate() {
        other.transition_copy(p, D3D12_RESOURCE_STATE_RENDER_TARGET.0 as u32);
        unsafe {
            other.list.ClearRenderTargetView(
                h.rtv(Some(&p.texture), None),
                &[[0., 0., 1., 1.], [1., 1., 0., 1.]][i],
                None,
            );
        }
        other.transition_copy(p, initial[i].0 as u32);
    }
    other.close();
    h.execute_sync_internal(&other);
    assert_eq!(states(), initial.map(|s| s.0 as u32));
    h.execute_sync_internal(&consumer);
    assert_eq!(states(), observed);
    for ((buf, f), expected) in reads
        .into_iter()
        .zip([[0u8, 0, 255, 255], [255, 255, 0, 255]])
    {
        let (width, height, pitch, first) = (
            f.Footprint.Width as usize,
            f.Footprint.Height as usize,
            f.Footprint.RowPitch as usize,
            f.Offset as usize,
        );
        let end = first + (height - 1) * pitch + 4 * width;
        let mut at = std::ptr::null_mut();
        // SAFETY: the consumer's synchronous Direct fence completed; read only the 2D footprint.
        unsafe {
            buf.Map(
                0,
                Some(&D3D12_RANGE {
                    Begin: first,
                    End: end,
                }),
                Some(&mut at),
            )
            .unwrap();
            let ok = (0..height).all(|y| {
                std::slice::from_raw_parts(at.cast::<u8>().add(first + y * pitch), 4 * width)
                    .chunks_exact(4)
                    .all(|p| p == expected)
            });
            buf.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
            assert!(ok, "consumer lost the intervening writer");
        }
    }
    assert!(unsafe { h.device.GetDeviceRemovedReason() }.is_ok());
    assert!(h.log_messages().is_none());
}
