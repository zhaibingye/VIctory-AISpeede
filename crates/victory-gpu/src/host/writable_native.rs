//! Native contract for the writable small-buffer class. Run alone, with an
//! enabled debug layer on a device with a nonzero local-memory budget.
use super::*;
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree,
};

const BYTES: usize = 64 << 10;
const MEM_WRITE_WATCH: u32 = 0x20_0000;

struct Mapping(usize);
impl Mapping {
    fn new() -> Self {
        // SAFETY: new, exclusive committed storage.
        let p = unsafe {
            VirtualAlloc(
                std::ptr::null(),
                BYTES,
                MEM_COMMIT | MEM_RESERVE | MEM_WRITE_WATCH,
                PAGE_READWRITE,
            )
        };
        assert!(!p.is_null());
        Self(p as usize)
    }
}
impl Drop for Mapping {
    fn drop(&mut self) {
        crate::shadow::unregister(self.0, self.0 as u64);
        // SAFETY: release the original base, after the list and its owners.
        unsafe { VirtualFree(self.0 as _, 0, MEM_RELEASE) };
    }
}

#[test]
#[ignore = "isolated process with default placement: VICTORY_RELAY=0 VICTORY_CARD_BUFFERS_MIN_MB=1"]
fn writable_class_keeps_untouched_bytes_after_a_real_direct_write() -> windows::core::Result<()> {
    assert!(std::env::var_os("VICTORY_PLACE_WRITABLE").is_none(), "test the inherited default");
    assert!(!relay());
    let h = host().expect("native host");
    if cfg!(feature = "diagnostics") && crate::switch::on("VICTORY_D3D12_DEBUG") {
        assert!(h.messages.is_some(), "debug layer requested");
    }
    let [budget, used, ..] = h.video_memory().expect("real adapter budget");
    assert!(budget > used + BYTES as u64);
    let yes = Mapping::new();
    let no = Mapping::new();
    let initial = (0..BYTES)
        .map(|i| (i.wrapping_mul(127) ^ (i >> 6)) as u8)
        .collect::<Vec<_>>();
    // SAFETY: the mapping is valid, exclusively written before GPU submission.
    unsafe {
        std::ptr::copy_nonoverlapping(initial.as_ptr(), yes.0 as *mut u8, BYTES);
    }
    crate::shadow::register_resource(yes.0, yes.0 as u64, BYTES as u64, true);
    crate::shadow::register(no.0, no.0 as u64, BYTES as u64);
    let local = crate::shadow::find(yes.0 as u64, BYTES as u64).expect("writable buffer");
    let ordinary = crate::shadow::find(no.0 as u64, BYTES as u64).expect("ordinary buffer");
    assert!(
        local.carded(),
        "creation usage must make this small buffer eligible"
    );
    assert!(
        !ordinary.carded(),
        "the size threshold still applies to the ordinary buffer"
    );
    assert!(std::sync::Arc::ptr_eq(
        &local,
        &crate::shadow::find(yes.0 as u64 + 64, 16).unwrap()
    ));
    let old_owner = local.clone();
    for (offset, changed) in [(64usize, [0x6D; 16]), (BYTES - 20, [0x39; 16])] {
        let l = h.new_list()?;
        let (upload, p) = l
            .upload(h, changed.len() as u64)
            .expect("immutable GPU write source");
        l.defer_refresh(&old_owner, yes.0, BYTES);
        l.defer_gpu_write(&old_owner, yes.0 + offset, changed.len());
        // SAFETY: committed upload bytes, open list, and in-bounds offsets.
        unsafe {
            std::ptr::copy_nonoverlapping(changed.as_ptr(), p, changed.len());
            l.list.CopyBufferRegion(
                &old_owner.buffer,
                offset as u64,
                &upload,
                0,
                changed.len() as u64,
            );
            l.list.ResourceBarrier(&[transition(
                &old_owner.buffer,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_COMMON,
            )]);
        }
        l.close();
        assert!(h.submit(&[&l], false, None).is_none());
        let expected = if offset == 64 {
            &initial[..]
        } else {
            // The first write must survive the second submission's refresh.
            let restored = unsafe { std::slice::from_raw_parts((yes.0 + 64) as *const u8, 16) };
            assert_eq!(restored, &[0x6D; 16]);
            &initial[..]
        };
        let bytes = unsafe { std::slice::from_raw_parts(yes.0 as *const u8, BYTES) };
        assert_eq!(&bytes[offset..offset + 16], &changed);
        assert_eq!(&bytes[..64], &expected[..64]);
        assert_eq!(&bytes[BYTES - 4..], &expected[BYTES - 4..]);
    }
    if let Some(text) = h.log_messages() {
        panic!("D3D12 validation: {text}");
    }
    Ok(())
}
