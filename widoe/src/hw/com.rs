//! Helpers around the COM objects of the crate `windows`.

use std::ffi::c_void;

use windows::core::{HRESULT, Interface};

use crate::{
    decoders::common::error::{Error, Result},
    hw::decoder::refused,
};

/// What to do with an error of `what`.
pub(crate) fn failed(what: &str) -> impl FnOnce(windows::core::Error) -> Error + '_ {
    move |error| refused(format_args!("{what}: {error}"))
}

/// An object that a function of the library makes.
///
/// # Safety
///
/// `create` has to put a new object with the interface `T` into the place it gets, or to fail.
pub(crate) unsafe fn created<T: Interface>(what: &str, create: impl FnOnce(*mut *mut c_void) -> HRESULT) -> Result<T> {
    let mut raw = std::ptr::null_mut();
    create(&raw mut raw).ok().map_err(failed(what))?;
    if raw.is_null() {
        return Err(refused(format_args!("{what} made nothing")));
    }
    // SAFETY: the caller promises the interface, and the reference that came with the object goes to the result.
    Ok(unsafe { T::from_raw(raw) })
}

/// What a method made that puts it into a place of its caller.
pub(crate) fn made<T>(what: &str, object: Option<T>) -> Result<T> {
    object.ok_or_else(|| refused(format_args!("{what} made nothing")))
}
