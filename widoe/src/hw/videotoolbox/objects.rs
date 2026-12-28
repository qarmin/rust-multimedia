//! Objects of Core Foundation, and the place where a callback of the driver puts one.

use std::{
    ffi::{CStr, c_void},
    ptr,
    sync::{Arc, Condvar, Mutex, PoisonError},
    time::Duration,
};

use super::ffi::{
    ANY_LIBRARY, CF_NUMBER_SINT32, CFDictionaryCreate, CFNumberCreate, CFRelease, CFRetain, CFTypeRef, OSStatus, dlsym,
    kCFTypeDictionaryKeyCallBacks, kCFTypeDictionaryValueCallBacks,
};
use crate::{decoders::common::error::Result, hw::decoder::refused};

pub(super) fn check(status: OSStatus, what: &str) -> Result<()> {
    if status == 0 {
        Ok(())
    } else {
        Err(refused(format_args!("{what}: error {status}")))
    }
}

/// An object with one reference to it, which is given back when this is dropped.
pub(super) struct Owned(CFTypeRef);

// SAFETY: the count of references is atomic, and what is shared here is only read after it was made.
unsafe impl Send for Owned {}
// SAFETY: as above.
unsafe impl Sync for Owned {}

impl Owned {
    /// # Safety
    ///
    /// `object` is null, or a valid object with a reference that is given away.
    pub(super) unsafe fn new(object: CFTypeRef, what: &str) -> Result<Self> {
        if object.is_null() {
            Err(refused(format_args!("{what} gave nothing")))
        } else {
            Ok(Self(object))
        }
    }

    pub(super) const fn get(&self) -> CFTypeRef {
        self.0
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: one reference is ours.
        unsafe { CFRelease(self.0) };
    }
}

/// Holds its keys and values itself.
///
/// # Safety
///
/// All have to be valid objects.
pub(super) unsafe fn dictionary(entries: &[(CFTypeRef, CFTypeRef)]) -> Result<Owned> {
    let (keys, values): (Vec<_>, Vec<_>) = entries.iter().copied().unzip();
    // SAFETY: the caller promises valid objects, both lists have so many, and they are read before the call returns.
    unsafe {
        let object = CFDictionaryCreate(
            ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            entries.len() as isize,
            &raw const kCFTypeDictionaryKeyCallBacks,
            &raw const kCFTypeDictionaryValueCallBacks,
        );
        Owned::new(object, "CFDictionaryCreate")
    }
}

pub(super) fn number(value: u32) -> Result<Owned> {
    // SAFETY: the number has 32 bits and is read before the call returns.
    unsafe {
        let object = CFNumberCreate(ptr::null(), CF_NUMBER_SINT32, (&raw const value).cast());
        Owned::new(object, "CFNumberCreate")
    }
}

/// A constant text that older systems lack. Naming it in the program would keep it from starting there.
///
/// # Safety
///
/// `name` has to be that of a constant of the kind `CFStringRef`.
pub(super) unsafe fn newer_constant(name: &CStr) -> Option<CFTypeRef> {
    // SAFETY: the name ends with a zero, and the caller promises what lies there.
    unsafe {
        let place = dlsym(ANY_LIBRARY, name.as_ptr()).cast::<CFTypeRef>();
        place.as_ref().copied().filter(|object| !object.is_null())
    }
}

/// Where the driver puts what it made of one picture.
#[derive(Default)]
pub(super) struct Slot {
    outcome: Mutex<Option<Result<Owned, OSStatus>>>,
    arrived: Condvar,
}

impl Slot {
    /// One reference to the slot, as the callback gets it.
    pub(super) fn given_away(self: &Arc<Self>) -> *mut c_void {
        Arc::into_raw(Arc::clone(self)).cast_mut().cast()
    }

    /// Puts in what the callback was called with, and keeps the object with a reference of its own.
    ///
    /// # Safety
    ///
    /// `given` comes from [`given_away`](Self::given_away) and is used only once; `object` is null or valid.
    pub(super) unsafe fn deliver(given: *mut c_void, status: OSStatus, object: CFTypeRef) {
        // SAFETY: the caller promises where both come from.
        let (slot, outcome) = unsafe {
            let slot = Arc::from_raw(given.cast_const().cast::<Self>());
            let outcome = if status != 0 || object.is_null() {
                Err(status)
            } else {
                Ok(Owned(CFRetain(object)))
            };
            (slot, outcome)
        };
        *slot.outcome.lock().unwrap_or_else(PoisonError::into_inner) = Some(outcome);
        slot.arrived.notify_all();
    }

    /// What `read` makes of the object, once it is there; `None` when it does not come in this time.
    pub(super) fn wait<T>(&self, patience: Duration, read: impl FnOnce(&Owned) -> Result<T>) -> Option<Result<T>> {
        let outcome = self.outcome.lock().unwrap_or_else(PoisonError::into_inner);
        let (outcome, _) = self
            .arrived
            .wait_timeout_while(outcome, patience, |outcome| outcome.is_none())
            .unwrap_or_else(PoisonError::into_inner);
        outcome.as_ref().map(|outcome| match outcome {
            Ok(object) => read(object),
            Err(0) => Err(refused("the driver dropped a picture")),
            Err(status) => Err(refused(format_args!("a picture failed: error {status}"))),
        })
    }
}
