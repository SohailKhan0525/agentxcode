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
