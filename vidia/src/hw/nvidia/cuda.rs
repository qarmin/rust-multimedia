//! CUDA, which NVDEC and NVENC need for a device and for its memory.

use std::{
    ffi::{CStr, c_char, c_int, c_uint, c_void},
    ptr,
};

use super::ffi::{CU_MEMORYTYPE_DEVICE, CU_MEMORYTYPE_HOST, CUDA_MEMCPY2D, CUDA_SUCCESS};
use crate::{
    decoders::common::error::Result,
    hw::{decoder::refused, plain::Plain},
};

#[cfg(windows)]
const LIBRARY: &str = "nvcuda.dll";
#[cfg(not(windows))]
const LIBRARY: &str = "libcuda.so.1";

/// One of `CUDA_ERROR_...`.
pub(super) type CUresult = c_uint;
type CUdevice = c_int;
type CUcontext = *mut c_void;

crate::hw::loading::functions! {
    cuda = LIBRARY;
    {
        cuda init = "cuInit" (c_uint) -> CUresult;
        cuda device_count = "cuDeviceGetCount" (*mut c_int) -> CUresult;
        cuda device = "cuDeviceGet" (*mut CUdevice, c_int) -> CUresult;
        cuda device_name = "cuDeviceGetName" (*mut c_char, c_int, CUdevice) -> CUresult;
        cuda retain_context = "cuDevicePrimaryCtxRetain" (*mut CUcontext, CUdevice) -> CUresult;
        cuda release_context = "cuDevicePrimaryCtxRelease" (CUdevice) -> CUresult;
        cuda push_context = "cuCtxPushCurrent_v2" (CUcontext) -> CUresult;
        cuda pop_context = "cuCtxPopCurrent_v2" (*mut CUcontext) -> CUresult;
        cuda copy = "cuMemcpy2D_v2" (*const CUDA_MEMCPY2D) -> CUresult;
        cuda error_name = "cuGetErrorName" (CUresult, *mut *const c_char) -> CUresult;
    }
}

fn check(functions: &Functions, status: CUresult, what: &str) -> Result<()> {
    if status == CUDA_SUCCESS {
        return Ok(());
    }
    let mut name = ptr::null();
    // SAFETY: the function writes a pointer to a constant text, or leaves it null.
    unsafe { (functions.error_name)(status, &raw mut name) };
    if name.is_null() {
        return Err(refused(format_args!("{what}: error {status}")));
    }
    // SAFETY: the text is constant and ends with a zero.
    let name = unsafe { CStr::from_ptr(name) };
    Err(refused(format_args!("{what}: {} ({status})", name.to_string_lossy())))
}

/// How many devices there are.
pub(super) fn count() -> Result<c_int> {
    let functions = functions()?;
    // SAFETY: it asks for nothing and may be called again.
    check(functions, unsafe { (functions.init)(0) }, "cuInit")?;
    let mut count = 0;
    // SAFETY: the place for the count is valid.
    let status = unsafe { (functions.device_count)(&raw mut count) };
    check(functions, status, "cuDeviceGetCount")?;
    Ok(count)
}

/// A device with its primary context, which it holds as long as it exists.
pub(super) struct Device {
    functions: &'static Functions,
    device: CUdevice,
    context: CUcontext,
}

// SAFETY: a context may be current on any thread, and it is made so only for the time of a call.
unsafe impl Send for Device {}
// SAFETY: as above; CUDA locks what threads share.
unsafe impl Sync for Device {}

impl Device {
    /// `number` is below [`count`], which has to be called before.
    pub(super) fn open(number: c_int) -> Result<Self> {
        let functions = functions()?;
        let mut device = 0;
        // SAFETY: the place for the device is valid.
        let status = unsafe { (functions.device)(&raw mut device, number) };
        check(functions, status, "cuDeviceGet")?;
        Self::retain(functions, device)
    }

    /// The same device once more, for one who may outlive this value.
    pub(super) fn share(&self) -> Result<Self> {
        Self::retain(self.functions, self.device)
    }

    fn retain(functions: &'static Functions, device: CUdevice) -> Result<Self> {
        let mut context = ptr::null_mut();
        // SAFETY: the device exists, and the context is given back when `Self` is dropped.
        let status = unsafe { (functions.retain_context)(&raw mut context, device) };
        check(functions, status, "cuDevicePrimaryCtxRetain")?;
        Ok(Self {
            functions,
            device,
            context,
        })
    }

    pub(super) fn check(&self, status: CUresult, what: &str) -> Result<()> {
        check(self.functions, status, what)
    }

    pub(super) fn name(&self) -> String {
        const SIZE: usize = 256;
        let mut name = [0_u8; SIZE];
        // SAFETY: there is room for so many bytes.
        let status = unsafe { (self.functions.device_name)(name.as_mut_ptr().cast(), SIZE as c_int, self.device) };
        let text = CStr::from_bytes_until_nul(&name).unwrap_or_default();
        if status == CUDA_SUCCESS {
            text.to_string_lossy().into_owned()
        } else {
            String::new()
        }
    }

    pub(super) const fn context(&self) -> *mut c_void {
        self.context
    }

    /// Makes the context current on this thread, as most calls want it, until the result is dropped.
    pub(super) fn enter(&self) -> Result<Current<'_>> {
        // SAFETY: the context is valid as long as the device.
        let status = unsafe { (self.functions.push_context)(self.context) };
        self.check(status, "cuCtxPushCurrent")?;
        Ok(Current { device: self })
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: it was retained once when `Self` was made.
        unsafe { (self.functions.release_context)(self.device) };
    }
}

#[must_use = "the context is current until this is dropped"]
pub(super) struct Current<'a> {
    device: &'a Device,
}

impl Current<'_> {
    /// Copies so many rows out of the memory of the device.
    ///
    /// # Safety
    ///
    /// `source` has to be memory of the device with `rows` rows of `pitch` bytes.
    pub(super) unsafe fn copy(&self, source: u64, pitch: usize, rows: usize, target: &mut Vec<u8>) -> Result<()> {
        target.resize(pitch * rows, 0);
        let mut copy = CUDA_MEMCPY2D::zeroed();
        copy.srcMemoryType = CU_MEMORYTYPE_DEVICE;
        copy.srcDevice = source;
        copy.srcPitch = pitch;
        copy.dstMemoryType = CU_MEMORYTYPE_HOST;
        copy.dstHost = target.as_mut_ptr().cast();
        copy.dstPitch = pitch;
        copy.WidthInBytes = pitch;
        copy.Height = rows;
        // SAFETY: the caller promises the source, and the target was given the same size.
        let status = unsafe { (self.device.functions.copy)(&raw const copy) };
        self.device.check(status, "cuMemcpy2D")
    }
}

impl Drop for Current<'_> {
    fn drop(&mut self) {
        let mut context = ptr::null_mut();
        // SAFETY: it takes back the context that `enter` pushed on this thread.
        unsafe { (self.device.functions.pop_context)(&raw mut context) };
    }
}
