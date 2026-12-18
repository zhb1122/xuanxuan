//! Shared Apple CoreFoundation / CoreGraphics FFI declarations.
//!
//! Centralizing these symbols prevents cross-module `clashing_extern_declarations`
//! undefined behavior (e.g., `CFDataGetLength` / `CFDataGetBytePtr` previously
//! declared with incompatible pointer types across `capture.rs` and `encoder.rs`).

#![allow(non_camel_case_types, non_upper_case_globals)]

use std::ffi::c_void;
use std::os::raw::c_char;

pub type CFTypeRef = *const c_void;
pub type CFDataRef = *const c_void;
pub type CFStringRef = *const c_void;
pub type CFDictionaryRef = *const c_void;
pub type CFArrayRef = *const c_void;
pub type CFBooleanRef = *const c_void;
pub type CFNumberRef = *const c_void;

pub type CGError = i32;
pub type CGDirectDisplayID = u32;

pub const kCFNumberSInt32Type: isize = 3;
pub const kCFNumberSInt64Type: isize = 4;
pub const kCFNumberFloat32Type: isize = 5;
pub const kCFNumberFloat64Type: isize = 6;
pub const kCFStringEncodingUTF8: u32 = 0x0800_0100;

#[repr(C)]
pub struct ArrayCallbacks {
    pub version: isize,
    pub retain: *const c_void,
    pub release: *const c_void,
    pub description: *const c_void,
    pub equal: *const c_void,
}

#[repr(C)]
pub struct DictionaryKeys {
    pub version: isize,
    pub retain: *const c_void,
    pub release: *const c_void,
    pub description: *const c_void,
    pub equal: *const c_void,
    pub hash: *const c_void,
}

#[repr(C)]
pub struct DictionaryValues {
    pub version: isize,
    pub retain: *const c_void,
    pub release: *const c_void,
    pub description: *const c_void,
    pub equal: *const c_void,
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    pub static kCFTypeArrayCallBacks: ArrayCallbacks;
    pub static kCFTypeDictionaryKeyCallBacks: DictionaryKeys;
    pub static kCFTypeDictionaryValueCallBacks: DictionaryValues;
    pub static kCFBooleanTrue: CFTypeRef;
    pub static kCFBooleanFalse: CFTypeRef;

    pub fn CFRelease(cf: CFTypeRef);
    pub fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    pub fn CFDataGetBytePtr(data: CFDataRef) -> *const u8;
    pub fn CFDataGetLength(data: CFDataRef) -> isize;
    pub fn CFBooleanGetValue(value: CFTypeRef) -> u8;
    pub fn CFNumberCreate(alloc: CFTypeRef, kind: isize, val: *const c_void) -> CFNumberRef;
    pub fn CFNumberGetValue(num: CFTypeRef, kind: isize, val: *mut c_void) -> u8;
    pub fn CFStringCreateWithCString(
        alloc: CFTypeRef,
        c_str: *const c_char,
        encoding: u32,
    ) -> CFStringRef;
    pub fn CFArrayCreate(
        alloc: CFTypeRef,
        values: *const CFTypeRef,
        num_values: isize,
        callbacks: *const c_void,
    ) -> CFArrayRef;
    pub fn CFArrayGetCount(arr: CFArrayRef) -> isize;
    pub fn CFArrayGetValueAtIndex(arr: CFArrayRef, idx: isize) -> CFTypeRef;
    pub fn CFDictionaryGetValue(dict: CFDictionaryRef, key: CFTypeRef) -> CFTypeRef;
    pub fn CFDictionaryCreate(
        alloc: CFTypeRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        count: isize,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> CFDictionaryRef;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cfstring_and_cfnumber_roundtrip_via_shared_apple_ffi() {
        unsafe {
            let s = CFStringCreateWithCString(
                std::ptr::null(),
                b"AV1_Main_AutoLevel\0".as_ptr().cast(),
                kCFStringEncodingUTF8,
            );
            assert!(!s.is_null());
            let retained = CFRetain(s);
            assert_eq!(retained, s);
            CFRelease(retained);
            CFRelease(s);

            let input: i64 = 4_000_000;
            let num = CFNumberCreate(
                std::ptr::null(),
                kCFNumberSInt64Type,
                (&input as *const i64).cast(),
            );
            assert!(!num.is_null());
            let mut out: i64 = 0;
            assert_ne!(
                CFNumberGetValue(num, kCFNumberSInt64Type, (&mut out as *mut i64).cast()),
                0
            );
            assert_eq!(out, input);
            CFRelease(num);
        }
    }
}
