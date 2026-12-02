//! Decode the title's ray-tracing structures and model a software walk.
//!
//! - [`bottom`] and [`top`] decode triangles and instances from title
//!   memory, retaining the node pointers.
//! - [`walk`] models the title's loop on the CPU and counts its turns,
//!   using [`crate::bvh::intersect`] for the same node tests as emitted DXIL.
//!
//!
//! # Formats
//!
//! Nodes are 64 bytes; a node pointer is the node's number from the
//! structure's first byte times 8 plus a kind ([`crate::bvh`]). Box and
//! triangle nodes are the instruction's (`bvh.rs`). What the title keeps in
//! the bytes the instruction does not read, as its walking programs read
//! them (f607780aa8e502d0 and f22a76fcb967ee59):
//!
//! - **header** (node 0), dwords: 0 the version (6, low half) and marks
//!   (high half: [`MARK_BOTTOM`], [`MARK_PACKED`]); 1 the size in nodes; 3 the
//!   number of elements; 4-9 the bounds; 12 the root's pointer; 13 the byte
//!   offset of the elements; 14 the byte offset of the parent table.
//! - **triangle node**: vertices 0-3 as three floats each from byte 0;
//!   dword 12: bit 0 the geometry's opaque flag, bit 7 "a second triangle
//!   follows" (the walk goes from triangle 0 to triangle 1 of the node),
//!   bits 31:8 the geometry index; dwords 13 and 14 the primitive index of
//!   triangle 0 and 1; dword 15 the instruction's vertex order bytes.
//! - **instance node** (128 bytes): dwords 0-11 the object-to-world matrix
//!   (three rows of four); 12 the id (24 bits) and the mask; 13 the
//!   contribution to the hit group index (24 bits) and the flags; 14 the
//!   bottom level's root pointer (bit 31: no rotation, bit 30: static; the
//!   low 30 bits all set: none); 15 the bottom level's address in 256-byte
//!   units; 16-18 the world-to-object move; 19-27 the world-to-object rows.
//!
//! A packed structure (as the title ships its static ones) is not decoded:
//! the title's own programs unpack it in place on the card first.

use std::collections::{HashMap, HashSet};

use crate::bvh::{self, NONE, Ray};

/// The header's version.
pub const VERSION: u32 = 6;
/// Header mark: a bottom level.
pub const MARK_BOTTOM: u32 = 0x8000;
/// Header mark: still packed.
pub const MARK_PACKED: u32 = 0x100;
/// Header dword 15: the nodes are scaled, moved, turned (which of 64 turns).
pub const SPACE_SCALED: u32 = 0x8000_0000;
pub const SPACE_MOVED: u32 = 0x4000_0000;
pub const SPACE_TURNED: u32 = 0x3F00_0000;
/// An instance's root pointer (30 bits) that names no bottom level.
pub const NO_ROOT: u32 = 0x3fff_ffff;
/// Instance flags, as the host's: no culling of this instance's triangles.
pub const FLAG_CULL_DISABLE: u8 = 1;
/// Instance flags: front faces run counter-clockwise.
pub const FLAG_FRONT_CCW: u8 = 2;
/// The page title memory is kept in.
pub const PAGE: u64 = 1 << 16;

/// Why a structure was not decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// No copy of the memory at this address.
    Unmapped(u64),
    /// No header of this format at this address.
    NoHeader(u64),
    /// The structure at this address is still packed.
    Packed(u64),
    /// A bottom level where a top level was asked for, or the other way.
    WrongLevel(u64),
    /// More nodes are reachable than the header says the structure has.
    Loop(u64),
}

/// Title memory by address.
pub trait Memory {
    /// `words.len()` dwords from `address` (a multiple of 4); `false` when
    /// any of them has no copy.
    fn read(&self, address: u64, words: &mut [u32]) -> bool;
}

/// One run of title memory.
#[derive(Debug, Clone, Copy)]
pub struct Span<'a> {
    pub base: u64,
    pub words: &'a [u32],
}

impl Memory for Span<'_> {
    fn read(&self, address: u64, words: &mut [u32]) -> bool {
        let Some(at) = address.checked_sub(self.base) else {
            return false;
        };
        let at = (at / 4) as usize;
        match self.words.get(at..at + words.len()) {
            Some(w) if address % 4 == 0 => {
                words.copy_from_slice(w);
                true
            }
            _ => false,
        }
    }
}

/// Pages of title memory, each wherever it is kept.
#[derive(Debug, Default, Clone)]
pub struct Pages {
    pages: HashMap<u64, Vec<u32>>,
}

impl Pages {
    /// Puts `words` at `address` (a multiple of 4), over what was there.
    pub fn write(&mut self, address: u64, words: &[u32]) {
        for (n, &w) in words.iter().enumerate() {
            let a = address + 4 * n as u64;
            let page = self.pages.entry(a / PAGE).or_insert_with(|| vec![0; (PAGE / 4) as usize]);
            page[(a % PAGE / 4) as usize] = w;
        }
    }

    /// The pages held, by number, in order.
    pub fn numbers(&self) -> Vec<u64> {
        let mut n: Vec<u64> = self.pages.keys().copied().collect();
        n.sort_unstable();
        n
    }

    /// The dwords of page `number`.
    pub fn page(&self, number: u64) -> Option<&[u32]> {
        self.pages.get(&number).map(Vec::as_slice)
    }
}

impl Memory for Pages {
    fn read(&self, address: u64, words: &mut [u32]) -> bool {
        if address % 4 != 0 {
            return false;
        }
        for (n, w) in words.iter_mut().enumerate() {
            let a = address + 4 * n as u64;
            match self.pages.get(&(a / PAGE)) {
                Some(page) => *w = page[(a % PAGE / 4) as usize],
                None => return false,
            }
        }
        true
    }
}

/// A dump a diagnostics build wrote (`VICTORY_MEMORY_DUMP`, `victory-gpu`
/// `memory.rs`): `pages.txt` and the arenas as the card held them; and, of
/// a structure the walking programs were given that lies in a title
/// buffer, that buffer's pages as title memory had them (`title.bin`, lines
/// `title <address> <offset>`; the stage-0 build writes them).
#[derive(Debug, Default)]
pub struct Dump {
    /// The pages, read whole.
    pub pages: Pages,
    /// The structures the walking programs were given (top levels).
    pub walked: Vec<u64>,
    /// The packed (static) structures the builder came to.
    pub packed: Vec<u64>,
    /// Pages `pages.txt` lists that no file holds.
    pub absent: u32,
}

impl Dump {
    /// Reads the dump in `folder`: every page its `pages.txt` lists.
    pub fn open(folder: &std::path::Path) -> std::io::Result<Self> {
        use std::io::{Read, Seek, SeekFrom};
        let text = std::fs::read_to_string(folder.join("pages.txt"))?;
        let mut dump = Dump::default();
        let hex = |s: &str| u64::from_str_radix(s.trim_start_matches("0x"), 16).ok();
        // (None: an arena that came after the copies were taken has no
        // file; its pages stay out.)
        let mut files: HashMap<u64, Option<std::fs::File>> = HashMap::new();
        let mut bytes = vec![0u8; PAGE as usize];
        for line in text.lines() {
            let w: Vec<&str> = line.split_whitespace().collect();
            match w[..] {
                ["walked", a] => dump.walked.extend(hex(a)),
                ["packed", a, ..] => dump.packed.extend(hex(a)),
                ["title", address, offset] => {
                    let (Some(address), Some(offset)) = (hex(address), hex(offset)) else { continue };
                    let Ok(mut file) = std::fs::File::open(folder.join("title.bin")) else { continue };
                    file.seek(SeekFrom::Start(offset))?;
                    if file.read_exact(&mut bytes).is_err() {
                        continue;
                    }
                    let words: Vec<u32> =
                        bytes.chunks_exact(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
                    // (An arena's page of the same address, if there is
                    // one, is the card's: it comes later in the file or
                    // came before, and is not written over.)
                    if dump.pages.page(address / PAGE).is_none() {
                        dump.pages.write(address / PAGE * PAGE, &words);
                    }
                }
                [address, arena, offset] if address.starts_with("0x") => {
                    let (Some(address), Ok(arena), Some(offset)) = (hex(address), arena.parse::<u64>(), hex(offset)) else {
                        continue;
                    };
                    let file = files
                        .entry(arena)
                        .or_insert_with(|| std::fs::File::open(folder.join(format!("arena-{arena}.bin"))).ok());
                    let Some(file) = file else {
                        dump.absent += 1;
                        continue;
                    };
                    file.seek(SeekFrom::Start(offset))?;
                    // (A page past the end of a shortened dump stays out.)
                    if file.read_exact(&mut bytes).is_err() {
                        dump.absent += 1;
                        continue;
                    }
                    let words: Vec<u32> =
                        bytes.chunks_exact(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
                    dump.pages.write(address / PAGE * PAGE, &words);
                }
                _ => {}
            }
        }
        Ok(dump)
    }
}

/// A structure's header.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Header {
    pub address: u64,
    pub marks: u32,
    /// Size in 64-byte nodes.
    pub nodes: u32,
    pub elements: u32,
    pub bounds: [f32; 6],
    /// The root's pointer.
    pub root: u32,
    /// Byte offset of the elements (triangle nodes, instance nodes).
    pub elements_at: u32,
    /// Byte offset of the parent table.
    pub parents_at: u32,
    /// The space the bottom level's boxes and vertices are stored in
    /// (dword 15): [`SPACE_SCALED`], [`SPACE_MOVED`], [`SPACE_TURNED`], and
    /// three scale exponents in the low 24 bits.
    pub space: u32,
}

impl Header {
    pub fn bottom(&self) -> bool {
        self.marks & MARK_BOTTOM != 0
    }

    /// Whether the nodes are in a space of the structure's own, not the
    /// object's (the title's builder may scale a bottom level by powers of
    /// two, move it by its bounds' centre and turn it, so that its boxes fit
    /// 16-bit floats). An instance's world-to-object matrix at byte 64
    /// leads into that space; its object-to-world matrix at byte 0 does not.
    pub fn own_space(&self) -> bool {
        self.space & (SPACE_SCALED | SPACE_MOVED | SPACE_TURNED) != 0
    }

    /// A stored vertex in object space: times the inverse scale, plus the
    /// centre, turned back (the order the title's own code undoes it in).
    pub fn to_object(&self, v: [f32; 3]) -> [f32; 3] {
        if !self.own_space() {
            return v;
        }
        let mut v = v;
        if self.space & SPACE_SCALED != 0 {
            // The inverse of 2^(e - 127) per axis, by its exponent byte.
            let packed = 0x00FE_FEFEu32.wrapping_sub(self.space & 0x00FF_FFFF);
            for (a, x) in v.iter_mut().enumerate() {
                *x *= f32::from_bits((packed >> (8 * a) & 0xFF) << 23);
            }
        }
        if self.space & SPACE_MOVED != 0 {
            for (a, x) in v.iter_mut().enumerate() {
                let (low, high) = (self.bounds[a], self.bounds[3 + a]);
                if low > 0.0 || high < 0.0 {
                    *x += (low + high) * 0.5;
                }
            }
        }
        let turn = (self.space & SPACE_TURNED) >> 24;
        if turn != 0 {
            // Three quarter-turn-in-four-steps angles, about x, y and z;
            // the matrix is z * y * x and its inverse the transpose.
            const COS: [f32; 5] = [1.0, 0.923_879_53, 0.707_106_78, 0.382_683_43, 0.0];
            let (x, y, z) = ((turn & 3) as usize, (turn >> 2 & 3) as usize, (turn >> 4 & 3) as usize);
            let mx = [[1.0, 0.0, 0.0], [0.0, COS[x], COS[4 - x]], [0.0, -COS[4 - x], COS[x]]];
            let my = [[COS[y], 0.0, -COS[4 - y]], [0.0, 1.0, 0.0], [COS[4 - y], 0.0, COS[y]]];
            let mz = [[COS[z], COS[4 - z], 0.0], [-COS[4 - z], COS[z], 0.0], [0.0, 0.0, 1.0]];
            let mul = |a: [[f32; 3]; 3], b: [[f32; 3]; 3]| -> [[f32; 3]; 3] {
                std::array::from_fn(|i| std::array::from_fn(|j| a[i][0] * b[0][j] + a[i][1] * b[1][j] + a[i][2] * b[2][j]))
            };
            let m = mul(mz, mul(my, mx));
            v = std::array::from_fn(|i| m[0][i] * v[0] + m[1][i] * v[1] + m[2][i] * v[2]);
        }
        v
    }
}

/// The header of the structure at `address`.
pub fn header(mem: &impl Memory, address: u64) -> Result<Header, Error> {
    let mut w = [0u32; 16];
    if !mem.read(address, &mut w) {
        return Err(Error::Unmapped(address));
    }
    let marks = w[0] >> 16;
    // (The size the layer takes for one: `victory-gpu` `memory.rs`.)
    if w[0] & 0xffff != VERSION || w[1] == 0 || w[1] >= 1 << 21 {
        return Err(Error::NoHeader(address));
    }
    if marks & MARK_PACKED != 0 {
        return Err(Error::Packed(address));
    }
    Ok(Header {
        address,
        marks,
        nodes: w[1],
        elements: w[3],
        bounds: std::array::from_fn(|k| f32::from_bits(w[4 + k])),
        root: w[12],
        elements_at: w[13],
        parents_at: w[14],
        space: w[15],
    })
}

/// A triangle of a bottom level.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Triangle {
    /// The vertices in the order the node test takes them: the one neither
    /// barycentric weighs, then I's, then J's ([`bvh::triangle_vertices`]).
    /// In OBJECT space ([`Header::to_object`]): what a host structure is
    /// built of, under an instance's object-to-world matrix. The node holds
    /// them in the structure's own space where it has one.
    pub vertices: [[f32; 3]; 3],
    /// The address of the triangle's node.
    pub node: u64,
    /// The triangle's pointer in its structure: the node's number times 8
    /// plus the triangle's slot in the node (0 or 1).
    pub pointer: u32,
    pub opaque: bool,
    pub geometry: u32,
    pub primitive: u32,
}

/// A bottom level decoded.
#[derive(Debug, Clone, PartialEq)]
pub struct Bottom {
    pub header: Header,
    /// The triangles, in the order the walk from the root finds them.
    pub triangles: Vec<Triangle>,
    /// Box nodes of 64 and of 128 bytes, and nodes of other kinds
    /// (procedural primitives: not decoded).
    pub boxes: [u32; 2],
    pub others: u32,
    /// Whether the triangle nodes are one run of nodes.
    pub one_run: bool,
    /// The lowest triangle node's number and how many triangle nodes there
    /// are. (A pass on the card could write a host bottom level's vertices
    /// without a walk from the root if they are the header's elements: one
    /// run from its elements offset. The dump test counts for how many.)
    pub leaves: (u32, u32),
}

/// An instance of a top level.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Instance {
    /// Object to world, three rows of four: a host instance's transform.
    pub matrix: [f32; 12],
    pub id: u32,
    pub mask: u8,
    pub contribution: u32,
    pub flags: u8,
    /// The bottom level's address (0 with no root).
    pub bottom: u64,
    /// The bottom level's root pointer, or [`NO_ROOT`].
    pub root: u32,
    /// The address of the instance's node.
    pub node: u64,
    /// The instance's pointer in its structure (kind 6).
    pub pointer: u32,
    /// World to object as the title's programs apply it: the move, and the
    /// rows (none: the identity's).
    pub to_object: ([f32; 3], Option<[f32; 9]>),
}

/// A top level decoded.
#[derive(Debug, Clone, PartialEq)]
pub struct Top {
    pub header: Header,
    /// The instances, in the order the walk from the root finds them.
    pub instances: Vec<Instance>,
    pub boxes: [u32; 2],
    pub others: u32,
}

fn node(mem: &impl Memory, base: u64, pointer: u32, words: &mut [u32]) -> Result<(), Error> {
    let at = base + u64::from(pointer >> 3) * 64;
    if mem.read(at, words) { Ok(()) } else { Err(Error::Unmapped(at)) }
}

/// Every node reachable from the root of the structure `h`: `leaf` for each
/// pointer that is not a box's, in the order found.
fn reach(mem: &impl Memory, h: &Header, mut leaf: impl FnMut(u32) -> Result<(), Error>) -> Result<[u32; 2], Error> {
    let mut boxes = [0u32; 2];
    let mut seen = HashSet::new();
    let mut stack = vec![h.root & NO_ROOT];
    while let Some(p) = stack.pop() {
        if p == NO_ROOT || !seen.insert(p) {
            continue;
        }
        if seen.len() as u64 > 4 * u64::from(h.nodes) + 4 {
            return Err(Error::Loop(h.address));
        }
        match p & 7 {
            kind @ (4 | 5) => {
                let mut w = [0u32; 4];
                node(mem, h.address, p, &mut w)?;
                boxes[(kind - 4) as usize] += 1;
                // In child order: the last pushed is walked first.
                stack.extend(w.iter().rev().filter(|&&c| c != NONE).map(|&c| c & NO_ROOT));
            }
            _ => leaf(p)?,
        }
    }
    Ok(boxes)
}

/// The bottom level at `address`: its triangles.
pub fn bottom(mem: &impl Memory, address: u64) -> Result<Bottom, Error> {
    let h = header(mem, address)?;
    if !h.bottom() {
        return Err(Error::WrongLevel(address));
    }
    let mut triangles = Vec::new();
    let mut others = 0;
    let mut nodes = Vec::new();
    let mut done = HashSet::new();
    let boxes = reach(mem, &h, |p| {
        if p & 7 > 3 {
            others += 1;
            return Ok(());
        }
        let mut w = [0u32; 28];
        node(mem, address, p, &mut w[..16])?;
        // The walk tests the triangle the pointer names and, from triangle
        // 0, the node's second one where the node says there is one.
        let pair = w[12] & 0x80 != 0;
        let slots = if p & 7 == 0 && pair { 0..2 } else { p & 7..(p & 7) + 1 };
        for slot in slots {
            let pointer = p & !7 | slot;
            if !done.insert(pointer) {
                continue;
            }
            triangles.push(Triangle {
                vertices: bvh::triangle_vertices(&w, slot).map(|v| h.to_object(v)),
                node: address + u64::from(p >> 3) * 64,
                pointer,
                opaque: w[12] & 1 != 0,
                geometry: w[12] >> 8,
                primitive: w[(13 + slot.min(1)) as usize],
            });
        }
        nodes.push(p >> 3);
        Ok(())
    })?;
    nodes.sort_unstable();
    nodes.dedup();
    let one_run = match (nodes.first(), nodes.last()) {
        (Some(&first), Some(&last)) => (last - first) as usize + 1 == nodes.len(),
        _ => true,
    };
    let leaves = (nodes.first().copied().unwrap_or(0), nodes.len() as u32);
    Ok(Bottom { header: h, triangles, boxes, others, one_run, leaves })
}

/// The top level at `address`: its instances.
pub fn top(mem: &impl Memory, address: u64) -> Result<Top, Error> {
    let h = header(mem, address)?;
    if h.bottom() {
        return Err(Error::WrongLevel(address));
    }
    let mut instances = Vec::new();
    let mut others = 0;
    let boxes = reach(mem, &h, |p| {
        if p & 7 != 6 {
            others += 1;
            return Ok(());
        }
        let mut w = [0u32; 28];
        node(mem, address, p, &mut w)?;
        let f = |k: usize| f32::from_bits(w[k]);
        let root = w[14] & NO_ROOT;
        instances.push(Instance {
            matrix: std::array::from_fn(f),
            id: w[12] & 0xff_ffff,
            mask: (w[12] >> 24) as u8,
            contribution: w[13] & 0xff_ffff,
            flags: (w[13] >> 24) as u8,
            bottom: if root == NO_ROOT { 0 } else { u64::from(w[15]) << 8 },
            root,
            node: address + u64::from(p >> 3) * 64,
            pointer: p,
            to_object: ([f(16), f(17), f(18)], (w[14] >> 31 == 0).then(|| std::array::from_fn(|k| f(19 + k)))),
        });
        Ok(())
    })?;
    Ok(Top { header: h, instances, boxes, others })
}

/// What a walking program asks of a trace, beside the ray.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rules {
    /// An instance is entered when its mask has one of these bits.
    pub mask: u8,
    /// 0: both faces count. -1: front faces are left out, +1: back faces
    /// (as the ray's flags say; an instance's flags turn it round or off).
    pub cull: i32,
    /// The walk ends at the first triangle it accepts (shadow rays).
    pub first_hit: bool,
}

/// The node tests of one walk, by the kind of the node.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Turns {
    pub boxes16: u32,
    pub boxes32: u32,
    pub triangles: u32,
    pub instances: u32,
    /// The most entries the walk's stack held (the title's has 16).
    pub deepest: u32,
}

impl Turns {
    /// The turns of the title's loop: it tests one node a turn.
    pub fn total(&self) -> u32 {
        self.boxes16 + self.boxes32 + self.triangles + self.instances
    }
}

/// The triangle a walk ended with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hit {
    pub t: f32,
    /// The barycentric weights of the triangle's second and third vertex.
    pub i: f32,
    pub j: f32,
    pub front: bool,
    /// The instance's pointer in the top level.
    pub instance: u32,
    /// The bottom level's address and the triangle's pointer in it.
    pub bottom: u64,
    pub triangle: u32,
}

/// The node test as the console does it ([`bvh::intersect`]).
fn test_node(mem: &impl Memory, base: u64, pointer: u32, ray: &Ray) -> Result<[u32; 4], Error> {
    let mut w = [0u32; 28];
    let n = match pointer & 7 {
        5 => 28,
        _ => 16,
    };
    node(mem, base, pointer, &mut w[..n])?;
    Ok(bvh::intersect(&w, pointer & 7, ray, true))
}

/// The walk of a title program over the top level at `top`: its loop, turn
/// by turn, as f607780aa8e502d0 has it (the other programs of the 64-bit
/// form run the same template with more code per accepted triangle).
///
/// A turn tests one node. A box node's children that were hit are taken
/// triangles first, then boxes and instances, each group nearest first; the
/// first is the next node, the others wait on a stack. An instance whose
/// mask passes moves the ray into its space and goes to its bottom level's
/// root; the pop that takes a waiting node of the top level again brings
/// the world's ray back. A triangle is accepted when its distance is not
/// negative, under the ray's extent, and its face is not culled; then the
/// extent is its distance.
///
/// Not modelled: the title's stack is a ring of 16 entries a lane and goes
/// on by parent pointers when it overflows ([`Turns::deepest`] says whether
/// a walk came there), and its cap on turns.
pub fn walk(mem: &impl Memory, top: u64, ray: &Ray, rules: Rules) -> Result<(Option<Hit>, Turns), Error> {
    let h = header(mem, top)?;
    let world = (ray.origin, ray.direction);
    let (mut origin, mut direction) = world;
    let mut extent = ray.extent;
    let mut base = top;
    let mut next = h.root as i32;
    let mut pending = [NONE; 3];
    let mut stack: Vec<u32> = Vec::new();
    // The stack's depth when the instance was entered.
    let mut entered: Option<usize> = None;
    let (mut instance, mut cull) = (0u32, 0i32);
    let (mut hit, mut turns) = (None, Turns::default());
    loop {
        if next < 1 {
            let depth = stack.len();
            let Some(p) = stack.pop() else { break };
            if entered == Some(depth) {
                (base, origin, direction, entered, instance) = (top, world.0, world.1, None, 0);
            }
            next = p as i32;
        }
        let p = next as u32;
        let kind = p & 7;
        let here = Ray { extent, origin, direction, inverse: direction.map(|d| 1.0 / d) };
        let r = test_node(mem, base, p, &here)?;
        match kind {
            4 => turns.boxes16 += 1,
            5 => turns.boxes32 += 1,
            6 | 7 => turns.instances += 1,
            _ => turns.triangles += 1,
        }
        // What the node keeps past the instruction's bytes.
        let mut w = [0u32; 4];
        if kind & 6 != 4 {
            let at = base + u64::from(p >> 3) * 64 + 48;
            if !mem.read(at, &mut w) {
                return Err(Error::Unmapped(at));
            }
            if kind == 6 {
                (origin, direction, instance) = (world.0, world.1, p);
            }
        }
        // The children of the box before that wait: farthest first.
        pending.sort_unstable();
        for &c in pending.iter().rev().filter(|&&c| c != NONE) {
            stack.push(c & 0x1fff_ffff);
        }
        turns.deepest = turns.deepest.max(stack.len() as u32);
        pending = [NONE; 3];
        match kind {
            6 if (w[0] >> 24) as u8 & rules.mask != 0 => {
                entered = Some(stack.len());
                let at = top + u64::from(p >> 3) * 64 + 64;
                let mut m = [0u32; 12];
                if !mem.read(at, &mut m) {
                    return Err(Error::Unmapped(at));
                }
                let m = m.map(f32::from_bits);
                if w[2] >> 31 == 0 {
                    // Rows at dwords 3-11, as the title's code sums them.
                    let turn = |v: [f32; 3]| -> [f32; 3] {
                        std::array::from_fn(|a| m[3 + 3 * a] * v[0] + m[4 + 3 * a] * v[1] + m[5 + 3 * a] * v[2])
                    };
                    (origin, direction) = (turn(world.0), turn(world.1));
                }
                origin = std::array::from_fn(|a| origin[a] + m[a]);
                let flags = (w[1] >> 24) as u8;
                cull = rules.cull
                    * match (flags & FLAG_CULL_DISABLE != 0, flags & FLAG_FRONT_CCW != 0) {
                        (true, _) => 0,
                        (false, false) => 1,
                        (false, true) => -1,
                    };
                let root = w[2] & NO_ROOT;
                next = if root == NO_ROOT { -1 } else { root as i32 };
                base = u64::from(w[3]) << 8;
            }
            6 | 7 => next = -1,
            0..=3 => {
                next = if kind == 0 && w[0] & 0x80 != 0 { (p | 1) as i32 } else { -1 };
                let [numerator, denominator, i, j] = r.map(f32::from_bits);
                let scale = 1.0 / denominator;
                let t = scale * numerator;
                // The sign of the denominator's upper half: the face.
                let face = i32::from((denominator.to_bits() >> 16) as i16);
                if !(t < 0.0 || face.signum() * cull < 0 || t >= extent) {
                    extent = t;
                    hit = Some(Hit {
                        t,
                        i: scale * i,
                        j: scale * j,
                        front: denominator > 0.0,
                        instance,
                        bottom: base,
                        triangle: p,
                    });
                    if rules.first_hit {
                        break;
                    }
                }
            }
            _ => {
                // Triangles before boxes and instances, each in the order
                // the instruction gave them.
                let mut keys: [u32; 4] = std::array::from_fn(|n| match r[n] {
                    NONE => NONE,
                    c => c & 0x1fff_ffff | (c & 4) << 29 | (n as u32) << 29,
                });
                keys.sort_unstable();
                next = if keys[0] == NONE { -1 } else { (keys[0] & 0x1fff_ffff) as i32 };
                pending = [keys[1], keys[2], keys[3]];
            }
        }
    }
    Ok((hit, turns))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::bvh::tests as nodes;

    /// The 16-bit float nearest to `x` that is not below it (`up`) or not
    /// above it.
    pub(crate) fn half(x: f32, up: bool) -> u16 {
        if x.is_nan() {
            return 0x7e00;
        }
        // The halves of one sign in order of size: 0 .. 0x7c00 (infinity).
        let negative = x.is_sign_negative();
        let size = x.abs();
        let (mut low, mut high) = (0u16, 0x7c00u16);
        // The largest half not above `size`.
        while low < high {
            let mid = (low + high).div_ceil(2);
            if bvh::half_to_f32(mid) <= size {
                low = mid;
            } else {
                high = mid - 1;
            }
        }
        // Away from zero when the direction asks for a larger size.
        let exact = bvh::half_to_f32(low) == size;
        let bits = if !exact && up != negative { low + 1 } else { low };
        bits | u16::from(negative) << 15
    }

    #[test]
    fn halves_round_outward() {
        for x in [0.1f32, -0.1, 1.0, -2.5, 1000.3, -1000.3, 1e-6, 70000.0, 0.0] {
            let (up, down) = (bvh::half_to_f32(half(x, true)), bvh::half_to_f32(half(x, false)));
            assert!(down <= x && x <= up, "{x}: {down} {up}");
            assert_eq!(half(x, true), nodes::f32_to_half(x, true), "{x} up");
            assert_eq!(half(x, false), nodes::f32_to_half(x, false), "{x} down");
        }
    }

    /// A box with nothing in it, as the title's builder leaves an unused
    /// child's.
    const EMPTY: [f32; 6] =
        [f32::INFINITY, f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];

    fn around(boxes: &[[f32; 6]]) -> [f32; 6] {
        let mut all = EMPTY;
        for b in boxes {
            for a in 0..3 {
                all[a] = all[a].min(b[a]);
                all[3 + a] = all[3 + a].max(b[3 + a]);
            }
        }
        all
    }

    /// A 16-bit box node holding `boxes` rounded outward
    /// ([`nodes::box16`], without its search through every half).
    fn box16(children: [u32; 4], boxes: [[f32; 6]; 4]) -> [u32; 28] {
        let mut w = [0u32; 28];
        w[..4].copy_from_slice(&children);
        for (b, bx) in boxes.iter().enumerate() {
            for (k, x) in bx.iter().enumerate() {
                let n = 6 * b + k;
                w[4 + n / 2] |= u32::from(half(*x, k >= 3)) << (16 * (n % 2));
            }
        }
        w
    }

    /// A tree of box nodes over `leaves` (a pointer and its bounds each):
    /// the nodes' dwords from node `first` on and the root's pointer. Box
    /// nodes take 16-bit bounds where `narrow` says so of their number.
    fn tree(leaves: &[(u32, [f32; 6])], first: u32, narrow: &dyn Fn(u32) -> bool) -> (Vec<u32>, u32) {
        fn build(
            items: &mut [(u32, [f32; 6])],
            words: &mut Vec<u32>,
            first: u32,
            narrow: &dyn Fn(u32) -> bool,
        ) -> (u32, [f32; 6]) {
            let number = first + (words.len() / 16) as u32;
            let half = narrow(number);
            let at = words.len();
            words.resize(at + if half { 16 } else { 32 }, 0);
            let mut children = [NONE; 4];
            let mut boxes = [EMPTY; 4];
            if items.len() <= 4 {
                for (n, item) in items.iter().enumerate() {
                    (children[n], boxes[n]) = *item;
                }
            } else {
                // Four runs along the longest axis.
                let all = around(&items.iter().map(|i| i.1).collect::<Vec<_>>());
                let axis = (0..3).max_by(|&a, &b| (all[3 + a] - all[a]).total_cmp(&(all[3 + b] - all[b]))).unwrap();
                items.sort_by(|a, b| (a.1[axis] + a.1[3 + axis]).total_cmp(&(b.1[axis] + b.1[3 + axis])));
                let run = items.len().div_ceil(4);
                for (n, part) in items.chunks_mut(run).enumerate() {
                    (children[n], boxes[n]) = match part {
                        [one] => *one,
                        _ => build(part, words, first, narrow),
                    };
                }
            }
            let node = if half { box16(children, boxes) } else { nodes::box32(children, boxes) };
            let dwords = if half { 16 } else { 28 };
            words[at..at + dwords].copy_from_slice(&node[..dwords]);
            // What the node holds, as the node test will read it.
            let held = if half { bvh::boxes16(&node) } else { boxes };
            let live: Vec<[f32; 6]> = (0..4).filter(|&n| children[n] != NONE).map(|n| held[n]).collect();
            (number << 3 | if half { 4 } else { 5 }, around(&live))
        }
        let mut words = Vec::new();
        let mut items = leaves.to_vec();
        let (root, _) = build(&mut items, &mut words, first, narrow);
        (words, root)
    }

    fn header_words(marks: u32, nodes: u32, elements: u32, bounds: [f32; 6], root: u32, elements_at: u32) -> [u32; 16] {
        let mut w = [0u32; 16];
        w[0] = VERSION | marks << 16;
        w[1] = nodes;
        w[3] = elements;
        for k in 0..6 {
            w[4 + k] = bounds[k].to_bits();
        }
        (w[10], w[12], w[13]) = (64, root, elements_at);
        w
    }

    /// What a made-up bottom level is made of: a triangle, or two that
    /// share an edge (a, b, c) and (b, d, c), with the geometry's index and
    /// opaque flag.
    #[derive(Debug, Clone, Copy)]
    pub(crate) struct Piece {
        pub a: [f32; 3],
        pub b: [f32; 3],
        pub c: [f32; 3],
        pub d: Option<[f32; 3]>,
        pub geometry: u32,
        pub opaque: bool,
    }

    /// A bottom level of `pieces` in the title's format: the header, the
    /// box nodes, the triangle nodes in one run. `turn`: the vertices are
    /// stored in another order by the piece's number, and the vertex order
    /// bytes say so, as the title's builder does.
    pub(crate) fn bottom_words(pieces: &[Piece], turn: bool) -> Vec<u32> {
        // The triangle nodes come after the boxes: build the tree over
        // placeholders first to know how many nodes the boxes take.
        let bounds: Vec<[f32; 6]> = pieces
            .iter()
            .map(|p| {
                let mut b = EMPTY;
                for v in [Some(p.a), Some(p.b), Some(p.c), p.d].into_iter().flatten() {
                    for a in 0..3 {
                        b[a] = b[a].min(v[a]);
                        b[3 + a] = b[3 + a].max(v[a]);
                    }
                }
                b
            })
            .collect();
        let narrow = |n: u32| n % 3 != 0;
        let count = |first_leaf: u32| {
            let leaves: Vec<_> = bounds.iter().enumerate().map(|(n, b)| ((first_leaf + n as u32) << 3, *b)).collect();
            tree(&leaves, 1, &narrow)
        };
        let boxes = (count(0).0.len() / 16) as u32;
        let first_leaf = 1 + boxes;
        let (box_words, root) = count(first_leaf);
        assert_eq!(box_words.len() / 16, boxes as usize);
        let total = first_leaf + pieces.len() as u32;
        let mut words = header_words(MARK_BOTTOM | 2, total, pieces.len() as u32, around(&bounds), root, first_leaf * 64).to_vec();
        words.extend(box_words);
        let mut primitive = 0;
        for (n, p) in pieces.iter().enumerate() {
            // Triangle 0 is the node's vertices 0, 1, 2 and triangle 1 its
            // vertices 1, 3, 2. Which of a triangle's three the weights I
            // and J belong to is the order byte's to say: the input
            // triangle's second and third vertex, wherever they are stored.
            let orders = [(1u32, 2u32), (2, 0), (0, 1), (2, 1), (0, 2), (1, 0)];
            // (A pair shares the node's vertices 1 and 2: b and c, either
            // way round.)
            let (i, j) = match (turn, p.d) {
                (false, _) => orders[0],
                (true, None) => orders[n % 6],
                (true, Some(_)) => orders[3 * (n % 2)],
            };
            let mut stored = [[0f32; 3]; 4];
            stored[(3 - i - j) as usize] = p.a;
            stored[i as usize] = p.b;
            stored[j as usize] = p.c;
            let mut id = i | j << 2;
            if let Some(d) = p.d {
                stored[3] = d;
                // Triangle 1 = stored (1, 3, 2), to be (b, d, c): its own
                // vertices 0 and 2 are b and c, or c and b.
                id |= if i == 1 { 1 | 2 << 2 } else { 1 } << 8;
            }
            let mut w = nodes::triangles(&stored, id);
            w[12] = u32::from(p.opaque) | if p.d.is_some() { 0x80 } else { 0 } | p.geometry << 8;
            w[13] = primitive;
            w[14] = primitive + 1;
            primitive += 1 + u32::from(p.d.is_some());
            words.extend(&w[..16]);
        }
        words
    }

    /// An instance of a made-up top level.
    #[derive(Debug, Clone, Copy)]
    pub(crate) struct Placed {
        /// Object to world: three rows of four.
        pub matrix: [f32; 12],
        pub id: u32,
        pub mask: u8,
        pub contribution: u32,
        pub flags: u8,
        /// The bottom level's address, its root and its bounds; none: an
        /// instance of nothing.
        pub bottom: Option<(u64, u32, [f32; 6])>,
    }

    /// The inverse of a 3x4 matrix: the move and the rows.
    pub(crate) fn inverse(m: &[f32; 12]) -> ([f32; 3], [f32; 9]) {
        let a = |r: usize, c: usize| f64::from(m[4 * r + c]);
        let cofactor = |r: usize, c: usize| {
            let (r1, r2, c1, c2) = ((r + 1) % 3, (r + 2) % 3, (c + 1) % 3, (c + 2) % 3);
            a(r1, c1) * a(r2, c2) - a(r1, c2) * a(r2, c1)
        };
        let det = a(0, 0) * cofactor(0, 0) + a(0, 1) * cofactor(0, 1) + a(0, 2) * cofactor(0, 2);
        let mut rows = [0f32; 9];
        let mut shift = [0f32; 3];
        for r in 0..3 {
            let mut t = 0.0;
            for c in 0..3 {
                let x = cofactor(c, r) / det;
                rows[3 * r + c] = x as f32;
                t -= x * a(c, 3);
            }
            shift[r] = t as f32;
        }
        (shift, rows)
    }

    /// A top level of `placed` in the title's format: the header, the box
    /// nodes, the instance nodes (two nodes each) in one run.
    pub(crate) fn top_words(placed: &[Placed]) -> Vec<u32> {
        let bounds: Vec<[f32; 6]> = placed
            .iter()
            .map(|p| {
                let Some((_, _, b)) = p.bottom else { return [0.0; 6] };
                let mut world = EMPTY;
                for corner in 0..8 {
                    let v: [f32; 3] = std::array::from_fn(|a| b[if corner >> a & 1 != 0 { 3 + a } else { a }]);
                    for r in 0..3 {
                        let x = p.matrix[4 * r] * v[0] + p.matrix[4 * r + 1] * v[1] + p.matrix[4 * r + 2] * v[2] + p.matrix[4 * r + 3];
                        world[r] = world[r].min(x);
                        world[3 + r] = world[3 + r].max(x);
                    }
                }
                // Room for the rounding of the walk's own matrix.
                std::array::from_fn(|k| world[k] + if k < 3 { -1.0 } else { 1.0 } * (1e-3 + 1e-4 * world[k].abs()))
            })
            .collect();
        let narrow = |n: u32| n % 2 == 0;
        let count = |first_leaf: u32| {
            let leaves: Vec<_> =
                bounds.iter().enumerate().map(|(n, b)| ((first_leaf + 2 * n as u32) << 3 | 6, *b)).collect();
            tree(&leaves, 1, &narrow)
        };
        let boxes = (count(0).0.len() / 16) as u32;
        let first_leaf = 1 + boxes;
        let (box_words, root) = count(first_leaf);
        let total = first_leaf + 2 * placed.len() as u32;
        let mut words = header_words(2, total, placed.len() as u32, around(&bounds), root, first_leaf * 64).to_vec();
        words.extend(box_words);
        for p in placed {
            let mut w = [0u32; 32];
            for k in 0..12 {
                w[k] = p.matrix[k].to_bits();
            }
            w[12] = p.id | u32::from(p.mask) << 24;
            w[13] = p.contribution | u32::from(p.flags) << 24;
            (w[14], w[15]) = match p.bottom {
                Some((address, root, _)) => (root, (address >> 8) as u32),
                None => (NO_ROOT, 0),
            };
            let (shift, rows) = inverse(&p.matrix);
            for a in 0..3 {
                w[16 + a] = shift[a].to_bits();
            }
            for k in 0..9 {
                w[19 + k] = rows[k].to_bits();
            }
            w[28] = 0x1234;
            words.extend(w);
        }
        words
    }

    /// A small generator of repeatable numbers.
    pub(crate) struct Numbers(pub u64);

    impl Numbers {
        pub(crate) fn next(&mut self) -> u32 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (self.0 >> 33) as u32
        }

        /// A float in -1..1.
        pub(crate) fn unit(&mut self) -> f32 {
            (self.next() % 16385) as f32 / 8192.0 - 1.0
        }

        pub(crate) fn vector(&mut self, scale: f32) -> [f32; 3] {
            [self.unit() * scale, self.unit() * scale, self.unit() * scale]
        }
    }

    /// A made-up scene in title memory: three bottom levels (a ground of
    /// paired triangles with bumps, a closed ball of single triangles, a box
    /// of pairs) and a top level of `instances` instances of them, turned,
    /// scaled and moved; some with a mask no walk enters, some with their
    /// culling off or their front faces turned, one of nothing.
    pub(crate) struct Scene {
        pub memory: Pages,
        pub top: u64,
        pub bottoms: Vec<u64>,
        /// The world's bounds.
        pub bounds: [f32; 6],
    }

    pub(crate) fn scene(seed: u64, instances: usize, at: u64) -> Scene {
        let mut g = Numbers(seed);
        let mut memory = Pages::default();
        // A ground: 12 x 12 cells of two triangles each.
        let mut ground = Vec::new();
        let height: Vec<f32> = (0..13 * 13).map(|_| g.unit() * 0.4).collect();
        let corner = |x: usize, z: usize| [x as f32 - 6.0, height[13 * z + x], z as f32 - 6.0];
        for z in 0..12 {
            for x in 0..12 {
                ground.push(Piece {
                    a: corner(x, z),
                    b: corner(x, z + 1),
                    c: corner(x + 1, z),
                    d: Some(corner(x + 1, z + 1)),
                    geometry: 0,
                    opaque: (x + z) % 5 != 0,
                });
            }
        }
        // A ball: 8 x 12 faces, each split in two single triangles.
        let mut ball = Vec::new();
        let on = |u: usize, v: usize| {
            let (a, b) = (v as f32 / 8.0 * std::f32::consts::PI, u as f32 / 12.0 * std::f32::consts::TAU);
            [a.sin() * b.cos() * 2.0, a.cos() * 2.0, a.sin() * b.sin() * 2.0]
        };
        for v in 0..8 {
            for u in 0..12 {
                let (p, q, r, s) = (on(u, v), on(u + 1, v), on(u, v + 1), on(u + 1, v + 1));
                if v > 0 {
                    ball.push(Piece { a: p, b: q, c: r, d: None, geometry: 1, opaque: true });
                }
                if v < 7 {
                    ball.push(Piece { a: q, b: s, c: r, d: None, geometry: 2, opaque: u % 2 == 0 });
                }
            }
        }
        // A box: six faces of a pair each.
        let mut cube = Vec::new();
        for axis in 0..3 {
            for side in [-1.0f32, 1.0] {
                let at = |u: f32, v: f32| {
                    let mut p = [0f32; 3];
                    p[axis] = side;
                    p[(axis + 1) % 3] = u * side;
                    p[(axis + 2) % 3] = v;
                    p
                };
                cube.push(Piece {
                    a: at(-1.0, -1.0),
                    b: at(-1.0, 1.0),
                    c: at(1.0, -1.0),
                    d: Some(at(1.0, 1.0)),
                    geometry: 3,
                    opaque: true,
                });
            }
        }
        let mut bottoms = Vec::new();
        let mut made = Vec::new();
        for (n, pieces) in [ground, ball, cube].iter().enumerate() {
            let address = at + 0x10_0000 * (n as u64 + 1);
            let words = bottom_words(pieces, true);
            let h = header(&Span { base: address, words: &words }, address).expect("a header");
            memory.write(address, &words);
            bottoms.push(address);
            made.push((address, h.root, h.bounds));
        }
        let mut placed = Vec::new();
        for n in 0..instances {
            let which = if n == 0 { 0 } else { g.next() as usize % 3 };
            // A turn about a random axis, a scale, a move.
            let axis = {
                let v = g.vector(1.0);
                let size = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-3);
                v.map(|x| x / size)
            };
            let angle = if n == 0 { 0.0 } else { g.unit() * 3.0 };
            let scale = if n == 0 { 4.0 } else { 0.5 + (g.unit() + 1.0) };
            let shift = if n == 0 { [0.0, -3.0, 0.0] } else { g.vector(20.0) };
            let (s, c) = angle.sin_cos();
            let mut matrix = [0f32; 12];
            for r in 0..3 {
                for col in 0..3 {
                    let cross = [[0.0, -axis[2], axis[1]], [axis[2], 0.0, -axis[0]], [-axis[1], axis[0], 0.0]][r][col];
                    let turn = c * f32::from(u8::from(r == col)) + s * cross + (1.0 - c) * axis[r] * axis[col];
                    matrix[4 * r + col] = turn * scale;
                }
                matrix[4 * r + 3] = shift[r];
            }
            placed.push(Placed {
                matrix,
                id: n as u32,
                mask: match n % 7 {
                    3 => 0x01,
                    5 => 0x80,
                    _ => 0xff,
                },
                contribution: 3 * n as u32,
                flags: match n % 5 {
                    1 => FLAG_CULL_DISABLE,
                    2 => FLAG_FRONT_CCW,
                    _ => 0,
                },
                bottom: (n % 11 != 10).then(|| made[which]),
            });
        }
        let words = top_words(&placed);
        memory.write(at, &words);
        let h = header(&memory, at).expect("a header");
        Scene { memory, top: at, bottoms, bounds: h.bounds }
    }

    /// A ray for the scene: from a random place towards a random point of
    /// the world's bounds.
    pub(crate) fn ray(g: &mut Numbers, bounds: &[f32; 6], extent: f32) -> Ray {
        let inside = |g: &mut Numbers, grow: f32| -> [f32; 3] {
            std::array::from_fn(|a| {
                let (mid, half) = ((bounds[a] + bounds[3 + a]) / 2.0, (bounds[3 + a] - bounds[a]) / 2.0);
                mid + g.unit() * half * grow
            })
        };
        let (from, to) = (inside(g, 1.2), inside(g, 0.9));
        let d: [f32; 3] = std::array::from_fn(|a| to[a] - from[a]);
        let size = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt().max(1e-3);
        Ray::new(from, d.map(|x| x / size), extent)
    }

    const SHADOW: Rules = Rules { mask: 0x40, cull: 0, first_hit: true };
    const NEAREST: Rules = Rules { mask: 0xda, cull: 1, first_hit: false };

    #[test]
    fn a_bottom_level_decodes_to_the_triangles_it_was_made_of() {
        let a = [0.0, 0.0, 0.0];
        let pieces = [
            Piece { a, b: [0.0, 1.0, 0.0], c: [1.0, 0.0, 0.0], d: Some([1.0, 1.0, 0.0]), geometry: 5, opaque: true },
            Piece { a: [2.0, 0.0, 1.0], b: [2.0, 1.0, 1.0], c: [3.0, 0.0, 1.0], d: None, geometry: 6, opaque: false },
            Piece { a: [4.0, 0.0, 2.0], b: [4.0, 1.0, 2.0], c: [5.0, 0.0, 2.0], d: None, geometry: 7, opaque: true },
        ];
        for turn in [false, true] {
            let words = bottom_words(&pieces, turn);
            let base = 0xD_0001_0000u64;
            let mem = Span { base, words: &words };
            let b = bottom(&mem, base).expect("decodes");
            assert_eq!(b.triangles.len(), 4);
            assert!(b.one_run);
            assert_eq!(b.header.elements, 3);
            // In the order the input gave them, whatever order the node
            // stores them in: first vertex, then I's, then J's.
            let mut found: Vec<&Triangle> = b.triangles.iter().collect();
            found.sort_by_key(|t| t.primitive);
            assert_eq!(found[0].vertices, [pieces[0].a, pieces[0].b, pieces[0].c]);
            assert_eq!(found[1].vertices, [pieces[0].b, [1.0, 1.0, 0.0], pieces[0].c]);
            assert_eq!(found[2].vertices, [pieces[1].a, pieces[1].b, pieces[1].c]);
            assert_eq!(found[3].vertices, [pieces[2].a, pieces[2].b, pieces[2].c]);
            assert_eq!(found.iter().map(|t| t.geometry).collect::<Vec<_>>(), [5, 5, 6, 7]);
            assert_eq!(found.iter().map(|t| t.opaque).collect::<Vec<_>>(), [true, true, false, true]);
            assert_eq!(found.iter().map(|t| t.primitive).collect::<Vec<_>>(), [0, 1, 2, 3]);
            // The pair shares its node; the pointer's low bits are the slot.
            assert_eq!(found[0].node, found[1].node);
            assert_eq!((found[0].pointer & 7, found[1].pointer & 7), (0, 1));
            assert_eq!(found[2].node, base + u64::from(found[2].pointer >> 3) * 64);
            assert!(u64::from(b.header.elements_at) <= found[0].node - base);
        }
    }

    #[test]
    fn a_top_level_decodes_to_its_instances() {
        let s = scene(7, 40, 0x1_2340_0000);
        let t = top(&s.memory, s.top).expect("decodes");
        assert_eq!(t.instances.len(), 40);
        assert_eq!(t.others, 0);
        let mut found = t.instances.clone();
        found.sort_by_key(|i| i.id);
        for (n, i) in found.iter().enumerate() {
            assert_eq!(i.id, n as u32);
            assert_eq!(i.contribution, 3 * n as u32);
            assert_eq!(i.pointer & 7, 6);
            // The instances are one run of two nodes each, from the
            // header's elements offset.
            assert_eq!(i.node, s.top + u64::from(t.header.elements_at) + 128 * n as u64);
            assert_eq!(i.bottom == 0, n % 11 == 10);
            if i.bottom != 0 {
                assert!(s.bottoms.contains(&i.bottom));
                assert_eq!(header(&s.memory, i.bottom).unwrap().root, i.root);
            }
            // The two matrices are each other's inverse.
            let (shift, rows) = (i.to_object.0, i.to_object.1.expect("rows"));
            for r in 0..3 {
                for c in 0..3 {
                    let x: f32 = (0..3).map(|k| rows[3 * r + k] * i.matrix[4 * k + c]).sum();
                    assert!((x - f32::from(u8::from(r == c))).abs() < 1e-4, "{n}: {x}");
                }
                let moved: f32 = (0..3).map(|k| rows[3 * r + k] * i.matrix[4 * k + 3]).sum::<f32>() + shift[r];
                assert!(moved.abs() < 1e-3, "{n}: {moved}");
            }
        }
        // Each bottom level decodes, and a top level is none.
        for &b in &s.bottoms {
            assert!(!bottom(&s.memory, b).unwrap().triangles.is_empty());
        }
        assert_eq!(bottom(&s.memory, s.top), Err(Error::WrongLevel(s.top)));
        assert_eq!(top(&s.memory, s.bottoms[0]).map(|_| ()), Err(Error::WrongLevel(s.bottoms[0])));
    }

    #[test]
    fn what_is_no_structure_is_refused_by_name() {
        let mut words = bottom_words(
            &[Piece { a: [0.0; 3], b: [0.0, 1.0, 0.0], c: [1.0, 0.0, 0.0], d: None, geometry: 0, opaque: true }],
            false,
        );
        let base = 0x4000u64;
        assert_eq!(header(&Span { base, words: &words }, base + 0x1_0000), Err(Error::Unmapped(base + 0x1_0000)));
        words[0] |= MARK_PACKED << 16;
        assert_eq!(bottom(&Span { base, words: &words }, base).map(|_| ()), Err(Error::Packed(base)));
        words[0] = 5;
        assert_eq!(bottom(&Span { base, words: &words }, base).map(|_| ()), Err(Error::NoHeader(base)));
    }

    /// The nearest triangle of all the decoded ones, each tested by the
    /// console's own triangle test in its instance's space: what a walk
    /// must find whatever boxes lie over the triangles.
    fn nearest(t: &Top, bottoms: &HashMap<u64, Bottom>, ray: &Ray, rules: Rules) -> Option<(f32, u32, u32)> {
        let mut best: Option<(f32, u32, u32)> = None;
        for i in &t.instances {
            if i.mask & rules.mask == 0 || i.bottom == 0 {
                continue;
            }
            let (shift, rows) = (i.to_object.0, i.to_object.1.unwrap());
            let turn = |v: [f32; 3]| -> [f32; 3] {
                std::array::from_fn(|a| rows[3 * a] * v[0] + rows[3 * a + 1] * v[1] + rows[3 * a + 2] * v[2])
            };
            let origin = turn(ray.origin);
            let local = Ray::new(std::array::from_fn(|a| origin[a] + shift[a]), turn(ray.direction), ray.extent);
            let cull = rules.cull
                * match (i.flags & FLAG_CULL_DISABLE != 0, i.flags & FLAG_FRONT_CCW != 0) {
                    (true, _) => 0,
                    (false, false) => 1,
                    (false, true) => -1,
                };
            for tri in &bottoms[&i.bottom].triangles {
                let [numerator, denominator, ..] = bvh::triangle(&tri.vertices, &local);
                let d = (1.0 / denominator) * numerator;
                let face = i32::from((denominator.to_bits() >> 16) as i16).signum();
                if d < 0.0 || face * cull < 0 || d >= best.map_or(ray.extent, |b| b.0) {
                    continue;
                }
                best = Some((d, i.pointer, tri.pointer));
            }
        }
        best
    }

    #[test]
    fn the_walk_finds_the_nearest_of_the_decoded_triangles() {
        let s = scene(11, 60, 0x1_2340_0000);
        let t = top(&s.memory, s.top).unwrap();
        let bottoms = s.bottoms.iter().map(|&b| (b, bottom(&s.memory, b).unwrap())).collect();
        let mut g = Numbers(3);
        let (mut hits, mut turns, mut deepest) = (0, 0u64, 0);
        for n in 0..3000 {
            let r = ray(&mut g, &s.bounds, if n % 4 == 0 { 9.0 } else { 1000.0 });
            let (found, counted) = walk(&s.memory, s.top, &r, NEAREST).expect("walks");
            let want = nearest(&t, &bottoms, &r, NEAREST);
            // The same distance; the same triangle unless two lie at one
            // distance (a ray through an edge two triangles share).
            match (found, want) {
                (None, None) => {}
                (Some(f), Some(w)) => {
                    assert_eq!(f.t, w.0, "ray {n}");
                    hits += 1;
                }
                other => panic!("ray {n}: {other:?}"),
            }
            turns += u64::from(counted.total());
            deepest = deepest.max(counted.deepest);
        }
        assert!(hits > 500 && hits < 2900, "{hits} hits of 3000");
        assert!(deepest < 16, "the title's stack would overflow: {deepest}");
        assert!(turns > 3000 * 5, "{turns}");
    }

    #[test]
    fn a_dump_reads_back() {
        let s = scene(7, 40, 0x1_2340_0000);
        // (`VICTORY_RAY_DUMP_MAKE=<folder>`: written there and kept.)
        let kept = std::env::var_os("VICTORY_RAY_DUMP_MAKE").map(std::path::PathBuf::from);
        let folder = kept.clone().unwrap_or_else(|| std::env::temp_dir().join(format!("victory-rays-dump-{}", std::process::id())));
        std::fs::create_dir_all(&folder).unwrap();
        let bytes = |page: u64| -> Vec<u8> { s.memory.page(page).unwrap().iter().flat_map(|w| w.to_le_bytes()).collect() };
        let (mut text, mut arena, mut title) = (format!("walked {:#x}\npacked {:#x} 4096 7\nwhere {:#x} copy 3 {:#x} 65536\n", s.top, s.bottoms[0], s.top, s.top), Vec::new(), Vec::new());
        for page in s.memory.numbers() {
            if page == s.top / PAGE {
                text += &format!("title {:#x} {:#x}\n", page * PAGE, title.len());
                title.extend(bytes(page));
            } else {
                text += &format!("{:#x} 0 {:#x}\n", page * PAGE, arena.len());
                arena.extend(bytes(page));
            }
        }
        text += "frame 99\n0xe00000000 5 0x0\n";
        std::fs::write(folder.join("pages.txt"), text).unwrap();
        std::fs::write(folder.join("arena-0.bin"), arena).unwrap();
        std::fs::write(folder.join("title.bin"), title).unwrap();
        let dump = Dump::open(&folder).expect("a dump");
        if kept.is_none() {
            let _ = std::fs::remove_dir_all(&folder);
        }
        assert_eq!((dump.walked.as_slice(), dump.packed.as_slice(), dump.absent), (&[s.top][..], &[s.bottoms[0]][..], 1));
        assert_eq!(dump.pages.numbers(), s.memory.numbers());
        assert_eq!(top(&dump.pages, s.top), top(&s.memory, s.top));
        for &b in &s.bottoms {
            assert_eq!(bottom(&dump.pages, b), bottom(&s.memory, b));
        }
    }

    /// With `VICTORY_RAY_DUMP=<folder>` (a diagnostics build's
    /// `VICTORY_MEMORY_DUMP`), decode the recorded structures and count
    /// software traversal turns for synthetic rays across their bounds.
    #[test]
    fn a_dump_of_a_run_decodes_and_its_turns_are_counted() {
        let Some(folder) = std::env::var_os("VICTORY_RAY_DUMP") else {
            eprintln!("no VICTORY_RAY_DUMP; skipped");
            return;
        };
        let dump = Dump::open(std::path::Path::new(&folder)).expect("a dump");
        eprintln!(
            "{} pages ({} listed without a file), {} top levels, {} packed",
            dump.pages.numbers().len(),
            dump.absent,
            dump.walked.len(),
            dump.packed.len()
        );
        let packed: HashSet<u64> = dump.packed.iter().copied().collect();
        for &address in &dump.walked {
            let t = match top(&dump.pages, address) {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("{address:#x}: {e:?}");
                    continue;
                }
            };
            let mut list = Vec::new();
            let mut missing = 0;
            for i in &t.instances {
                if i.bottom == 0 || list.iter().any(|b: &Bottom| b.header.address == i.bottom) {
                    continue;
                }
                match bottom(&dump.pages, i.bottom) {
                    Ok(b) => list.push(b),
                    Err(_) => missing += 1,
                }
            }
            let count = |of: &dyn Fn(&Bottom) -> bool| -> (usize, usize) {
                let chosen: Vec<&Bottom> = list.iter().filter(|b| of(b)).collect();
                (chosen.len(), chosen.iter().map(|b| b.triangles.len()).sum())
            };
            let (all, fixed) = (count(&|_| true), count(&|b| packed.contains(&b.header.address)));
            let in_run = t
                .instances
                .iter()
                .filter(|i| {
                    (i.node - address)
                        .checked_sub(u64::from(t.header.elements_at))
                        .is_some_and(|k| k % 128 == 0 && k / 128 < u64::from(t.header.elements))
                })
                .count();
            let of_static = t.instances.iter().filter(|i| packed.contains(&i.bottom)).count();
            eprintln!(
                "{address:#x}: {} instances (the header says {}; {in_run} in the run of instance nodes; {of_static} of static bottom levels, \
                 {} of none); bottom levels decoded {} with {} triangles ({} of them one run of triangle nodes, {} with the header's elements for triangle nodes), not decoded {missing}; of the decoded, static {} with {} triangles; nodes {} + {} + {} (64-byte boxes, \
                 128-byte boxes, others) in the top level",
                t.instances.len(),
                t.header.elements,
                t.instances.iter().filter(|i| i.bottom == 0).count(),
                all.0,
                all.1,
                list.iter().filter(|b| b.one_run).count(),
                list.iter().filter(|b| b.one_run && b.leaves == (b.header.elements_at / 64, b.header.elements)).count(),
                fixed.0,
                fixed.1,
                t.boxes[0],
                t.boxes[1],
                t.others,
            );
            for rules in [SHADOW, NEAREST] {
                let mut g = Numbers(address);
                let (mut rays, mut hits, mut turns, mut deepest) = (0u64, 0u64, 0u64, 0u32);
                for _ in 0..500 {
                    let r = ray(&mut g, &t.header.bounds, 10_000.0);
                    let Ok((hit, count)) = walk(&dump.pages, address, &r, rules) else { continue };
                    rays += 1;
                    hits += u64::from(hit.is_some());
                    turns += u64::from(count.total());
                    deepest = deepest.max(count.deepest);
                }
                eprintln!(
                    "  {rules:?}: {rays} rays, {hits} hits, {:.1} turns per ray (stack depth at most {deepest})",
                    turns as f64 / rays.max(1) as f64,
                );
            }
        }
    }

    /// A bottom level whose builder scaled and moved it
    /// (the console's "minimise memory" builds): the nodes hold the
    /// vertices in that space, the decoder gives them back in the object's.
    #[test]
    fn a_bottom_level_in_a_space_of_its_own_decodes_to_object_space() {
        let local = [
            Piece { a: [0.0, 0.0, 0.0], b: [0.0, 1.0, 0.0], c: [1.0, 0.0, 0.0], d: Some([1.0, 1.0, 0.0]), geometry: 5, opaque: true },
            Piece { a: [2.0, 0.0, 1.0], b: [2.0, 1.0, 1.0], c: [3.0, 0.0, 1.0], d: None, geometry: 6, opaque: false },
        ];
        let mut words = bottom_words(&local, false);
        let base = 0xD_0001_0000u64;
        let plain = bottom(&Span { base, words: &words }, base).expect("decodes");
        assert!(!plain.header.own_space());
        assert!(plain.triangles.iter().any(|t| t.vertices == [local[0].a, local[0].b, local[0].c]));
        // Object bounds 100..132, -40..-8, -1..3: the centre is (116, -24, 0)
        // (an axis whose bounds hold 0 is not moved). Scales 2^-3, 2^-4, 2^1:
        // the exponent bytes 124, 123, 128; the inverse scales 8, 16, 0.5.
        let bounds = [100.0f32, -40.0, -1.0, 132.0, -8.0, 3.0];
        for k in 0..6 {
            words[4 + k] = bounds[k].to_bits();
        }
        words[15] = SPACE_SCALED | SPACE_MOVED | 124 | 123 << 8 | 128 << 16;
        let b = bottom(&Span { base, words: &words }, base).expect("decodes");
        assert!(b.header.own_space());
        let object = |v: [f32; 3]| [v[0] * 8.0 + 116.0, v[1] * 16.0 - 24.0, v[2] * 0.5];
        let mut found: Vec<&Triangle> = b.triangles.iter().collect();
        found.sort_by_key(|t| t.primitive);
        assert_eq!(found[0].vertices, [local[0].a, local[0].b, local[0].c].map(object));
        assert_eq!(found[1].vertices, [local[0].b, [1.0, 1.0, 0.0], local[0].c].map(object));
        assert_eq!(found[2].vertices, [local[1].a, local[1].b, local[1].c].map(object));
        // Unscaled exponents (what every plain structure has there) are no space of its own.
        words[15] = 0x007F_7F7F;
        assert!(!header(&Span { base, words: &words }, base).unwrap().own_space());
        // Turn 0x20: 45 degrees about z (the steps are 22.5 degrees); undone, (x, y) is ((x - y), (x + y)) / root 2.
        words[15] = 0x2000_0000;
        let h = header(&Span { base, words: &words }, base).unwrap();
        let v = h.to_object([1.0, 2.0, 3.0]);
        assert!((v[0] + 0.707_106_8).abs() < 1e-6 && (v[1] - 2.121_320_3).abs() < 1e-6 && v[2] == 3.0, "{v:?}");
    }
}
