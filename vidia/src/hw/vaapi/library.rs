//! libva, opened at run time.

use std::ffi::{c_char, c_int, c_uint, c_void};

use super::ffi::{
    VABufferID, VABufferType, VAConfigAttrib, VAEntrypoint, VAImage, VAImageFormat, VAImageID, VAProfile, VASurfaceID,
};

pub(super) type VADisplay = *mut c_void;
/// One of `VA_STATUS_...`.
pub(super) type VAStatus = c_int;
pub(super) type VAConfigID = u32;
pub(super) type VAContextID = u32;
type MessageCallback = Option<unsafe extern "C" fn(*mut c_void, *const c_char)>;

crate::hw::loading::functions! {
    main = "libva.so.2";
    drm = "libva-drm.so.2";
    {
        drm get_display = "vaGetDisplayDRM" (c_int) -> VADisplay;
        main initialize = "vaInitialize" (VADisplay, *mut c_int, *mut c_int) -> VAStatus;
        main terminate = "vaTerminate" (VADisplay) -> VAStatus;
        main set_info_callback = "vaSetInfoCallback" (VADisplay, MessageCallback, *mut c_void) -> MessageCallback;
        main vendor = "vaQueryVendorString" (VADisplay) -> *const c_char;
        main error_text = "vaErrorStr" (VAStatus) -> *const c_char;
        main max_entrypoints = "vaMaxNumEntrypoints" (VADisplay) -> c_int;
        main entrypoints = "vaQueryConfigEntrypoints" (VADisplay, VAProfile, *mut VAEntrypoint, *mut c_int) -> VAStatus;
        main attributes = "vaGetConfigAttributes" (VADisplay, VAProfile, VAEntrypoint, *mut VAConfigAttrib, c_int) -> VAStatus;
        main create_config = "vaCreateConfig" (VADisplay, VAProfile, VAEntrypoint, *mut VAConfigAttrib, c_int, *mut VAConfigID) -> VAStatus;
        main destroy_config = "vaDestroyConfig" (VADisplay, VAConfigID) -> VAStatus;
        main create_surfaces = "vaCreateSurfaces" (VADisplay, c_uint, c_uint, c_uint, *mut VASurfaceID, c_uint, *mut c_void, c_uint) -> VAStatus;
        main destroy_surfaces = "vaDestroySurfaces" (VADisplay, *mut VASurfaceID, c_int) -> VAStatus;
        main create_context = "vaCreateContext" (VADisplay, VAConfigID, c_int, c_int, c_int, *mut VASurfaceID, c_int, *mut VAContextID) -> VAStatus;
        main destroy_context = "vaDestroyContext" (VADisplay, VAContextID) -> VAStatus;
        main create_buffer = "vaCreateBuffer" (VADisplay, VAContextID, VABufferType, c_uint, c_uint, *mut c_void, *mut VABufferID) -> VAStatus;
        main destroy_buffer = "vaDestroyBuffer" (VADisplay, VABufferID) -> VAStatus;
        main begin_picture = "vaBeginPicture" (VADisplay, VAContextID, VASurfaceID) -> VAStatus;
        main render_picture = "vaRenderPicture" (VADisplay, VAContextID, *mut VABufferID, c_int) -> VAStatus;
        main end_picture = "vaEndPicture" (VADisplay, VAContextID) -> VAStatus;
        main sync_surface = "vaSyncSurface" (VADisplay, VASurfaceID) -> VAStatus;
        main create_image = "vaCreateImage" (VADisplay, *mut VAImageFormat, c_int, c_int, *mut VAImage) -> VAStatus;
        main get_image = "vaGetImage" (VADisplay, VASurfaceID, c_int, c_int, c_uint, c_uint, VAImageID) -> VAStatus;
        main put_image = "vaPutImage" (VADisplay, VASurfaceID, VAImageID, c_int, c_int, c_uint, c_uint, c_int, c_int, c_uint, c_uint) -> VAStatus;
        main derive_image = "vaDeriveImage" (VADisplay, VASurfaceID, *mut VAImage) -> VAStatus;
        main destroy_image = "vaDestroyImage" (VADisplay, VAImageID) -> VAStatus;
        main map_buffer = "vaMapBuffer" (VADisplay, VABufferID, *mut *mut c_void) -> VAStatus;
        main unmap_buffer = "vaUnmapBuffer" (VADisplay, VABufferID) -> VAStatus;
    }
}
