//! The library of NVENC, which gives a table of functions, and the numbers that its header computes with macros.

use std::{
    ffi::{c_char, c_int, c_void},
    sync::OnceLock,
};

use crate::{
    decoders::common::error::Result,
    hw::{
        decoder::refused,
        nvidia::ffi::{
            _NVENCSTATUS, GUID, NV_ENC_CAPS_PARAM, NV_ENC_CREATE_BITSTREAM_BUFFER, NV_ENC_CREATE_INPUT_BUFFER,
            NV_ENC_INITIALIZE_PARAMS, NV_ENC_LOCK_BITSTREAM, NV_ENC_LOCK_INPUT_BUFFER,
            NV_ENC_OPEN_ENCODE_SESSIONEX_PARAMS, NV_ENC_PIC_PARAMS, NV_ENC_PRESET_CONFIG, NV_ENC_RECONFIGURE_PARAMS,
            NV_ENC_SEQUENCE_PARAM_PAYLOAD, NV_ENC_SUCCESS, NV_ENC_TUNING_INFO, NV_ENCODE_API_FUNCTION_LIST,
            NVENCAPI_MAJOR_VERSION, NVENCAPI_MINOR_VERSION,
        },
        plain::Plain,
    },
};

#[cfg(windows)]
const LIBRARY: &str = "nvEncodeAPI64.dll";
#[cfg(not(windows))]
const LIBRARY: &str = "libnvidia-encode.so.1";

pub(super) type Status = _NVENCSTATUS;
/// A session.
pub(super) type Handle = *mut c_void;

pub(super) const API_VERSION: u32 = NVENCAPI_MAJOR_VERSION | (NVENCAPI_MINOR_VERSION << 24);

/// Versions of the structures, `NV_ENC_..._VER`. Those of the larger ones have the highest bit set.
pub(super) mod version {
    use super::API_VERSION;

    const LARGE: u32 = 1 << 31;

    const fn of(number: u32) -> u32 {
        const MARK: u32 = 0x7 << 28;
        API_VERSION | (number << 16) | MARK
    }

    pub(in crate::hw::nvidia::encode) const CAPS: u32 = of(1);
    pub(in crate::hw::nvidia::encode) const INPUT_BUFFER: u32 = of(2);
    pub(in crate::hw::nvidia::encode) const BITSTREAM_BUFFER: u32 = of(1);
    pub(in crate::hw::nvidia::encode) const RATE: u32 = of(1);
    pub(in crate::hw::nvidia::encode) const CONFIG: u32 = of(9) | LARGE;
    pub(in crate::hw::nvidia::encode) const INITIALIZE: u32 = of(7) | LARGE;
    pub(in crate::hw::nvidia::encode) const RECONFIGURE: u32 = of(2) | LARGE;
    pub(in crate::hw::nvidia::encode) const PRESET: u32 = of(5) | LARGE;
    pub(in crate::hw::nvidia::encode) const PICTURE: u32 = of(7) | LARGE;
    pub(in crate::hw::nvidia::encode) const LOCK_BITSTREAM: u32 = of(2) | LARGE;
    pub(in crate::hw::nvidia::encode) const LOCK_INPUT: u32 = of(1);
    pub(in crate::hw::nvidia::encode) const SEQUENCE: u32 = of(1);
    pub(in crate::hw::nvidia::encode) const SESSION: u32 = of(1);
    pub(super) const FUNCTIONS: u32 = of(2);
}

mod entry {
    use super::{LIBRARY, NV_ENCODE_API_FUNCTION_LIST, Status};

    crate::hw::loading::functions! {
        nvenc = LIBRARY;
        {
            nvenc newest_version = "NvEncodeAPIGetMaxSupportedVersion" (*mut u32) -> Status;
            nvenc create = "NvEncodeAPICreateInstance" (*mut NV_ENCODE_API_FUNCTION_LIST) -> Status;
        }
    }
}

/// Gives the pointers of the table their types. The signatures have to be those of the header.
macro_rules! table {
    ($($field:ident = $entry:ident ($($argument:ty),*) -> $result:ty;)*) => {
        pub(super) struct Table {
            $(pub(super) $field: unsafe extern "system" fn($($argument),*) -> $result,)*
        }

        impl Table {
            fn of(list: &NV_ENCODE_API_FUNCTION_LIST) -> Result<Self, String> {
                Ok(Self {
                    $($field: {
                        if list.$entry.is_null() {
                            return Err(concat!("the driver lacks ", stringify!($entry)).to_owned());
                        }
                        // SAFETY: the driver filled in a pointer to a function that the header declares so.
                        unsafe {
                            std::mem::transmute::<*mut c_void, unsafe extern "system" fn($($argument),*) -> $result>(
                                list.$entry,
                            )
                        }
                    },)*
                })
            }
        }
    };
}

table! {
    open = nvEncOpenEncodeSessionEx (*mut NV_ENC_OPEN_ENCODE_SESSIONEX_PARAMS, *mut Handle) -> Status;
    close = nvEncDestroyEncoder (Handle) -> Status;
    codec_count = nvEncGetEncodeGUIDCount (Handle, *mut u32) -> Status;
    codecs = nvEncGetEncodeGUIDs (Handle, *mut GUID, u32, *mut u32) -> Status;
    ability = nvEncGetEncodeCaps (Handle, GUID, *mut NV_ENC_CAPS_PARAM, *mut c_int) -> Status;
    preset = nvEncGetEncodePresetConfigEx (Handle, GUID, GUID, NV_ENC_TUNING_INFO, *mut NV_ENC_PRESET_CONFIG) -> Status;
    initialize = nvEncInitializeEncoder (Handle, *mut NV_ENC_INITIALIZE_PARAMS) -> Status;
    reconfigure = nvEncReconfigureEncoder (Handle, *mut NV_ENC_RECONFIGURE_PARAMS) -> Status;
    headers = nvEncGetSequenceParams (Handle, *mut NV_ENC_SEQUENCE_PARAM_PAYLOAD) -> Status;
    create_input = nvEncCreateInputBuffer (Handle, *mut NV_ENC_CREATE_INPUT_BUFFER) -> Status;
    destroy_input = nvEncDestroyInputBuffer (Handle, *mut c_void) -> Status;
    lock_input = nvEncLockInputBuffer (Handle, *mut NV_ENC_LOCK_INPUT_BUFFER) -> Status;
    unlock_input = nvEncUnlockInputBuffer (Handle, *mut c_void) -> Status;
    create_output = nvEncCreateBitstreamBuffer (Handle, *mut NV_ENC_CREATE_BITSTREAM_BUFFER) -> Status;
    destroy_output = nvEncDestroyBitstreamBuffer (Handle, *mut c_void) -> Status;
    lock_output = nvEncLockBitstream (Handle, *mut NV_ENC_LOCK_BITSTREAM) -> Status;
    unlock_output = nvEncUnlockBitstream (Handle, *mut c_void) -> Status;
    encode = nvEncEncodePicture (Handle, *mut NV_ENC_PIC_PARAMS) -> Status;
    last_error = nvEncGetLastErrorString (Handle) -> *const c_char;
}

fn load(entry: &entry::Functions) -> Result<Table, String> {
    /// The library tells versions as the major number and four bits of the minor one.
    const MINOR_BITS: u32 = 4;
    let mut newest = 0;
    // SAFETY: the place for the number is valid.
    let status = unsafe { (entry.newest_version)(&raw mut newest) };
    let needed = NVENCAPI_MAJOR_VERSION << MINOR_BITS | NVENCAPI_MINOR_VERSION;
    if status != NV_ENC_SUCCESS || newest < needed {
        let (major, minor) = (newest >> MINOR_BITS, newest & ((1 << MINOR_BITS) - 1));
        return Err(format!(
            "the driver has version {major}.{minor} of NVENC, but {NVENCAPI_MAJOR_VERSION}.{NVENCAPI_MINOR_VERSION} is needed"
        ));
    }
    let mut list = NV_ENCODE_API_FUNCTION_LIST::zeroed();
    list.version = version::FUNCTIONS;
    // SAFETY: the structure has the size that its version tells.
    let status = unsafe { (entry.create)(&raw mut list) };
    if status != NV_ENC_SUCCESS {
        return Err(format!("NvEncodeAPICreateInstance: error {status}"));
    }
    Table::of(&list)
}

/// Loaded when it is needed for the first time.
pub(super) fn table() -> Result<&'static Table> {
    static TABLE: OnceLock<Result<Table, String>> = OnceLock::new();
    let entry = entry::functions()?;
    TABLE.get_or_init(|| load(entry)).as_ref().map_err(refused)
}

#[cfg(test)]
mod tests {
    use super::version;

    /// The values that the macros of the header give.
    #[test]
    fn versions_are_those_of_the_header() {
        assert_eq!(version::SESSION, 0x7001_000D);
        assert_eq!(version::FUNCTIONS, 0x7002_000D);
        assert_eq!(version::CONFIG, 0xF009_000D);
    }
}
