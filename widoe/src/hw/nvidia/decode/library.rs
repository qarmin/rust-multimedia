//! nvcuvid, the library of NVDEC.

use std::ffi::{c_int, c_uint, c_void};

use crate::hw::nvidia::{
    cuda::CUresult,
    ffi::{CUVIDDECODECAPS, CUVIDDECODECREATEINFO, CUVIDGETDECODESTATUS, CUVIDPICPARAMS, CUVIDPROCPARAMS},
};

#[cfg(windows)]
const LIBRARY: &str = "nvcuvid.dll";
#[cfg(not(windows))]
const LIBRARY: &str = "libnvcuvid.so.1";

pub(super) type CUvideodecoder = *mut c_void;

crate::hw::loading::functions! {
    cuvid = LIBRARY;
    {
        cuvid capabilities = "cuvidGetDecoderCaps" (*mut CUVIDDECODECAPS) -> CUresult;
        cuvid create = "cuvidCreateDecoder" (*mut CUvideodecoder, *mut CUVIDDECODECREATEINFO) -> CUresult;
        cuvid destroy = "cuvidDestroyDecoder" (CUvideodecoder) -> CUresult;
        cuvid decode = "cuvidDecodePicture" (CUvideodecoder, *mut CUVIDPICPARAMS) -> CUresult;
        cuvid status = "cuvidGetDecodeStatus" (CUvideodecoder, c_int, *mut CUVIDGETDECODESTATUS) -> CUresult;
        cuvid map = "cuvidMapVideoFrame64" (CUvideodecoder, c_int, *mut u64, *mut c_uint, *mut CUVIDPROCPARAMS) -> CUresult;
        cuvid unmap = "cuvidUnmapVideoFrame64" (CUvideodecoder, u64) -> CUresult;
    }
}
