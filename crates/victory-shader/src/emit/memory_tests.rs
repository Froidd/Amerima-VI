//! Stores through title memory by address (`shader.rs` `SLOT_MEMORY`), run
//! on the card: the dword lands in the copy the directory names for the
//! page, at the page's offset there, and the store marks the page for the
//! host (`MEMORY_MARKS`, `store_marks.rs`), for the lanes that run and no
//! others; a load marks nothing. After fxceless/victory-fork#346 (its test of
//! marks by copy, made a test of marks by page here).

use super::host::{Dispatch, Host, Root, View};
use super::{HostShader, MEMORY_FAULTS, MEMORY_MARKS, SLOT_FAULTS, SLOT_MEMORY, USER_MEMORY_BASE, lower, validator};
use crate::native::{ComputeIo, HwStage, NativeProgram, RootParam, RootType, StageIo};
use crate::{io, ir, resource, structure};

/// Threads of the one group.
const THREADS: u32 = 32;
/// Threads that store: the rest are masked out before the store.
const STORING: u32 = 24;
/// The title address the first thread stores to: page 2, byte 0x40.
const ADDRESS: u32 = 0x0002_0040;
/// What thread `t` stores is this plus `t`.
const VALUE: u32 = 0x1000;
/// Where page 2 is in its copy.
const OFFSET: u32 = 0x100;

/// Each thread below [`STORING`] stores [`VALUE`] + its number at
/// [`ADDRESS`] + 4 * its number, an address it builds in a register pair;
/// with `load`, it loads from there instead and stores nothing.
fn program(load: bool) -> Vec<u32> {
    access_program(if load { Access::Load } else { Access::Store })
}

#[derive(Clone, Copy, PartialEq)]
enum Access {
    Load,
    /// A load with glc.
    Coherent,
    Store,
}

/// [`program`] with a load, a load with glc or a store.
fn access_program(access: Access) -> Vec<u32> {
    let access = if access != Access::Store {
        // global_load_dword v3, v[1:2] (glc: bit 16)
        [0xDC30_8000 | u32::from(access == Access::Coherent) << 16, 0x037D_0001]
    } else {
        // global_store_dword v[1:2], v3
        [0xDC70_8000, 0x007D_0301]
    };
    vec![
        0x3402_0082, // v_lshlrev_b32 v1, 2, v0
        0x4A02_02FF,
        ADDRESS,     // v_add_nc_u32 v1, ADDRESS, v1
        0x7E04_0280, // v_mov_b32 v2, 0
        0x4A06_00FF,
        VALUE,                          // v_add_nc_u32 v3, VALUE, v0
        0x7DA8_0000 | (0x80 + STORING), // v_cmpx_gt_u32 exec_lo, STORING, v0
        access[0],
        access[1],
        0xBF81_0000, // s_endpgm
    ]
}

fn native(words: &[u32]) -> NativeProgram {
    NativeProgram {
        stage: HwStage::Cs,
        wave64: false,
        vgprs: 4,
        layout: vec![RootParam {
            root: RootType::Constants,
            table_offset_dwords: 0,
            sgprs: 4,
            base_register: 0,
            user_data: 0,
            slot: 0,
        }],
        used: Vec::new(),
        io: StageIo::Cs(ComputeIo {
            rsrc2: 5 << 1,
            threads: [THREADS, 1, 1],
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    }
}

fn build(load: bool) -> HostShader {
    build_words(&program(load))
}

fn build_words(words: &[u32]) -> HostShader {
    let native = native(words);
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("tracked");
    let io = io::raise(&p, &native).expect("io::raise");
    let lowered = lower::lower(&lower::Parts {
        native: &native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: Vec::new(),
        outputs: Vec::new(),
        prims: Vec::new(),
        mesh_stride: 0,
    })
    .expect("the program lowers");
    let shader = HostShader {
        stage: HwStage::Cs,
        dxil: lowered.dxil,
        user_data: lowered.user_data,
        samplers: lowered.samplers,
        static_samplers: Vec::new(),
        root_cbvs: lowered.root_cbvs,
        root_srvs: lowered.root_srvs,
        root_uavs: lowered.root_uavs,
        root_indexed_views: res.root_indexed_views.clone(),
        approximate: false,
    };
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        let mut copy = shader.dxil.clone();
        v.validate(&mut copy).expect("DXIL validation failed");
    }
    shader
}

/// Runs the program with page 2 in copy `copy` of the directory (0: no
/// copy) at [`OFFSET`], and returns the three writable views of the heap:
/// the view at the base slot (where accesses without a copy go), copy 1,
/// and the fault notes with the marks after them.
fn run(host: &Host, shader: &HostShader, copy: u32) -> Vec<Vec<u32>> {
    let mut user = vec![0u32; (shader.user_data_dwords() as usize).max(1)];
    for u in &shader.user_data {
        match u.root {
            RootType::Other(USER_MEMORY_BASE) => user[u.index as usize] = 0,
            RootType::Constants => {}
            other => panic!("unexpected user data {other:?}"),
        }
    }
    // Root views follow the user data by slot: the faults (a UAV) at
    // [`SLOT_FAULTS`], then the directory (an SRV) at [`SLOT_MEMORY`].
    const _: () = assert!(SLOT_FAULTS < SLOT_MEMORY);
    // The directory: two dwords a page (the copy's number, the page's byte
    // offset in the copy), up to page 2.
    let directory = vec![0, 0, 0, 0, copy, OFFSET];
    let (root, pso) = host.compute_pipeline(shader).expect("compute_pipeline");
    host.dispatch(
        &root,
        &pso,
        &Dispatch {
            roots: vec![(0, Root::Constants(user)), (1, Root::Written(2)), (2, Root::View { srv: true, data: directory })],
            views: &[View::RawUav(64), View::RawUav(OFFSET / 4 + 64), View::RawUav(MEMORY_FAULTS + 16)],
            samplers: &[],
            groups: [1, 1, 1],
        },
    )
    .expect("dispatch")
}

#[test]
fn a_store_by_address_lands_in_its_copy_and_marks_its_page_on_the_card() {
    let (store, load) = (build(false), build(true));
    assert!(store.root_srvs.contains(&SLOT_MEMORY));
    assert!(store.root_uavs.contains(&SLOT_FAULTS));
    // The marks follow the fault notes, one per directory page; the test's
    // buffer holds the first 16.
    const _: () = assert!(MEMORY_MARKS >= 16);
    let _one = super::valu_tests::ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let first = (OFFSET + (ADDRESS & 0xFFFF)) as usize / 4;
    let page = (ADDRESS >> 16) as usize;
    let mut ran = 0;
    for (label, warp) in [("hardware", false), ("warp", true)] {
        let Ok(host) = Host::new(warp) else {
            eprintln!("no SM 6.6 {label} device; skipped");
            continue;
        };
        ran += 1;

        // Page 2 is in copy 1.
        let out = run(&host, &store, 1);
        let (none, copy, notes) = (&out[0], &out[1], &out[2]);
        for t in 0..THREADS as usize {
            let want = if t < STORING as usize { VALUE + t as u32 } else { 0 };
            assert_eq!(copy[first + t], want, "{label}: thread {t}'s dword in the copy");
        }
        assert!(none.iter().all(|&d| d == 0), "{label}: nothing at the base slot");
        let (faults, marks) = notes.split_at(MEMORY_FAULTS as usize);
        // Dword 0 is the sink of the lanes that do not run.
        assert!(faults[1..].iter().all(|&d| d == 0), "{label}: no fault note");
        assert!(marks.iter().enumerate().all(|(n, &d)| d == u32::from(n == page)), "{label}: page 2 alone is marked: {marks:?}");

        // Page 2 has no copy: the stores are dropped at the base slot and
        // the page is noted; its mark is set all the same (the host finds
        // no copy behind it).
        let out = run(&host, &store, 0);
        let (copy, notes) = (&out[1], &out[2]);
        assert!(copy.iter().all(|&d| d == 0), "{label}: copy 1 untouched");
        let (faults, marks) = notes.split_at(MEMORY_FAULTS as usize);
        let place = (page as u32 % (MEMORY_FAULTS - 1) + 1) as usize;
        assert_eq!(faults[place], page as u32, "{label}: the page is noted");
        assert_eq!(marks[page], 1, "{label}: the page is marked");

        // A load marks nothing.
        let out = run(&host, &load, 1);
        let (_, marks) = out[2].split_at(MEMORY_FAULTS as usize);
        assert!(marks.iter().all(|&d| d == 0), "{label}: a load marks no page");
    }
    if ran == 0 {
        eprintln!("no device ran the store-by-address test");
    }
}

/// A load by address with glc reads through a globally coherent view (the
/// DXIL resource property `lower::COHERENT`); a plain load and a store do
/// not ask for one. Validated, and run on the card from copy 1.
#[test]
fn a_load_with_glc_reads_through_a_globally_coherent_view() {
    use super::shader::HEAP_HANDLE_PROPS;
    let coherent = |access| {
        HEAP_HANDLE_PROPS.with(|p| p.borrow_mut().clear());
        let shader = build_words(&access_program(access));
        let props = HEAP_HANDLE_PROPS.with(|p| p.borrow().clone());
        assert!(!props.is_empty(), "a heap handle");
        (shader, props.iter().any(|p| p.0 & lower::COHERENT != 0))
    };
    let (glc, yes) = coherent(Access::Coherent);
    assert!(yes, "the glc load's view is coherent");
    assert!(!coherent(Access::Load).1, "a plain load's view is not");
    assert!(!coherent(Access::Store).1, "a store's view is not");
    let _one = super::valu_tests::ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(host) = Host::new(false) else {
        eprintln!("no SM 6.6 hardware device; not run");
        return;
    };
    let out = run(&host, &glc, 1);
    let (faults, marks) = out[2].split_at(MEMORY_FAULTS as usize);
    assert!(faults[1..].iter().all(|&d| d == 0), "no fault note");
    assert!(marks.iter().all(|&d| d == 0), "a load marks no page");
}

/// A store of two dwords by address whose second dword is in the next page
/// (`lower/straddle.rs`, after fxceless/victory-fork#846): with page 1 at
/// byte 0x100 of copy 1 and page 2 at 0x20000 of the same copy, the first
/// dword lands at the end of page 1 and the second at the start of page 2,
/// not past page 1 in the copy. With `VICTORY_PAGE_STRADDLE=0` the second
/// lands past page 1, as before.
#[test]
fn a_store_across_a_page_lands_in_each_page() {
    const FIRST: u32 = 0x1111_1111;
    const SECOND: u32 = 0x2222_2222;
    const PAGE_2_AT: u32 = 0x2_0000;
    let words = [
        0x3402_0082, // v_lshlrev_b32 v1, 2, v0
        0x4A02_02FF,
        0x0001_FFFC, // v_add_nc_u32 v1, 0x1fffc, v1 (thread 0: the last dword of page 1)
        0x7E04_0280, // v_mov_b32 v2, 0
        0x7E06_02FF,
        FIRST, // v_mov_b32 v3, FIRST
        0x7E08_02FF,
        SECOND,                   // v_mov_b32 v4, SECOND
        0x7DA8_0000 | (0x80 + 1), // v_cmpx_gt_u32 exec_lo, 1, v0 (thread 0)
        0xDC74_8000,
        0x007D_0301, // global_store_dwordx2 v[1:2], v[3:4], off
        0xBF81_0000, // s_endpgm
    ];
    let mut native = native(&words);
    native.vgprs = 5;
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("tracked");
    let io = io::raise(&p, &native).expect("io::raise");
    let lowered = lower::lower(&lower::Parts {
        native: &native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: Vec::new(),
        outputs: Vec::new(),
        prims: Vec::new(),
        mesh_stride: 0,
    })
    .expect("the program lowers");
    let shader = HostShader {
        stage: HwStage::Cs,
        dxil: lowered.dxil,
        user_data: lowered.user_data,
        samplers: lowered.samplers,
        static_samplers: Vec::new(),
        root_cbvs: lowered.root_cbvs,
        root_srvs: lowered.root_srvs,
        root_uavs: lowered.root_uavs,
        root_indexed_views: res.root_indexed_views.clone(),
        approximate: false,
    };
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        let mut copy = shader.dxil.clone();
        v.validate(&mut copy).expect("DXIL validation failed");
    }
    let _one = super::valu_tests::ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut ran = 0;
    for (label, warp) in [("hardware", false), ("warp", true)] {
        let Ok(host) = Host::new(warp) else {
            eprintln!("no SM 6.6 {label} device; skipped");
            continue;
        };
        let mut user = vec![0u32; (shader.user_data_dwords() as usize).max(1)];
        for u in &shader.user_data {
            if u.root == RootType::Other(USER_MEMORY_BASE) {
                user[u.index as usize] = 0;
            }
        }
        // Pages 1 and 2 both in copy 1, far apart.
        let directory = vec![0, 0, 1, OFFSET, 1, PAGE_2_AT];
        let (root, pso) = host.compute_pipeline(&shader).expect("compute_pipeline");
        let out = host
            .dispatch(
                &root,
                &pso,
                &Dispatch {
                    roots: vec![(0, Root::Constants(user)), (1, Root::Written(2)), (2, Root::View { srv: true, data: directory })],
                    views: &[View::RawUav(64), View::RawUav((PAGE_2_AT + 0x1_0000) / 4), View::RawUav(MEMORY_FAULTS + 16)],
                    samplers: &[],
                    groups: [1, 1, 1],
                },
            )
            .expect("dispatch");
        let copy = &out[1];
        let end_of_page_1 = ((OFFSET + 0xFFFC) / 4) as usize;
        let start_of_page_2 = (PAGE_2_AT / 4) as usize;
        assert_eq!(copy[end_of_page_1], FIRST, "{label}: the first dword at the end of page 1");
        assert_eq!(copy[start_of_page_2], SECOND, "{label}: the second dword at the start of page 2");
        assert_eq!(copy[end_of_page_1 + 1], 0, "{label}: nothing past page 1 in the copy");
        eprintln!("{label}: a store across a page landed in each page");
        ran += 1;
    }
    if ran == 0 {
        eprintln!("no device ran the page-crossing test");
    }
}
