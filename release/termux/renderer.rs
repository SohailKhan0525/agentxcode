//! C ABI adapters for the statically linked OpenTUI renderer on Android.
//! Keep the symbols private to this executable. No extra shared libraries.
#![no_std]

use core::ffi::{c_int, c_void};
use core::num::FpCategory;

unsafe extern "C" {
    fn __errno() -> *mut c_int;
    fn memcmp(a: *const c_void, b: *const c_void, size: usize) -> c_int;
}

#[unsafe(no_mangle)]
pub extern "C" fn __errno_location() -> *mut c_int {
    // SAFETY: Bionic's equivalent returns the current thread's errno pointer.
    unsafe { __errno() }
}

/// # Safety
/// Both input regions must be readable for `size` bytes, as for memcmp.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bcmp(a: *const c_void, b: *const c_void, size: usize) -> c_int {
    // SAFETY: The caller satisfies the same bounds as memcmp.
    unsafe { memcmp(a, b, size) }
}

fn category(value: FpCategory) -> c_int {
    match value {
        FpCategory::Nan => 0,
        FpCategory::Infinite => 1,
        FpCategory::Zero => 2,
        FpCategory::Subnormal => 3,
        FpCategory::Normal => 4,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn __fpclassify(x: f64) -> c_int {
    category(x.classify())
}

#[unsafe(no_mangle)]
pub extern "C" fn __fpclassifyf(x: f32) -> c_int {
    category(x.classify())
}

// OpenTUI's clipboard worker uses non-blocking joins. Bionic keeps the TID
// until the kernel clears it at thread exit. Only reap a completed worker.
unsafe extern "C" {
    fn pthread_gettid_np(thread: usize) -> c_int;
    fn pthread_join(thread: usize, result: *mut *mut c_void) -> c_int;
}

/// # Safety
/// The worker must be joinable and exclusively owned by this caller.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_tryjoin_np(thread: usize, result: *mut *mut c_void) -> c_int {
    // SAFETY: The owner retains the join handle through this entire operation.
    match unsafe { pthread_gettid_np(thread) } {
        0 => unsafe { pthread_join(thread, result) },
        -1 => 3, // ESRCH
        _ => 16, // EBUSY
    }
}

// The renderer also references optional libc operations added after API 29.
// Ask the system for those functions at runtime, just as NDK clients do on
// older devices. ENOSYS lets the renderer use its portable fallbacks.
#[link(name = "dl")]
unsafe extern "C" {
    fn dlsym(handle: *mut c_void, symbol: *const core::ffi::c_char) -> *mut c_void;
}

macro_rules! optional {
    ($name:ident, $symbol:literal, ($($arg:ident: $ty:ty),+) -> $ret:ty) => {
        /// # Safety
        /// Arguments must satisfy the corresponding libc contract.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name($($arg: $ty),+) -> $ret {
            // SAFETY: On 64-bit Bionic, RTLD_DEFAULT is null. The linker redirects
            // static references only, so this lookup resolves the original symbol.
            let address = unsafe { dlsym(core::ptr::null_mut(), $symbol.as_ptr()) };
            if address.is_null() {
                unsafe { *__errno() = 38 };
                return -1;
            }
            // SAFETY: These signatures match Bionic for both 64-bit Android targets.
            let call: unsafe extern "C" fn($($ty),+) -> $ret = unsafe { core::mem::transmute(address) };
            unsafe { call($($arg),+) }
        }
    };
}
optional!(__wrap_memfd_create, c"memfd_create", (name: *const u8, flags: u32) -> c_int);
optional!(__wrap_statx, c"statx", (dir: c_int, path: *const u8, flags: c_int, mask: u32, out: *mut c_void) -> c_int);
optional!(__wrap_copy_file_range, c"copy_file_range", (from: c_int, src: *mut i64, to: c_int, dst: *mut i64, len: usize, flags: u32) -> isize);
