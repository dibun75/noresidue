//! Host memory that backs guest RAM.

use crate::ffi;
use crate::vm::VmError;
use std::ffi::c_void;
use std::ptr::{null_mut, NonNull};

/// An anonymous `mmap` region. The guest can write to it, but only inside
/// `Vm::run`, which holds `&mut Vm`, so no `&[u8]` from [`bytes`](Self::bytes)
/// is alive while that happens.
pub struct GuestRam {
    ptr: NonNull<u8>,
    len: usize,
}

impl GuestRam {
    /// `len` must be a non-zero multiple of the 16 KiB page size.
    pub fn new(len: usize) -> Result<Self, VmError> {
        // SAFETY: a fresh anonymous mapping aliases nothing.
        let ptr = unsafe {
            ffi::mmap(
                null_mut(),
                len,
                ffi::PROT_READ | ffi::PROT_WRITE,
                ffi::MAP_PRIVATE | ffi::MAP_ANON,
                -1,
                0,
            )
        };
        if ptr as isize == -1 {
            return Err(VmError::Host(std::io::Error::last_os_error()));
        }
        let ptr = NonNull::new(ptr.cast()).expect("mmap never returns null without MAP_FIXED");
        Ok(Self { ptr, len })
    }

    pub fn as_ptr(&self) -> *mut c_void {
        self.ptr.as_ptr().cast()
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn bytes(&self) -> &[u8] {
        // SAFETY: the mapping is `len` initialised (zero-filled) bytes.
        unsafe { std::slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
    }

    fn bytes_mut(&mut self) -> &mut [u8] {
        // SAFETY: as in `bytes`, and `&mut self` makes the borrow unique.
        unsafe { std::slice::from_raw_parts_mut(self.ptr.as_ptr(), self.len) }
    }

    /// Copies `src` in and makes it visible to guest instruction fetch.
    pub fn write(&mut self, offset: usize, src: &[u8]) {
        self.copy_from(offset, src);
        self.sync_icache(offset, src.len());
    }

    /// Copies `src` in without instruction cache maintenance.
    pub fn copy_from(&mut self, offset: usize, src: &[u8]) {
        self.bytes_mut()[offset..offset + src.len()].copy_from_slice(src);
    }

    /// Overwrites all of RAM without instruction cache maintenance.
    pub fn copy_all_from(&mut self, src: &[u8]) {
        self.bytes_mut().copy_from_slice(src);
    }

    /// Arm does not keep instruction caches coherent with stores, and any RAM
    /// page may hold guest code.
    pub fn sync_icache(&mut self, offset: usize, len: usize) {
        let range = &mut self.bytes_mut()[offset..offset + len];
        // SAFETY: cache maintenance over memory we own.
        unsafe { ffi::sys_icache_invalidate(range.as_mut_ptr().cast(), range.len()) }
    }
}

impl Drop for GuestRam {
    fn drop(&mut self) {
        // SAFETY: created by `mmap` with this length, and unmapped from the
        // guest already (see the field order of `Vm`).
        let ret = unsafe { ffi::munmap(self.as_ptr(), self.len) };
        debug_assert_eq!(ret, 0, "munmap");
    }
}
