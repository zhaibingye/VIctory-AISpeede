//! Execute a translated software BVH walker on WARP and compare its shadows
//! to the CPU walk over the same synthetic scenes. The guest shader is not
//! shipped in the repository; set `VICTORY_RAY_WALKER` to a local
//! f607780aa8e502d0 container to run this fixture.

use std::collections::HashMap;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

use super::host::Host;
use super::lower::intersect::TEST_TURNS;
use super::shader::{LANES_ARE_THREADS, MEMORY_FAULTS, MEMORY_PAGES, USER_MEMORY_BASE, USER_VIEW_ADDRESS};
use super::{HostShader, SLOT_FAULTS, SLOT_MEMORY, validator};
use crate::bvh::Ray;
use crate::native::RootType;
use crate::rays::tests::scene;
use crate::rays::{self, Rules};

fn err(e: windows::core::Error) -> String {
    e.message().to_string()
}

struct Card {
    host: Host,
    queue: ID3D12CommandQueue,
}

fn software() -> Option<Card> {
    let host = match Host::new(true) {
        Ok(host) => host,
        Err(e) => {
            eprintln!("no SM 6.6 software adapter ({e}); skipped");
            return None;
        }
    };
    // SAFETY: a live WARP device and a valid queue description.
    let queue = unsafe {
        host.device
            .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() })
            .expect("a queue")
    };
    Some(Card { host, queue })
}

/// A view in the heap for [`Card::run`].
enum Bound<'a> {
    /// A null raw view (the memory copies' first slot).
    Null,
    /// A raw buffer, read only.
    Raw(&'a [u32]),
    /// A raw buffer with these contents, written and read back.
    RawRw(&'a [u32]),
    /// A typed buffer of these dwords: the format and its bytes.
    Typed(&'a [u32], DXGI_FORMAT, u32),
    /// A typed buffer of so many elements of zeros, written and read back.
    TypedRw(u32, DXGI_FORMAT, u32),
    /// A constant buffer.
    Cbv(&'a [u32]),
}

/// A root view for [`Card::run`].
enum RootView<'a> {
    Srv(&'a [u32]),
    /// So many dwords of zeros, read back.
    Uav(u32),
}

/// A dispatch: the user data, root views by root parameter, the heap by
/// slot, and the groups along X.
struct Call<'a> {
    constants: Vec<u32>,
    roots: Vec<(u32, RootView<'a>)>,
    heap: Vec<(u32, Bound<'a>)>,
    groups: u32,
}

/// What a dispatch wrote, by heap slot and by root parameter.
struct Ran {
    heap: HashMap<u32, Vec<u32>>,
    roots: HashMap<u32, Vec<u32>>,
}

fn transition(r: &ID3D12Resource, before: D3D12_RESOURCE_STATES, after: D3D12_RESOURCE_STATES) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                // SAFETY: a borrowed pointer; the barrier never releases it.
                pResource: unsafe { std::mem::transmute_copy(r) },
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    }
}

impl Card {
    fn buffer(&self, bytes: u64, heap: D3D12_HEAP_TYPE, flags: D3D12_RESOURCE_FLAGS, state: D3D12_RESOURCE_STATES) -> ID3D12Resource {
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: bytes.max(4).next_multiple_of(256),
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: flags,
            ..Default::default()
        };
        let mut r: Option<ID3D12Resource> = None;
        // SAFETY: the descriptions outlive the call.
        unsafe {
            self.host.device
                .CreateCommittedResource(
                    &D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() },
                    D3D12_HEAP_FLAG_NONE,
                    &desc,
                    state,
                    None,
                    &mut r,
                )
                .unwrap_or_else(|e| panic!("a buffer of {bytes} bytes: {}", err(e)));
        }
        r.expect("a buffer")
    }

    /// An upload buffer holding `words`.
    fn upload(&self, words: &[u32]) -> ID3D12Resource {
        let b = self.buffer(4 * words.len() as u64, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ);
        // SAFETY: a fresh mapping of at least that many bytes.
        unsafe {
            let mut p = std::ptr::null_mut();
            b.Map(0, None, Some(&mut p)).expect("mapped");
            std::ptr::copy_nonoverlapping(words.as_ptr(), p.cast::<u32>(), words.len());
            b.Unmap(0, None);
        }
        b
    }

    /// Records a command list with `record`, runs it and waits for it.
    fn submit(&self, pso: Option<&ID3D12PipelineState>, record: impl FnOnce(&ID3D12GraphicsCommandList)) -> Result<(), String> {
        // SAFETY: D3D12 calls; what the list names is kept by the caller
        // until this returns, after the queue is done.
        unsafe {
            let alloc: ID3D12CommandAllocator = self.host.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).map_err(err)?;
            let list: ID3D12GraphicsCommandList =
                self.host.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, pso).map_err(err)?;
            record(&list);
            list.Close().map_err(err)?;
            self.queue.ExecuteCommandLists(&[Some(list.cast().map_err(err)?)]);
            let fence: ID3D12Fence = self.host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).map_err(err)?;
            self.queue.Signal(&fence, 1).map_err(err)?;
            while fence.GetCompletedValue() < 1 {
                if let Err(e) = self.host.device.GetDeviceRemovedReason() {
                    return Err(format!("device removed: {}", err(e)));
                }
                std::thread::yield_now();
            }
        }
        Ok(())
    }

    /// A host structure of `inputs`, built.
    /// Runs a compute pipeline over `call` and reads back what it wrote.
    fn run(&self, root: &ID3D12RootSignature, pso: &ID3D12PipelineState, call: &Call) -> Result<Ran, String> {
        let dev = &self.host.device;
        let default = |bytes: u64, state| self.buffer(bytes, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, state);
        let readback =
            |bytes: u64| self.buffer(bytes, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST);
        // SAFETY: D3D12 calls with descriptions that outlive them; every
        // resource is kept until the queue is done.
        unsafe {
            let slots = call.heap.iter().map(|h| h.0 + 1).max().unwrap_or(1);
            let views: ID3D12DescriptorHeap = dev
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: slots,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    ..Default::default()
                })
                .map_err(err)?;
            let step = dev.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
            let mut keep: Vec<ID3D12Resource> = Vec::new();
            // What is copied in before the dispatch (to, from, bytes), and
            // read back after it (the key, the buffer, its dwords).
            let mut fills: Vec<(ID3D12Resource, ID3D12Resource, u64)> = Vec::new();
            let mut backs: Vec<((bool, u32), ID3D12Resource, ID3D12Resource, u32)> = Vec::new();
            let srv = |format, elements: u32, flags| D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: format,
                ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Buffer: D3D12_BUFFER_SRV { FirstElement: 0, NumElements: elements, StructureByteStride: 0, Flags: flags },
                },
            };
            let uav = |format, elements: u32, flags| D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: format,
                ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
                Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Buffer: D3D12_BUFFER_UAV { NumElements: elements, Flags: flags, ..Default::default() },
                },
            };
            for (slot, bound) in &call.heap {
                let mut at = views.GetCPUDescriptorHandleForHeapStart();
                at.ptr += *slot as usize * step;
                match *bound {
                    Bound::Null => {
                        let desc = uav(DXGI_FORMAT_R32_TYPELESS, 1, D3D12_BUFFER_UAV_FLAG_RAW);
                        dev.CreateUnorderedAccessView(None, None, Some(&desc), at);
                    }
                    Bound::Raw(words) => {
                        let b = self.upload(words);
                        let desc = srv(DXGI_FORMAT_R32_TYPELESS, words.len() as u32, D3D12_BUFFER_SRV_FLAG_RAW);
                        dev.CreateShaderResourceView(&b, Some(&desc), at);
                        keep.push(b);
                    }
                    Bound::Typed(words, format, bytes) => {
                        let b = self.upload(words);
                        let desc = srv(format, 4 * words.len() as u32 / bytes, D3D12_BUFFER_SRV_FLAG_NONE);
                        dev.CreateShaderResourceView(&b, Some(&desc), at);
                        keep.push(b);
                    }
                    Bound::Cbv(words) => {
                        let b = self.upload(words);
                        dev.CreateConstantBufferView(
                            Some(&D3D12_CONSTANT_BUFFER_VIEW_DESC {
                                BufferLocation: b.GetGPUVirtualAddress(),
                                SizeInBytes: (4 * words.len() as u32).next_multiple_of(256),
                            }),
                            at,
                        );
                        keep.push(b);
                    }
                    Bound::RawRw(words) => {
                        let bytes = 4 * words.len() as u64;
                        let b = default(bytes, D3D12_RESOURCE_STATE_COPY_DEST);
                        let desc = uav(DXGI_FORMAT_R32_TYPELESS, words.len() as u32, D3D12_BUFFER_UAV_FLAG_RAW);
                        dev.CreateUnorderedAccessView(&b, None, Some(&desc), at);
                        fills.push((b.clone(), self.upload(words), bytes));
                        backs.push(((false, *slot), b, readback(bytes), words.len() as u32));
                    }
                    Bound::TypedRw(elements, format, bytes) => {
                        let size = u64::from(elements) * u64::from(bytes);
                        let b = default(size, D3D12_RESOURCE_STATE_COPY_DEST);
                        let desc = uav(format, elements, D3D12_BUFFER_UAV_FLAG_NONE);
                        dev.CreateUnorderedAccessView(&b, None, Some(&desc), at);
                        fills.push((b.clone(), self.upload(&vec![0; (size / 4) as usize]), size));
                        backs.push(((false, *slot), b, readback(size), (size / 4) as u32));
                    }
                }
            }
            let mut root_views = Vec::new();
            for (param, view) in &call.roots {
                match *view {
                    RootView::Srv(words) => {
                        let b = self.upload(words);
                        root_views.push((*param, true, b.GetGPUVirtualAddress()));
                        keep.push(b);
                    }
                    RootView::Uav(dwords) => {
                        let bytes = 4 * u64::from(dwords);
                        let b = default(bytes, D3D12_RESOURCE_STATE_COPY_DEST);
                        root_views.push((*param, false, b.GetGPUVirtualAddress()));
                        fills.push((b.clone(), self.upload(&vec![0; dwords as usize]), bytes));
                        backs.push(((true, *param), b, readback(bytes), dwords));
                    }
                }
            }
            self.submit(Some(pso), |list| {
                for (to, from, bytes) in &fills {
                    list.CopyBufferRegion(to, 0, from, 0, *bytes);
                    list.ResourceBarrier(&[transition(to, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)]);
                }
                list.SetDescriptorHeaps(&[Some(views.clone())]);
                list.SetComputeRootSignature(root);
                list.SetComputeRoot32BitConstants(0, call.constants.len() as u32, call.constants.as_ptr().cast(), 0);
                for &(param, srv, location) in &root_views {
                    if srv {
                        list.SetComputeRootShaderResourceView(param, location);
                    } else {
                        list.SetComputeRootUnorderedAccessView(param, location);
                    }
                }
                list.Dispatch(call.groups, 1, 1);
                for (_, b, back, dwords) in &backs {
                    list.ResourceBarrier(&[transition(b, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
                    list.CopyBufferRegion(back, 0, b, 0, 4 * u64::from(*dwords));
                }
            })?;
            let mut ran = Ran { heap: HashMap::new(), roots: HashMap::new() };
            for ((is_root, key), _, back, dwords) in &backs {
                let mut p = std::ptr::null_mut();
                back.Map(0, None, Some(&mut p)).map_err(err)?;
                let words = std::slice::from_raw_parts(p.cast::<u32>(), *dwords as usize).to_vec();
                back.Unmap(0, None);
                if *is_root { &mut ran.roots } else { &mut ran.heap }.insert(*key, words);
            }
            drop((keep, fills));
            Ok(ran)
        }
    }
}

/// The root parameter of each root view of `s`, as
/// [`Host::root_signature_for`] numbers them: by slot, then kind (0 a
/// constant buffer, 1 a read-only view, 2 an unordered one).
fn root_parameter(s: &HostShader, slot: u8, kind: u8) -> Option<u32> {
    let mut views: Vec<(u8, u8)> = s
        .root_cbvs
        .iter()
        .map(|&r| (r, 0))
        .chain(s.root_srvs.iter().map(|&r| (r, 1)))
        .chain(s.root_uavs.iter().map(|&r| (r, 2)))
        .collect();
    views.sort_unstable();
    views.dedup();
    views.iter().position(|&v| v == (slot, kind)).map(|n| n as u32 + 1)
}

/// Allow the software adapter to run this shader, whose lanes exchange no
/// varying values. Enable node counts only for this fixture's translation.
struct WarpTranslation;

impl WarpTranslation {
    fn new() -> Self {
        TEST_TURNS.set(Some(TURNS_SLOT));
        LANES_ARE_THREADS.set(true);
        Self
    }
}

impl Drop for WarpTranslation {
    fn drop(&mut self) {
        TEST_TURNS.set(None);
        LANES_ARE_THREADS.set(false);
    }
}

/// Where the test's views are in the heap: the title's two tables, the
/// memory copies, the node tests' counts.
const TABLES: [u32; 2] = [0, 32];
const MEMORY_SLOT: u32 = 64;
const TURNS_SLOT: u32 = 90;

/// The probes along one axis of the walker's grid, and their number.
const GRID: u32 = 16;
const PROBES: u32 = GRID * GRID * GRID;

/// f607780aa8e502d0 traces one shadow ray a probe of a grid towards the
/// light: through the near top level and, when nothing is hit there,
/// through the far one with front faces culled. It writes 0 for a probe in
/// shadow and 0.5 for a lit one. All it reads are buffers and constants,
/// which this test makes up; its structures are the made-up scenes.
#[test]
fn the_translated_software_walker_matches_the_cpu_walk() {
    let Some(path) = std::env::var_os("VICTORY_RAY_WALKER") else {
        eprintln!("no VICTORY_RAY_WALKER; skipped");
        return;
    };
    let container = std::fs::read(&path).expect("the container");
    let _one = super::valu_tests::ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let Some(card) = software() else { return };
    let shader = {
        let _switches = WarpTranslation::new();
        super::translate(&container).expect("translates")
    };
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        let mut copy = shader.dxil.clone();
        v.validate(&mut copy).expect("DXIL validation failed");
    }
    let (root, pso) = card.host.compute_pipeline(&shader).unwrap_or_else(|e| panic!("the pipeline: {e}"));

    // Title memory: the near and the far scene.
    let near = scene(11, 60, 0x1_2340_0000);
    let far = scene(23, 30, 0x2_4680_0000);
    let mut memory = near.memory.clone();
    for n in far.memory.numbers() {
        memory.write(n * rays::PAGE, far.memory.page(n).unwrap());
    }
    // One copy holds every page; the directory says where.
    let numbers = memory.numbers();
    let arena: Vec<u32> = numbers.iter().flat_map(|&n| memory.page(n).unwrap().iter().copied()).collect();
    let mut directory = vec![0u32; 2 * MEMORY_PAGES as usize];
    for (k, &n) in numbers.iter().enumerate() {
        directory[2 * n as usize] = 1;
        directory[2 * n as usize + 1] = (k as u64 * rays::PAGE) as u32;
    }

    // What the program reads beside the structures.
    let list: Vec<u32> = (0..PROBES).map(|i| 1 << 29 | i).collect();
    let counts = vec![1f32.to_bits(); 64];
    let dummy = vec![0u32; 64];
    let mut grid = vec![0u32; 512];
    (grid[355], grid[356]) = (GRID, GRID);
    // The grid's middle and half sizes: the near scene's world, a little
    // above the ground.
    let (middle, half) = ([0.0f32, 3.0, 0.0], [24.0f32, 24.0, 24.0]);
    for a in 0..3 {
        grid[361 + a] = middle[a].to_bits();
    }
    (grid[364], grid[384]) = (half[0].to_bits(), half[2].to_bits());
    const EXTENT: f32 = 60.0;
    let mut constants = vec![0u32; 64];
    (constants[5], constants[17]) = (PROBES, EXTENT.to_bits());
    let address = |slot: u8, dword: u32| match (slot, dword) {
        (1, 32) => near.top,
        (1, 24) => far.top,
        _ => panic!("the address of the view at dword {dword} of table {slot}"),
    };
    let user = |s: &HostShader| -> Vec<u32> {
        let mut data = vec![0u32; (s.user_data_dwords() as usize).max(1)];
        for u in &s.user_data {
            data[u.index as usize] = match u.root {
                // (A table's address in the heap: 32 bytes a view.)
                RootType::Table => 32 * TABLES[u.slot as usize],
                // (The program's only constant picks its list of rays.)
                RootType::Constants => 0,
                RootType::Other(USER_MEMORY_BASE) => MEMORY_SLOT,
                RootType::Other(USER_VIEW_ADDRESS) => address(u.slot, u.dword) as u32,
                RootType::Other(x) if x == USER_VIEW_ADDRESS + 1 => (address(u.slot, u.dword) >> 32) as u32,
                RootType::ResourceHeap | RootType::SamplerHeap => 0,
                other => panic!("user data the test does not know: {other:?}"),
            };
        }
        data
    };
    let turns = vec![0u32; PROBES as usize];
    // The light's directions (the rays run against them).
    let lights: [[f32; 3]; 6] = [
        [0.0, 1.0, 0.0],
        [0.0, -1.0, 0.0],
        [0.6, 0.64, 0.48],
        [-0.48, 0.6, -0.64],
        [1.0, 0.0, 0.0],
        [-0.28, -0.0, 0.96],
    ];
    let run = |directory: &[u32], light: [f32; 3]| -> (Vec<u32>, Vec<u32>, Vec<u32>) {
        let mut lighting = vec![0u32; 128];
        for a in 0..3 {
            lighting[68 + a] = light[a].to_bits();
        }
        let notes = root_parameter(&shader, SLOT_FAULTS, 2).expect("the notes");
        let roots = vec![
            (root_parameter(&shader, SLOT_MEMORY, 1).expect("the directory"), RootView::Srv(directory)),
            (notes, RootView::Uav(2 * MEMORY_FAULTS)),
        ];
        let call = Call {
            constants: user(&shader),
            roots,
            heap: vec![
                (TABLES[0] + 20, Bound::Raw(&grid)),
                (TABLES[1], Bound::Typed(&list, DXGI_FORMAT_R32_FLOAT, 4)),
                (TABLES[1] + 1, Bound::Raw(&lighting)),
                (TABLES[1] + 2, Bound::Typed(&counts, DXGI_FORMAT_R32_FLOAT, 4)),
                (TABLES[1] + 5, Bound::Typed(&dummy, DXGI_FORMAT_R32_FLOAT, 4)),
                (TABLES[1] + 6, Bound::TypedRw(2 * PROBES, DXGI_FORMAT_R32G32B32A32_FLOAT, 16)),
                (TABLES[1] + 7, Bound::Cbv(&constants)),
                (MEMORY_SLOT, Bound::Null),
                (MEMORY_SLOT + 1, Bound::RawRw(&arena)),
                (TURNS_SLOT, Bound::RawRw(&turns)),
            ],
            groups: PROBES / 32,
        };
        let mut ran = card.run(&root, &pso, &call).unwrap_or_else(|e| panic!("the dispatch: {e}"));
        assert_eq!(ran.heap[&(MEMORY_SLOT + 1)], arena, "the program wrote title memory");
        // The output's second half: the probes of list 1, the first of four
        // floats each.
        let out = ran.heap.remove(&(TABLES[1] + 6)).unwrap();
        let out = out[4 * PROBES as usize..].chunks_exact(4).map(|c| c[0]).collect();
        (out, ran.heap.remove(&TURNS_SLOT).unwrap(), ran.roots.remove(&notes).unwrap())
    };

    let shadow = Rules { mask: 0x40, cull: 0, first_hit: true };
    let (mut rays_run, mut shadowed, mut model_differs, mut turns_differ) = (0u32, 0u32, 0u32, 0u32);
    for light in lights {
        let (out, counts, notes) = run(&directory, light);
        assert!(notes.iter().all(|&page| page == 0), "unexpected faults with all pages mapped");
        for i in 0..PROBES {
            // The probe's place, as the program computes it.
            let (x, y, z) = (i / (GRID * GRID), i / GRID % GRID, i % GRID);
            let at = |k: u32| (k as f32 + 0.5) * (1.0 / GRID as f32) * 2.0 - 1.0;
            let origin = [half[0] * at(x) + middle[0], half[0] * at(y) + middle[1], half[2] * at(z) + middle[2]];
            let ray = Ray::new(origin, light.map(|c| 0.0 - c), EXTENT);
            let (hit, near_turns) = rays::walk(&memory, near.top, &ray, shadow).expect("the near walk");
            let (dark, turns) = if hit.is_some() {
                (true, near_turns.total())
            } else {
                let (hit, far_turns) = rays::walk(&memory, far.top, &ray, Rules { cull: -1, ..shadow }).expect("the far walk");
                (hit.is_some(), near_turns.total() + far_turns.total())
            };
            let n = i as usize;
            let shadowed_on_warp = match f32::from_bits(out[n]) {
                0.0 => true,
                0.5 => false,
                other => panic!("probe {i}: the program wrote {other}"),
            };
            rays_run += 1;
            shadowed += u32::from(shadowed_on_warp);
            model_differs += u32::from(shadowed_on_warp != dark);
            turns_differ += u32::from(counts[n] != turns);
        }
    }
    eprintln!("{shadowed} of {rays_run} probes are in shadow; {model_differs} differ from the CPU walk, {turns_differ} have a different turn count");
    assert!(shadowed > rays_run / 20 && shadowed < rays_run * 19 / 20, "{shadowed} of {rays_run} in shadow");
    assert!(model_differs * 100 <= rays_run, "the program and the walk on the CPU differ for {model_differs} rays");

    // Remove the first page of the near scene's second bottom level. A
    // walker that reaches it must write its page number to the fault notes.
    let late = (near.bottoms[1] / rays::PAGE) as u32;
    let at = 2 * late as usize;
    directory[at..at + 2].fill(0);
    assert!(lights.into_iter().any(|light| run(&directory, light).2.contains(&late)),
        "the walker did not request page {late:#x}");
}
