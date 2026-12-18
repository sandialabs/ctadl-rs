//! Malformed DEX images: each breaks one field of a minimal, well-formed image and expects a
//! `DexError` from walking every method's instructions, with no panic, abort, overflow or huge
//! allocation.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use dex_reader::error::DexResult;
use dex_reader::parser::DexParser;

/// Forwards to `System`, recording the largest single request on the calling thread.
struct PeakAlloc;

thread_local! {
    static LARGEST: Cell<usize> = const { Cell::new(0) };
}

fn note(size: usize) {
    let _ = LARGEST.try_with(|l| l.set(l.get().max(size)));
}

// SAFETY: every method forwards its arguments unchanged to `System`, which upholds the
// `GlobalAlloc` contract; `note` neither allocates nor unwinds.
unsafe impl GlobalAlloc for PeakAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note(layout.size());
        // SAFETY: the caller's guarantees for this method are passed on unchanged.
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note(layout.size());
        // SAFETY: the caller's guarantees for this method are passed on unchanged.
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller's guarantees for this method are passed on unchanged.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        note(new_size);
        // SAFETY: the caller's guarantees for this method are passed on unchanged.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOC: PeakAlloc = PeakAlloc;

/// No allocation made while walking an image of a few hundred bytes should come near this.
const MAX_ALLOC: usize = 1 << 20;

const CLASS_DATA_OFF: usize = 0xa0;
const CODE_OFF: u32 = 0x100;

fn uleb(mut v: u32, out: &mut Vec<u8>) {
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

fn sleb(mut v: i32, out: &mut Vec<u8>) {
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        if (v == 0 && b & 0x40 == 0) || (v == -1 && b & 0x40 != 0) {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

fn ulebs(vs: &[u32]) -> Vec<u8> {
    let mut out = Vec::new();
    for &v in vs {
        uleb(v, &mut out);
    }
    out
}

fn put_u32(img: &mut [u8], at: usize, v: u32) {
    img[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

/// A DEX image with one class whose `class_data_item` is `class_data`, and `code` at
/// [`CODE_OFF`]. Empty id tables; a map list naming only itself.
fn image(class_data: &[u8], code: &[u8]) -> Vec<u8> {
    assert!(class_data.len() <= CODE_OFF as usize - CLASS_DATA_OFF);
    let mut img = vec![0u8; CODE_OFF as usize];
    img[..8].copy_from_slice(b"dex\n035\0");
    put_u32(&mut img, 0x24, 0x70); // header_size
    put_u32(&mut img, 0x28, 0x1234_5678); // endian_tag
    put_u32(&mut img, 0x34, 0x90); // map_off
    put_u32(&mut img, 0x60, 1); // class_defs_size
    put_u32(&mut img, 0x64, 0x70); // class_defs_off
    // class_def_item at 0x70
    put_u32(&mut img, 0x70 + 8, 0xffff_ffff); // superclass_idx: none
    put_u32(&mut img, 0x70 + 16, 0xffff_ffff); // source_file_idx: none
    put_u32(&mut img, 0x70 + 24, CLASS_DATA_OFF as u32);
    // map_list at 0x90: one item, the map list itself
    put_u32(&mut img, 0x90, 1);
    img[0x94..0x96].copy_from_slice(&0x1000u16.to_le_bytes());
    put_u32(&mut img, 0x98, 1);
    put_u32(&mut img, 0x9c, 0x90);
    img[CLASS_DATA_OFF..CLASS_DATA_OFF + class_data.len()].copy_from_slice(class_data);
    img.extend_from_slice(code);
    let len = img.len() as u32;
    put_u32(&mut img, 0x20, len); // file_size
    img
}

/// A `code_item` with `insns`, and with one try covering them and `handlers` as its
/// `encoded_catch_handler_list` if `handlers` is given.
fn code_item(insns: &[u16], handlers: Option<&[u8]>) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&1u16.to_le_bytes()); // registers_size
    out.extend_from_slice(&0u16.to_le_bytes()); // ins_size
    out.extend_from_slice(&0u16.to_le_bytes()); // outs_size
    out.extend_from_slice(&u16::from(handlers.is_some()).to_le_bytes()); // tries_size
    out.extend_from_slice(&0u32.to_le_bytes()); // debug_info_off
    out.extend_from_slice(&(insns.len() as u32).to_le_bytes());
    for w in insns {
        out.extend_from_slice(&w.to_le_bytes());
    }
    if let Some(handlers) = handlers {
        if insns.len() % 2 == 1 {
            out.extend_from_slice(&[0, 0]);
        }
        out.extend_from_slice(&0u32.to_le_bytes()); // start_addr
        out.extend_from_slice(&(insns.len() as u16).to_le_bytes()); // insn_count
        out.extend_from_slice(&0u16.to_le_bytes()); // handler_off
        out.extend_from_slice(handlers);
    }
    out
}

/// One direct method whose code is at [`CODE_OFF`].
fn one_direct_method() -> Vec<u8> {
    ulebs(&[0, 0, 1, 0, 0, 1, CODE_OFF])
}

const RETURN_VOID: u16 = 0x000e;

/// Parses `img` and decodes every method's instructions.
fn walk(img: &[u8]) -> DexResult<()> {
    let parser = DexParser::new(img)?;
    for class in parser.classes() {
        let data = parser.class_data(class)?;
        for m in data.direct_methods.iter().chain(&data.virtual_methods) {
            parser.method_instructions(m)?;
        }
    }
    Ok(())
}

/// Walks `img`, expecting an error and no allocation past [`MAX_ALLOC`].
fn assert_rejected(img: &[u8]) {
    LARGEST.with(|l| l.set(0));
    let result = walk(img);
    let largest = LARGEST.with(Cell::get);
    assert!(result.is_err(), "malformed image accepted");
    assert!(largest <= MAX_ALLOC, "allocated {largest} bytes");
}

#[test]
fn well_formed_image_walks() {
    let img = image(&one_direct_method(), &code_item(&[RETURN_VOID], None));
    walk(&img).unwrap();
    let handlers = ulebs(&[1, 1, 0, 0]); // one handler: one (type_idx 0, addr 0) pair
    let img = image(
        &one_direct_method(),
        &code_item(&[RETURN_VOID], Some(&handlers)),
    );
    walk(&img).unwrap();
}

#[test]
fn direct_method_code_off_out_of_bounds() {
    assert_rejected(&image(&ulebs(&[0, 0, 1, 0, 0, 1, 0x1_0000]), &[]));
}

#[test]
fn direct_method_code_off_misaligned() {
    let code = code_item(&[RETURN_VOID], None);
    assert_rejected(&image(&ulebs(&[0, 0, 1, 0, 0, 1, CODE_OFF + 2]), &code));
}

#[test]
fn virtual_method_code_off_out_of_bounds() {
    assert_rejected(&image(&ulebs(&[0, 0, 0, 1, 0, 1, 0x1_0000]), &[]));
}

#[test]
fn virtual_method_code_off_misaligned() {
    let code = code_item(&[RETURN_VOID], None);
    assert_rejected(&image(&ulebs(&[0, 0, 0, 1, 0, 1, CODE_OFF + 2]), &code));
}

#[test]
fn static_field_idx_diff_overflows() {
    assert_rejected(&image(&ulebs(&[2, 0, 0, 0, u32::MAX, 0, 1, 0]), &[]));
}

#[test]
fn instance_field_idx_diff_overflows() {
    assert_rejected(&image(&ulebs(&[0, 2, 0, 0, u32::MAX, 0, 1, 0]), &[]));
}

#[test]
fn direct_method_idx_diff_overflows() {
    assert_rejected(&image(&ulebs(&[0, 0, 2, 0, u32::MAX, 0, 0, 1, 0, 0]), &[]));
}

#[test]
fn virtual_method_idx_diff_overflows() {
    assert_rejected(&image(&ulebs(&[0, 0, 0, 2, u32::MAX, 0, 0, 1, 0, 0]), &[]));
}

#[test]
fn static_fields_size_huge() {
    assert_rejected(&image(&ulebs(&[u32::MAX, 0, 0, 0]), &[]));
}

#[test]
fn instance_fields_size_huge() {
    assert_rejected(&image(&ulebs(&[0, u32::MAX, 0, 0]), &[]));
}

#[test]
fn direct_methods_size_huge() {
    assert_rejected(&image(&ulebs(&[0, 0, u32::MAX, 0]), &[]));
}

#[test]
fn virtual_methods_size_huge() {
    assert_rejected(&image(&ulebs(&[0, 0, 0, u32::MAX]), &[]));
}

#[test]
fn catch_handler_list_size_huge() {
    let code = code_item(&[RETURN_VOID], Some(&ulebs(&[u32::MAX])));
    assert_rejected(&image(&one_direct_method(), &code));
}

#[test]
fn catch_handler_pair_count_huge() {
    let mut handlers = ulebs(&[1]);
    sleb(i32::MIN, &mut handlers);
    let code = code_item(&[RETURN_VOID], Some(&handlers));
    assert_rejected(&image(&one_direct_method(), &code));
}

#[test]
fn packed_switch_payload_size_past_insns() {
    let code = code_item(&[0x0100, 0xffff, 0, 0], None);
    assert_rejected(&image(&one_direct_method(), &code));
}

#[test]
fn packed_switch_payload_header_past_insns() {
    let code = code_item(&[0x0100], None);
    assert_rejected(&image(&one_direct_method(), &code));
}

#[test]
fn sparse_switch_payload_size_past_insns() {
    let code = code_item(&[0x0200, 0xffff], None);
    assert_rejected(&image(&one_direct_method(), &code));
}

#[test]
fn sparse_switch_payload_header_past_insns() {
    let code = code_item(&[0x0200], None);
    assert_rejected(&image(&one_direct_method(), &code));
}

#[test]
fn fill_array_data_payload_size_past_insns() {
    let code = code_item(&[0x0300, 0xffff, 0xffff, 0xffff], None);
    assert_rejected(&image(&one_direct_method(), &code));
}

#[test]
fn fill_array_data_payload_header_past_insns() {
    let code = code_item(&[0x0300, 1], None);
    assert_rejected(&image(&one_direct_method(), &code));
}

#[test]
fn instruction_past_insns() {
    // const-wide (format 51l) is five code units; insns holds only its first.
    let code = code_item(&[0x0018], None);
    assert_rejected(&image(&one_direct_method(), &code));
}

#[test]
fn ins_size_past_registers_size() {
    let mut code = code_item(&[RETURN_VOID], None);
    code[2..4].copy_from_slice(&2u16.to_le_bytes()); // ins_size 2 > registers_size 1
    assert_rejected(&image(&one_direct_method(), &code));
}
