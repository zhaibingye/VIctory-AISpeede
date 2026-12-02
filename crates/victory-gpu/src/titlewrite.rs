//! Descriptor copies and optional read-only observation of guarded write faults.

/// Bytes of the title's that we put into its memory for it (a descriptor it
/// has copied): skip the write when the bytes are already there
/// (`VICTORY_SAME_RECORDS=0`: always write).
///
/// # Safety
/// `[from, from + n)` and `[to, to + n)` are the title's.
pub(crate) unsafe fn put(to: *mut u8, from: *const u8, n: usize) {
    // SAFETY: by the caller.
    unsafe {
        let there = || std::slice::from_raw_parts(to.cast_const(), n) == std::slice::from_raw_parts(from, n);
        if crate::toggled!("VICTORY_SAME_RECORDS") && there() {
            #[cfg(feature = "diagnostics")]
            RECORDS_SKIPPED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return;
        }
        std::ptr::copy(from, to, n);
    }
}

#[cfg(feature = "diagnostics")]
static RECORDS_SKIPPED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(feature = "diagnostics")]
pub(crate) fn same_records_skipped() -> u64 {
    RECORDS_SKIPPED.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(feature = "diagnostics")]
mod decode;

#[cfg(feature = "diagnostics")]
pub(crate) use sites::{busiest, observe};

#[cfg(feature = "diagnostics")]
mod sites {
    use super::decode;
    use std::path::PathBuf;
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
    use windows_sys::Win32::System::Diagnostics::Debug::CONTEXT;

    /// Samples the instruction and bytes before the normal write-fault path.
    /// Does not emulate the instruction, skip the write or change protection.
    pub(crate) fn observe(context: &CONTEXT, at: usize) {
        static FILE: OnceLock<Option<PathBuf>> = OnceLock::new();
        let Some(file) = FILE
            .get_or_init(|| std::env::var_os("VICTORY_WRITE_SITES").filter(|f| !f.is_empty()).map(PathBuf::from))
            .as_deref()
        else {
            return;
        };
        let rip = context.Rip as usize;
        let mut code = [0u8; 15];
        let left = 4096 - rip % 4096;
        let code = if crate::host::read_into(rip as *const u8, &mut code) {
            &code[..]
        } else if left < code.len() && crate::host::read_into(rip as *const u8, &mut code[..left]) {
            &code[..left]
        } else {
            return;
        };
        let Some(store) = decode::store(code, context).filter(|store| store.can_look(code)) else {
            return;
        };
        const BLOCK: usize = crate::watch::PAGE;
        let end = store.at.wrapping_add(store.size);
        if !(store.at..end).contains(&at) || store.at / BLOCK != (end - 1) / BLOCK {
            return;
        }
        let mut bytes = [0u8; 32];
        let there = &mut bytes[..store.size];
        if crate::host::read_into(store.at as *const u8, there) {
            learn(file, rip, store.same(there));
        }
    }

    /// Faulting stores by their place in the title's code: the place, and how
    /// many left the memory as it was (the low half) or did not (the high one).
    static LEARNED: [(AtomicUsize, AtomicU64); 1 << 9] = [const { (AtomicUsize::new(0), AtomicU64::new(0)) }; 1 << 9];

    /// A store that can be made to look first would leave memory unchanged,
    /// or not. Record predominantly unchanged sites for the next launch
    /// (`victory_loader::write_sites`).
    fn learn(file: &'static std::path::Path, rip: usize, same: bool) {
        let slot = &LEARNED[(rip as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) as usize >> 55 & 511];
        let there = slot.0.compare_exchange(0, rip, Relaxed, Relaxed).unwrap_or_else(|there| there);
        if there != 0 && there != rip {
            return;
        }
        let counts = slot.1.fetch_add(if same { 1 } else { 1 << 32 }, Relaxed);
        let (stayed, changed) = (counts & 0xffff_ffff, counts >> 32);
        if !same || stayed != 256 || changed * 4 > stayed {
            return;
        }
        // (Not here, under a fault of the title's.)
        std::thread::spawn(move || {
            let Some((image, offset)) = place(rip) else {
                return;
            };
            use std::io::Write;
            let line = format!("{image} {offset:x}\n");
            let known = std::fs::read_to_string(file).unwrap_or_default();
            if known.lines().any(|l| l.starts_with(line.trim_end())) {
                return;
            }
            if let Ok(mut file) = std::fs::OpenOptions::new().append(true).create(true).open(file) {
                let _ = file.write_all(line.as_bytes());
            }
            tracing::info!(image, offset = format_args!("{offset:#x}"), stayed, changed, "a write of the title's that mostly changes nothing, noted");
        });
    }

    /// The file name of the image `address` is in, and where in it.
    fn place(address: usize) -> Option<(String, usize)> {
        use windows_sys::Win32::System::LibraryLoader::{
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW, GetModuleHandleExW,
        };
        const FLAGS: u32 = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
        let mut module = std::ptr::null_mut();
        let mut name = [0u16; 1024];
        // SAFETY: an address, and room for the answers.
        let n = unsafe {
            if GetModuleHandleExW(FLAGS, address as *const u16, &mut module) == 0 {
                return None;
            }
            GetModuleFileNameW(module, name.as_mut_ptr(), name.len() as u32)
        } as usize;
        let path = String::from_utf16_lossy(&name[..n]);
        let file = path.rsplit(['\\', '/']).next()?.to_owned();
        (!file.is_empty()).then(|| (file, address - module as usize))
    }

    /// The places with the most faulting stores, for the log: offset in its
    /// image, how many left the memory as it was, how many did not.
    pub(crate) fn busiest() -> String {
        let mut all: Vec<(u64, u64, usize)> = LEARNED
            .iter()
            .map(|(rip, counts)| (counts.load(Relaxed), rip.load(Relaxed)))
            .filter(|s| s.1 != 0)
            .map(|(counts, rip)| (counts & 0xffff_ffff, counts >> 32, rip))
            .collect();
        all.sort_unstable_by_key(|s| std::cmp::Reverse(s.0 + s.1));
        let of = |&(stayed, changed, rip): &(u64, u64, usize)| {
            let (image, offset) = place(rip).unwrap_or_default();
            format!("{}+{offset:x} {stayed}/{changed}", image.chars().skip(14).take(4).collect::<String>())
        };
        all.iter().take(16).map(of).collect::<Vec<_>>().join(", ")
    }
}
