//! Decodes x86-64 stores for read-only write-site diagnostics: moves and
//! byte ORs with an immediate. It never executes the store.

use windows_sys::Win32::System::Diagnostics::Debug::CONTEXT;

#[derive(Clone, Copy)]
enum Op {
    /// These bytes (the low `size` of them).
    Put([u8; 32]),
    OrByte(u8),
}

#[derive(Clone, Copy, PartialEq, Debug)]
struct Register {
    number: usize,
    high: bool,
}

pub(super) struct Store {
    /// Where it stores, and how many bytes.
    pub(super) at: usize,
    pub(super) size: usize,
    /// The instruction's length.
    pub(super) len: usize,
    op: Op,
}

fn general(c: &CONTEXT, number: usize) -> u64 {
    match number {
        0 => c.Rax,
        1 => c.Rcx,
        2 => c.Rdx,
        3 => c.Rbx,
        4 => c.Rsp,
        5 => c.Rbp,
        6 => c.Rsi,
        7 => c.Rdi,
        8 => c.R8,
        9 => c.R9,
        10 => c.R10,
        11 => c.R11,
        12 => c.R12,
        13 => c.R13,
        14 => c.R14,
        _ => c.R15,
    }
}

#[cfg(test)]
fn general_mut(c: &mut CONTEXT, number: usize) -> &mut u64 {
    match number {
        0 => &mut c.Rax,
        1 => &mut c.Rcx,
        2 => &mut c.Rdx,
        3 => &mut c.Rbx,
        4 => &mut c.Rsp,
        5 => &mut c.Rbp,
        6 => &mut c.Rsi,
        7 => &mut c.Rdi,
        8 => &mut c.R8,
        9 => &mut c.R9,
        10 => &mut c.R10,
        11 => &mut c.R11,
        12 => &mut c.R12,
        13 => &mut c.R13,
        14 => &mut c.R14,
        _ => &mut c.R15,
    }
}

impl Register {
    /// Operand `number` of `size` bytes, with or without a REX prefix.
    fn of(number: usize, size: usize, rex: bool) -> Register {
        if size == 1 && !rex && (4..8).contains(&number) {
            Register { number: number - 4, high: true }
        } else {
            Register { number, high: false }
        }
    }

    fn get(self, c: &CONTEXT) -> u64 {
        general(c, self.number) >> if self.high { 8 } else { 0 }
    }
}

/// The upper half of vector register `reg`, where the context has it; nothing
/// in it if the thread used none.
fn upper(c: &CONTEXT, reg: usize) -> Option<[u8; 16]> {
    use windows_sys::Win32::System::Diagnostics::Debug::{GetXStateFeaturesMask, LocateXStateFeature};
    const AVX: u32 = 2;
    let mut mask = 0;
    // SAFETY: a context as the system passes it to a handler (the calls
    // change nothing of it).
    unsafe {
        if GetXStateFeaturesMask(c, &mut mask) == 0 {
            return None;
        }
        if mask >> AVX & 1 == 0 {
            return Some([0; 16]);
        }
        let mut len = 0;
        let at = LocateXStateFeature(c, AVX, &mut len) as *const [u8; 16];
        (!at.is_null() && len as usize >= 16 * 16).then(|| at.add(reg).read_unaligned())
    }
}

/// The store at the start of `code`, which the registers are those of.
pub(super) fn store(code: &[u8], c: &CONTEXT) -> Option<Store> {
    let mut at = 0;
    let mut next = || {
        let byte = code.get(at).copied();
        at += 1;
        byte
    };
    let (mut narrow, mut repeat, mut long) = (false, 0u8, false);
    let mut byte = next()?;
    loop {
        match byte {
            0xf0 => return None,
            0x66 => narrow = true,
            0xf2 | 0xf3 => repeat = byte,
            // (Of data and stack segments nothing is used; branch hints.)
            0x2e | 0x36 | 0x3e | 0x26 => {}
            _ => break,
        }
        byte = next()?;
    }
    let mut rex = 0u8;
    if byte & 0xf0 == 0x40 {
        rex = byte;
        byte = next()?;
    }
    // The vector prefixes, with their own forms of the others.
    let vector = match byte {
        0xc5 if rex == 0 => {
            let b = next()?;
            rex = if b & 0x80 == 0 { 0x44 } else { 0x40 };
            Some(b)
        }
        0xc4 if rex == 0 => {
            let (b, d) = (next()?, next()?);
            if b & 0x1f != 1 {
                return None;
            }
            rex = 0x40 | (!b >> 5 & 7) | (d >> 4 & 8);
            Some(d)
        }
        _ => None,
    };
    if let Some(b) = vector {
        if narrow || repeat != 0 {
            return None;
        }
        long = b & 4 != 0;
        // (A store has no third register.)
        if b >> 3 & 15 != 15 {
            return None;
        }
        (narrow, repeat) = match b & 3 {
            0 => (false, 0),
            1 => (true, 0),
            2 => (false, 0xf3),
            _ => (false, 0xf2),
        };
        byte = next()?;
    }
    let two = vector.is_some() || byte == 0x0f;
    if two && vector.is_none() {
        byte = next()?;
    }
    let wide = rex & 8 != 0;
    let modrm = next()?;
    let (mode, reg, rm) = (modrm >> 6, (modrm >> 3 & 7) as usize | (rex as usize & 4) << 1, modrm & 7);
    if mode == 3 {
        return None;
    }
    // The address, all but what hangs on the instruction's length.
    let mut address = 0u64;
    let mut on_rip = false;
    let mut base = Some(rm as usize | (rex as usize & 1) << 3);
    if rm == 4 {
        let sib = next()?;
        let index = (sib >> 3 & 7) as usize | (rex as usize & 2) << 2;
        if index != 4 {
            address = general(c, index) << (sib >> 6);
        }
        base = Some((sib & 7) as usize | (rex as usize & 1) << 3);
        if sib & 7 == 5 && mode == 0 {
            base = None;
        }
    } else if rm == 5 && mode == 0 {
        base = None;
        on_rip = true;
    }
    if let Some(base) = base {
        address = address.wrapping_add(general(c, base));
    }
    let displacement = match mode {
        1 => i64::from(next()? as i8),
        2 => i64::from(i32::from_le_bytes([next()?, next()?, next()?, next()?])),
        _ if base.is_none() => i64::from(i32::from_le_bytes([next()?, next()?, next()?, next()?])),
        _ => 0,
    };
    address = address.wrapping_add(displacement as u64);

    let words = if wide {
        8
    } else if narrow {
        2
    } else {
        4
    };
    let put = |value: u64| {
        let mut bytes = [0; 32];
        bytes[..8].copy_from_slice(&value.to_le_bytes());
        Op::Put(bytes)
    };
    let of = |size: usize| Register::of(reg, size, rex != 0);
    let vector_bytes = || {
        // SAFETY: the registers, whichever way they are named.
        let x = unsafe { &c.Anonymous.FltSave }.XmmRegisters[reg];
        let mut bytes = [0; 32];
        bytes[..8].copy_from_slice(&x.Low.to_le_bytes());
        bytes[8..16].copy_from_slice(&x.High.to_le_bytes());
        bytes
    };
    let (op, size) = if long {
        if !matches!((byte, narrow, repeat), (0x11 | 0x29, _, 0) | (0x7f, true, 0) | (0x7f, false, 0xf3) | (0xe7, true, 0)) {
            return None;
        }
        let mut bytes = vector_bytes();
        bytes[16..].copy_from_slice(&upper(c, reg)?);
        (Op::Put(bytes), 32)
    } else if two {
        match (byte, narrow, repeat) {
            (0x11, _, 0) | (0x29, _, 0) | (0x7f, true, 0) | (0x7f, false, 0xf3) | (0xe7, true, 0) => (Op::Put(vector_bytes()), 16),
            (0x11, false, 0xf3) => (Op::Put(vector_bytes()), 4),
            (0x11, false, 0xf2) | (0x13, _, 0) | (0xd6, true, 0) => (Op::Put(vector_bytes()), 8),
            (0x17, _, 0) => {
                let mut bytes = vector_bytes();
                bytes.copy_within(8..16, 0);
                (Op::Put(bytes), 8)
            }
            (0x7e, true, 0) => (Op::Put(vector_bytes()), if wide { 8 } else { 4 }),
            _ if vector.is_some() || repeat != 0 => return None,
            (0xc3, false, _) => (put(of(words).get(c)), words),
            _ => return None,
        }
    } else {
        if repeat != 0 {
            return None;
        }
        let size = if byte & 1 == 0 { 1 } else { words };
        let mut constant = |bytes: usize| -> Option<u64> {
            Some(match bytes {
                1 => next()? as i8 as i64 as u64,
                2 => i64::from(i16::from_le_bytes([next()?, next()?])) as u64,
                _ => i64::from(i32::from_le_bytes([next()?, next()?, next()?, next()?])) as u64,
            })
        };
        match byte {
            0x88 | 0x89 => (put(of(size).get(c)), size),
            0xc6 | 0xc7 if reg & 7 == 0 => (put(constant(size)?), size),
            0x80 if reg & 7 == 1 => (Op::OrByte(next()?), 1),
            _ => return None,
        }
    };
    if on_rip {
        address = address.wrapping_add(c.Rip).wrapping_add(at as u64);
    }
    Some(Store { at: address as usize, size, len: at, op })
}

impl Store {
    /// Whether the store would leave the sampled bytes unchanged.
    pub(super) fn same(&self, there: &[u8]) -> bool {
        match self.op {
            Op::Put(bytes) => there == &bytes[..self.size],
            Op::OrByte(bits) => there.first().is_some_and(|byte| byte & bits == bits),
        }
    }

    /// Whether the loader may make it look before it writes
    /// (`victory_loader::write_sites`, which looks itself): an `or` of a byte
    /// with a constant, a move of 4 bytes or more; of the five bytes a jump
    /// needs.
    pub(super) fn can_look(&self, code: &[u8]) -> bool {
        let at = usize::from(code[0] & 0xf0 == 0x40);
        self.len >= 5
            && match self.op {
                Op::OrByte(_) => code[at] == 0x80,
                Op::Put(_) => matches!(code[0], 0xc4 | 0xc5) && self.size >= 16 || matches!(code[at], 0x89 | 0xc7),
            }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context() -> CONTEXT {
        // SAFETY: plain data.
        unsafe { std::mem::zeroed() }
    }

    /// The instruction's address, size and length, with every register its
    /// number times 0x10000.
    fn decoded(code: &[u8]) -> Option<(usize, usize, usize)> {
        let mut c = context();
        for n in 0..16 {
            *general_mut(&mut c, n) = n as u64 * 0x10000;
        }
        c.Rip = 0x7000_0000;
        let mut padded = code.to_vec();
        padded.resize(15, 0xcc);
        store(&padded, &c).map(|s| (s.at, s.size, s.len))
    }

    #[test]
    fn stores_are_told_by_their_bytes() {
        // mov [rcx+rax+48h], rbx
        assert_eq!(decoded(&[0x48, 0x89, 0x5c, 0x01, 0x48]), Some((0x10048, 8, 5)));
        // mov [rbx], rdx
        assert_eq!(decoded(&[0x48, 0x89, 0x13]), Some((0x30000, 8, 3)));
        // or byte [r9+9eh], 1
        assert_eq!(decoded(&[0x41, 0x80, 0x89, 0x9e, 0, 0, 0, 1]), Some((0x9009e, 1, 8)));
        // mov word [rsp], 1234h
        assert_eq!(decoded(&[0x66, 0xc7, 0x04, 0x24, 0x34, 0x12]), Some((0x40000, 2, 6)));
        // mov [rip+10h], al; mov byte [rip+10h], 5 (counted from its end)
        assert_eq!(decoded(&[0x88, 0x05, 0x10, 0, 0, 0]), Some((0x7000_0016, 1, 6)));
        assert_eq!(decoded(&[0xc6, 0x05, 0x10, 0, 0, 0, 5]), Some((0x7000_0017, 1, 7)));
        // mov [12345678h], eax (no base)
        assert_eq!(decoded(&[0x89, 0x04, 0x25, 0x78, 0x56, 0x34, 0x12]), Some((0x1234_5678, 4, 7)));
        // vmovaps [rsi+10h], xmm4; vmovaps [r12], xmm3; movups [rax], xmm9
        assert_eq!(decoded(&[0xc5, 0xf8, 0x29, 0x66, 0x10]), Some((0x60010, 16, 5)));
        assert_eq!(decoded(&[0xc4, 0xc1, 0x78, 0x29, 0x1c, 0x24]), Some((0xc0000, 16, 6)));
        assert_eq!(decoded(&[0x44, 0x0f, 0x11, 0x08]), Some((0, 16, 4)));
        // vmovss [rax], xmm0; movlps, movhps, vmovq, movd
        assert_eq!(decoded(&[0xc5, 0xfa, 0x11, 0x00]), Some((0, 4, 4)));
        assert_eq!(decoded(&[0x0f, 0x13, 0x00]), Some((0, 8, 3)));
        assert_eq!(decoded(&[0xc5, 0xf9, 0xd6, 0x00]), Some((0, 8, 4)));
        assert_eq!(decoded(&[0x66, 0x0f, 0x7e, 0x00]), Some((0, 4, 4)));
        // Not stores of these: a load, a register's, a string instruction, a
        // thread's own memory, a compare, adc.
        assert_eq!(decoded(&[0x48, 0x8b, 0x13]), None);
        assert_eq!(decoded(&[0x48, 0x89, 0xd3]), None);
        assert_eq!(decoded(&[0xf3, 0xa4]), None);
        assert_eq!(decoded(&[0x65, 0x48, 0x89, 0x13]), None);
        assert_eq!(decoded(&[0x83, 0x38, 1]), None);
        assert_eq!(decoded(&[0x11, 0x00]), None);
        // blend by a mask (vmaskmov is of another map), vmovss with a third
        // register.
        assert_eq!(decoded(&[0xc4, 0xe2, 0x79, 0x2e, 0x00]), None);
        // Locked operations and exchanges are not sampled.
        assert_eq!(decoded(&[0xf0, 0x41, 0x80, 0x89, 0x9e, 0, 0, 0, 1]), None);
        assert_eq!(decoded(&[0x48, 0x87, 0x13]), None);
    }

    #[test]
    fn candidates_compare_the_sample_without_executing() {
        let mut c = context();
        c.Rax = 0x1122_3344_5566_7788;
        c.R9 = 0x90000;
        let or = [0x41, 0x80, 0x89, 0x9e, 0, 0, 0, 1]; // or byte [r9+9eh], 1
        let sample = store(&or, &c).unwrap();
        assert!(sample.can_look(&or) && sample.same(&[3]));
        assert!(!sample.same(&[2]));

        let mov = [0x49, 0x89, 0x81, 0x9e, 0, 0, 0]; // mov [r9+9eh], rax
        let sample = store(&mov, &c).unwrap();
        assert!(sample.can_look(&mov) && sample.same(&c.Rax.to_le_bytes()));
        assert!(!sample.same(&[0; 8]));
    }
}
