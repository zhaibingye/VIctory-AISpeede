//! Observe the *presenter's* base, not the title texture or a re-render of it.
//! Only armed by the isolated fixtures below. No extra steady-state submit/wait.
use super::*;

struct Snapshot {
    frame: u64,
    buffer: ID3D12Resource,
    layout: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    fps: (usize, usize, Vec<u8>),
}
static BASES: Mutex<Option<Vec<Snapshot>>> = Mutex::new(None);

pub(super) fn arm() {
    // Exercise the enabled host ink even before one second of fixture time.
    crate::host::METER_FPS_TENTHS.store(600, Relaxed);
    assert!(sl::lock(&BASES).replace(Vec::new()).is_none());
}

pub(crate) fn observe_base(
    h: &Host,
    l: &ID3D12GraphicsCommandList,
    back: &ID3D12Resource,
    frame: u64,
    fps: impl FnOnce() -> (usize, usize, Vec<u8>),
) {
    let mut guard = sl::lock(&BASES);
    let Some(bases) = guard.as_mut() else { return };
    // SAFETY: after composition and ink, both DXGI paths have the current
    // back in COPY_DEST. Restore it for the real presenter's final barrier.
    let src = D3D12_RESOURCE_STATE_COPY_SOURCE;
    unsafe { l.ResourceBarrier(&[transition(back, DEST, src)]) };
    unsafe { back.SetName(&windows::core::HSTRING::from(format!("test replacement/frame {frame}"))) }.unwrap();
    let (buffer, layout) = crate::capture::read_back(&h.device, l, back).expect("fixture readback");
    unsafe { buffer.SetName(&windows::core::HSTRING::from(format!("test readback/frame {frame}"))) }.unwrap();
    unsafe { l.ResourceBarrier(&[transition(back, src, DEST)]) };
    bases.push(Snapshot {
        frame,
        buffer,
        layout,
        fps: fps(),
    });
}

// Called after Host::drop_presenter: the host has retired the present lists
// and, on the signed path, the SDK has also drained both queues. Keep every
// owned readback alive until then. A successful Present alone is not a fence.
pub(super) fn check(h: &Host, dual: &[bool]) {
    unsafe { h.device.GetDeviceRemovedReason() }.unwrap();
    let bases = sl::lock(&BASES).take().expect("base observation was armed");
    assert_eq!(bases.len(), dual.len(), "one final back buffer per S_OK");
    for (i, (s, &ui)) in bases.into_iter().zip(dual).enumerate() {
        assert_eq!(s.frame, i as u64 + 1);
        let f = s.layout.Footprint;
        assert_eq!(
            (f.Width as usize, f.Height as usize, f.Depth, f.Format),
            (W, H, 1, FORMAT)
        );
        let pitch = f.RowPitch as usize;
        let start = s.layout.Offset as usize;
        let bytes = (H - 1) * pitch + W * 4;
        assert!(pitch >= W * 4 && start + bytes <= unsafe { s.buffer.GetDesc() }.Width as usize);
        let mut p = std::ptr::null_mut();
        // SAFETY: owned, retired readback; Map's range spans the last live
        // pixel, not trailing (possibly unallocated) row padding.
        let rows = unsafe {
            s.buffer
                .Map(
                    0,
                    Some(&D3D12_RANGE {
                        Begin: start,
                        End: start + bytes,
                    }),
                    Some(&mut p),
                )
                .unwrap();
            assert!(!p.is_null());
            std::slice::from_raw_parts(p.cast::<u8>().add(start), bytes)
        };
        let inside =
            |r: RECT, x, y| (r.left..r.right).contains(&x) && (r.top..r.bottom).contains(&y);
        for y in 0..H {
            for x in 0..W {
                let (px, py) = (x as i32, y as i32);
                let object = (X[i]..X[i] + 96).contains(&px) && (180..252).contains(&py);
                // Independent of the SDK and captured samples: UNORM values
                // of the fixture's clears, premultiplied green at alpha 128.
                let scene: [u8; 4] = if object {
                    [223, 191, 32, 255]
                } else {
                    [32, 32, 128, 255]
                };
                let expected = if x < s.fps.0 && y < s.fps.1 {
                    let at = 4 * (y * s.fps.0 + x);
                    s.fps.2[at..at+4].try_into().unwrap()
                } else if ui && inside(HUD, px, py) {
                    [255, 0, 64, 255]
                } else if ui && inside(GLASS, px, py) {
                    let scaled = |c: u8| ((u32::from(c) * 127 + 127) / 255) as u8;
                    [
                        scaled(scene[0]),
                        128 + scaled(scene[1]),
                        scaled(scene[2]),
                        255,
                    ]
                } else {
                    scene
                };
                let at = y * pitch + x * 4;
                let got = &rows[at..at + 4];
                assert!(
                    got[3] == 255
                        && got[..3]
                            .iter()
                            .zip(expected)
                            .all(|(a, b)| a.abs_diff(b) <= 1),
                    "base frame {}, ({x},{y}) RGBA {got:?} != {expected:?}",
                    s.frame
                );
            }
        }
        unsafe { s.buffer.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 })) };
    }
}

// The normal host may consume and log a debug message as a flight retires.
// Observe errors at emission as well; an empty queue at teardown isn't proof.
static FIRST_ERROR: Mutex<Option<String>> = Mutex::new(None);
pub(in crate::streamline) struct Validation(ID3D12InfoQueue1, u32);
impl Validation {
    pub(in crate::streamline) fn listen(h: &Host) -> Self {
        unsafe extern "system" fn message(
            _: D3D12_MESSAGE_CATEGORY,
            severity: D3D12_MESSAGE_SEVERITY,
            id: D3D12_MESSAGE_ID,
            description: windows::core::PCSTR,
            _: *mut std::ffi::c_void,
        ) {
            if severity.0 <= D3D12_MESSAGE_SEVERITY_ERROR.0 {
                let mut first = sl::lock(&FIRST_ERROR);
                if first.is_none() {
                    // SAFETY: the description belongs to the debug layer and
                    // is valid during this callback. No D3D calls here.
                    let desc = if description.is_null() {
                        String::new()
                    } else {
                        unsafe { description.display() }.to_string()
                    };
                    eprintln!("D3D12 {}: {desc}", id.0);
                    *first = Some(format!("D3D12 {}: {desc}", id.0));
                }
            }
        }
        let queue: ID3D12InfoQueue1 = h.device.cast().expect("enable VICTORY_D3D12_DEBUG=1");
        let mut cookie = 0;
        unsafe {
            queue.RegisterMessageCallback(
                Some(message),
                D3D12_MESSAGE_CALLBACK_IGNORE_FILTERS,
                std::ptr::null_mut(),
                &mut cookie,
            )
        }
        .unwrap();
        Self(queue, cookie)
    }

    pub(in crate::streamline) fn finish(self, h: &Host) {
        unsafe { self.0.UnregisterMessageCallback(self.1) }.unwrap();
        unsafe { h.device.GetDeviceRemovedReason() }.unwrap();
        let error = h.log_messages().or_else(|| sl::lock(&FIRST_ERROR).take());
        assert!(error.is_none(), "{error:?}");
    }
}
