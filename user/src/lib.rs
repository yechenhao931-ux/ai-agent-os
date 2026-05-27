#![no_std]
#![feature(linkage)]
#![feature(alloc_error_handler)]

#[macro_use]
pub mod console;
mod file;
mod io;
mod lang_items;
mod net;
mod sync;
mod syscall;
mod task;

extern crate alloc;
#[macro_use]
extern crate bitflags;

use alloc::vec::Vec;
use buddy_system_allocator::{Heap, LockedHeap};
use core::alloc::{GlobalAlloc, Layout};
use core::ptr::NonNull;
pub use file::*;
pub use io::*;
pub use net::*;
pub use sync::*;
use syscall::*;
pub use task::*;

const PAGE_SIZE: usize = 4096;
const USER_HEAP_INIT_SIZE: usize = 4096;
const USER_HEAP_GROW_SIZE: usize = 4096;

#[global_allocator]
static HEAP: SbrkHeap = SbrkHeap(LockedHeap::empty());

struct SbrkHeap(LockedHeap);

unsafe impl GlobalAlloc for SbrkHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let mut heap = self.0.lock();
        if let Ok(allocation) = heap.alloc(layout) {
            return allocation.as_ptr();
        }
        if grow_user_heap(&mut heap, layout.size().max(layout.align())) {
            heap.alloc(layout)
                .ok()
                .map_or(core::ptr::null_mut(), |allocation| allocation.as_ptr())
        } else {
            core::ptr::null_mut()
        }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if let Some(ptr) = NonNull::new(ptr) {
            self.0.lock().dealloc(ptr, layout);
        }
    }
}

fn init_user_heap() {
    let mut heap = HEAP.0.lock();
    if !grow_user_heap(&mut heap, USER_HEAP_INIT_SIZE) {
        panic!("failed to initialize sbrk heap");
    }
}

fn grow_user_heap(heap: &mut Heap, min_size: usize) -> bool {
    let size = align_up(min_size.max(USER_HEAP_GROW_SIZE), PAGE_SIZE);
    let start = sys_sbrk(size as isize);
    if start < 0 {
        return false;
    }
    unsafe {
        heap.add_to_heap(start as usize, start as usize + size);
    }
    true
}

fn align_up(value: usize, align: usize) -> usize {
    (value + align - 1) & !(align - 1)
}

#[alloc_error_handler]
pub fn handle_alloc_error(layout: core::alloc::Layout) -> ! {
    panic!("Heap allocation error, layout = {:?}", layout);
}

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.entry")]
pub extern "C" fn _start(argc: usize, argv: usize) -> ! {
    init_user_heap();
    let mut v: Vec<&'static str> = Vec::new();
    for i in 0..argc {
        let str_start =
            unsafe { ((argv + i * core::mem::size_of::<usize>()) as *const usize).read_volatile() };
        let len = (0usize..)
            .find(|i| unsafe { ((str_start + *i) as *const u8).read_volatile() == 0 })
            .unwrap();
        v.push(
            core::str::from_utf8(unsafe {
                core::slice::from_raw_parts(str_start as *const u8, len)
            })
            .unwrap(),
        );
    }
    exit(main(argc, v.as_slice()));
}

#[linkage = "weak"]
#[unsafe(no_mangle)]
fn main(_argc: usize, _argv: &[&str]) -> i32 {
    panic!("Cannot find main!");
}

#[macro_export]
macro_rules! vstore {
    ($var: expr, $value: expr) => {
        // unsafe { core::intrinsics::volatile_store($var_ref as *const _ as _, $value) }
        unsafe {
            core::ptr::write_volatile(core::ptr::addr_of_mut!($var), $value);
        }
    };
}

#[macro_export]
macro_rules! vload {
    ($var: expr) => {
        // unsafe { core::intrinsics::volatile_load($var_ref as *const _ as _) }
        unsafe { core::ptr::read_volatile(core::ptr::addr_of!($var)) }
    };
}

#[macro_export]
macro_rules! memory_fence {
    () => {
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst)
    };
}
