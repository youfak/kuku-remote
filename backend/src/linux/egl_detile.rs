//! Zero-build-dep headless `EGL/GLES2` (`dlopen`) GPU DMA-BUF modifier detiler,
//! `DMA_BUF_IOCTL_SYNC` linear `mmap` fallback, 10-bit pixel conversion, and cursor blending.

#[cfg(target_os = "linux")]
use std::collections::HashMap;
#[cfg(target_os = "linux")]
use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
#[cfg(target_os = "linux")]
use std::ptr;
#[cfg(target_os = "linux")]
use std::sync::atomic::AtomicBool;
#[cfg(any(target_os = "linux", test))]
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(target_os = "linux")]
use std::sync::{Mutex, OnceLock, mpsc};
#[cfg(target_os = "linux")]
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use super::drm_uapi::{DRM_FORMAT_MOD_INVALID, DRM_FORMAT_MOD_LINEAR};
use super::drm_uapi::{
    DRM_FORMAT_ABGR8888, DRM_FORMAT_ABGR2101010, DRM_FORMAT_ARGB8888, DRM_FORMAT_ARGB2101010,
    DRM_FORMAT_XBGR8888, DRM_FORMAT_XBGR2101010, DRM_FORMAT_XRGB8888, DRM_FORMAT_XRGB2101010,
};

#[cfg(target_os = "linux")]
#[derive(Debug, Clone)]
pub struct DmaBufDesc {
    pub width: u32,
    pub height: u32,
    pub fourcc: u32,
    pub num_planes: usize,
    pub fds: [i32; 4],
    pub offsets: [u32; 4],
    pub pitches: [u32; 4],
    pub modifiers: [u64; 4],
    pub has_modifiers: bool,
    pub crop: Option<(u32, u32, u32, u32)>,
}

#[derive(Debug, Clone)]
pub struct CursorOverlayDesc {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Computes even target `(out_w, out_h)` bounded by `max_short_edge` (or returns `(w, h)` when `0`).
#[cfg(target_os = "linux")]
pub fn compute_scaled_output_dims(w: u32, h: u32, max_short_edge: u32) -> (u32, u32) {
    if max_short_edge == 0 || w == 0 || h == 0 {
        return (w, h);
    }
    let short_edge = w.min(h);
    if short_edge <= max_short_edge {
        return (w, h);
    }
    let scale = f64::from(max_short_edge) / f64::from(short_edge);
    let dw = (((f64::from(w) * scale).round() as u32) & !1).max(160);
    let dh = (((f64::from(h) * scale).round() as u32) & !1).max(160);
    if dw >= w && dh >= h {
        (w, h)
    } else {
        (dw, dh)
    }
}

/// Alpha-composites an RGBA8888 cursor bitmap onto an RGBA8888 frame buffer with optional
/// scaling (`target_w x target_h`), edge clipping, and premultiplied or straight source-over blending.
pub fn blend_rgba_cursor_scaled(
    frame_w: u32,
    frame_h: u32,
    frame_rgba: &mut [u8],
    cursor: &CursorOverlayDesc,
    premultiplied: bool,
    target_w: u32,
    target_h: u32,
) {
    if cursor.width == 0
        || cursor.height == 0
        || frame_w == 0
        || frame_h == 0
        || target_w == 0
        || target_h == 0
    {
        return;
    }
    let expected_frame = (frame_w as usize)
        .saturating_mul(frame_h as usize)
        .saturating_mul(4);
    let expected_cur = (cursor.width as usize)
        .saturating_mul(cursor.height as usize)
        .saturating_mul(4);
    if frame_rgba.len() < expected_frame || cursor.rgba.len() < expected_cur {
        return;
    }

    for dy_rel in 0..target_h as i32 {
        let dy = cursor.y + dy_rel;
        if dy < 0 || dy >= frame_h as i32 {
            continue;
        }
        let sy = ((dy_rel as u64) * u64::from(cursor.height) / u64::from(target_h))
            .min(u64::from(cursor.height - 1)) as usize;
        for dx_rel in 0..target_w as i32 {
            let dx = cursor.x + dx_rel;
            if dx < 0 || dx >= frame_w as i32 {
                continue;
            }
            let sx = ((dx_rel as u64) * u64::from(cursor.width) / u64::from(target_w))
                .min(u64::from(cursor.width - 1)) as usize;
            let soff = (sy * (cursor.width as usize) + sx) * 4;
            let sr = u32::from(cursor.rgba[soff]);
            let sg = u32::from(cursor.rgba[soff + 1]);
            let sb = u32::from(cursor.rgba[soff + 2]);
            let sa = u32::from(cursor.rgba[soff + 3]);
            if sa == 0 && (!premultiplied || (sr == 0 && sg == 0 && sb == 0)) {
                continue;
            }
            let doff = ((dy as usize) * (frame_w as usize) + (dx as usize)) * 4;
            if sa == 255 {
                frame_rgba[doff] = sr as u8;
                frame_rgba[doff + 1] = sg as u8;
                frame_rgba[doff + 2] = sb as u8;
                frame_rgba[doff + 3] = 255;
            } else {
                let inv = 255 - sa;
                let dr = u32::from(frame_rgba[doff]);
                let dg = u32::from(frame_rgba[doff + 1]);
                let db = u32::from(frame_rgba[doff + 2]);
                if premultiplied {
                    frame_rgba[doff] = sr.saturating_add((dr * inv + 127) / 255).min(255) as u8;
                    frame_rgba[doff + 1] =
                        sg.saturating_add((dg * inv + 127) / 255).min(255) as u8;
                    frame_rgba[doff + 2] =
                        sb.saturating_add((db * inv + 127) / 255).min(255) as u8;
                } else {
                    frame_rgba[doff] = ((sr * sa + dr * inv + 127) / 255) as u8;
                    frame_rgba[doff + 1] = ((sg * sa + dg * inv + 127) / 255) as u8;
                    frame_rgba[doff + 2] = ((sb * sa + db * inv + 127) / 255) as u8;
                }
                frame_rgba[doff + 3] = 255;
            }
        }
    }
}

/// Alpha-composites a native-resolution premultiplied Linux cursor bitmap onto an RGBA8888 frame.
#[cfg(test)]
pub fn blend_rgba_cursor_onto_frame(
    frame_w: u32,
    frame_h: u32,
    frame_rgba: &mut [u8],
    cursor: &CursorOverlayDesc,
) {
    blend_rgba_cursor_scaled(
        frame_w,
        frame_h,
        frame_rgba,
        cursor,
        true,
        cursor.width,
        cursor.height,
    );
}

/// Converts one linear row from a DRM FourCC format into RGBA8888 (`alpha = 255` or `keep_alpha`).
pub fn convert_linear_fourcc_row_to_rgba(
    fourcc: u32,
    src_row: &[u8],
    dst_row: &mut [u8],
    width: usize,
    keep_alpha: bool,
) -> bool {
    let needed = width.saturating_mul(4);
    if src_row.len() < needed || dst_row.len() < needed {
        return false;
    }
    match fourcc {
        DRM_FORMAT_XRGB8888 | DRM_FORMAT_ARGB8888 => {
            if keep_alpha && fourcc == DRM_FORMAT_ARGB8888 {
                // Little-endian memory layout: [B, G, R, A]
                for i in 0..width {
                    let s = i * 4;
                    dst_row[s] = src_row[s + 2];
                    dst_row[s + 1] = src_row[s + 1];
                    dst_row[s + 2] = src_row[s];
                    dst_row[s + 3] = src_row[s + 3];
                }
            } else {
                crate::desktop_host::bgra_to_rgba_u32(&src_row[..needed], &mut dst_row[..needed]);
            }
            true
        }
        DRM_FORMAT_XBGR8888 | DRM_FORMAT_ABGR8888 => {
            // Little-endian memory layout: [R, G, B, X/A]
            if keep_alpha && fourcc == DRM_FORMAT_ABGR8888 {
                dst_row[..needed].copy_from_slice(&src_row[..needed]);
            } else {
                for i in 0..width {
                    let s = i * 4;
                    dst_row[s] = src_row[s];
                    dst_row[s + 1] = src_row[s + 1];
                    dst_row[s + 2] = src_row[s + 2];
                    dst_row[s + 3] = 255;
                }
            }
            true
        }
        DRM_FORMAT_XRGB2101010 | DRM_FORMAT_ARGB2101010 => {
            for i in 0..width {
                let s = i * 4;
                let px = u32::from_le_bytes([
                    src_row[s],
                    src_row[s + 1],
                    src_row[s + 2],
                    src_row[s + 3],
                ]);
                let r = ((px >> 20) & 0x3FF) >> 2;
                let g = ((px >> 10) & 0x3FF) >> 2;
                let b = (px & 0x3FF) >> 2;
                dst_row[s] = r as u8;
                dst_row[s + 1] = g as u8;
                dst_row[s + 2] = b as u8;
                dst_row[s + 3] = if keep_alpha && fourcc == DRM_FORMAT_ARGB2101010 {
                    (((px >> 30) & 0x3) * 85) as u8
                } else {
                    255
                };
            }
            true
        }
        DRM_FORMAT_XBGR2101010 | DRM_FORMAT_ABGR2101010 => {
            for i in 0..width {
                let s = i * 4;
                let px = u32::from_le_bytes([
                    src_row[s],
                    src_row[s + 1],
                    src_row[s + 2],
                    src_row[s + 3],
                ]);
                let b = ((px >> 20) & 0x3FF) >> 2;
                let g = ((px >> 10) & 0x3FF) >> 2;
                let r = (px & 0x3FF) >> 2;
                dst_row[s] = r as u8;
                dst_row[s + 1] = g as u8;
                dst_row[s + 2] = b as u8;
                dst_row[s + 3] = if keep_alpha && fourcc == DRM_FORMAT_ABGR2101010 {
                    (((px >> 30) & 0x3) * 85) as u8
                } else {
                    255
                };
            }
            true
        }
        _ => false,
    }
}

// ============================================================================
// Dynamic `libEGL.so.1` + `libGLESv2.so.2` + `libgbm.so.1` (`linux`)
// ============================================================================

#[cfg(target_os = "linux")]
mod egl_sys {
    use super::*;

    pub type EglDisplay = *mut c_void;
    pub type EglContext = *mut c_void;
    pub type EglSurface = *mut c_void;
    pub type EglImageKhr = *mut c_void;
    pub type EglDeviceExt = *mut c_void;

    pub const EGL_NONE: c_int = 0x3038;
    pub const EGL_TRUE: c_uint = 1;
    pub const EGL_OPENGL_ES2_BIT: c_int = 0x0004;
    pub const EGL_RENDERABLE_TYPE: c_int = 0x3040;
    pub const EGL_SURFACE_TYPE: c_int = 0x3033;
    pub const EGL_PBUFFER_BIT: c_int = 0x0001;
    pub const EGL_CONTEXT_CLIENT_VERSION: c_int = 0x3098;
    pub const EGL_OPENGL_ES_API: c_uint = 0x30A0;

    pub const EGL_PLATFORM_GBM_KHR: c_uint = 0x31D7;
    pub const EGL_PLATFORM_DEVICE_EXT: c_uint = 0x313F;
    pub const EGL_PLATFORM_SURFACELESS_MESA: c_uint = 0x31DD;
    pub const EGL_VENDOR: c_int = 0x3053;
    pub const EGL_DRM_DEVICE_FILE_EXT: c_int = 0x3233;
    pub const EGL_DRM_RENDER_NODE_FILE_EXT: c_int = 0x3377;

    pub const EGL_LINUX_DMA_BUF_EXT: c_uint = 0x3270;
    pub const EGL_WIDTH: c_int = 0x3057;
    pub const EGL_HEIGHT: c_int = 0x3056;
    pub const EGL_LINUX_DRM_FOURCC_EXT: c_int = 0x3271;
    pub const EGL_DMA_BUF_PLANE0_FD_EXT: c_int = 0x3272;
    pub const EGL_DMA_BUF_PLANE0_OFFSET_EXT: c_int = 0x3273;
    pub const EGL_DMA_BUF_PLANE0_PITCH_EXT: c_int = 0x3274;
    pub const EGL_DMA_BUF_PLANE1_FD_EXT: c_int = 0x3275;
    pub const EGL_DMA_BUF_PLANE1_OFFSET_EXT: c_int = 0x3276;
    pub const EGL_DMA_BUF_PLANE1_PITCH_EXT: c_int = 0x3277;
    pub const EGL_DMA_BUF_PLANE2_FD_EXT: c_int = 0x3278;
    pub const EGL_DMA_BUF_PLANE2_OFFSET_EXT: c_int = 0x3279;
    pub const EGL_DMA_BUF_PLANE2_PITCH_EXT: c_int = 0x327A;
    pub const EGL_DMA_BUF_PLANE3_FD_EXT: c_int = 0x3440;
    pub const EGL_DMA_BUF_PLANE3_OFFSET_EXT: c_int = 0x3441;
    pub const EGL_DMA_BUF_PLANE3_PITCH_EXT: c_int = 0x3442;
    pub const EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT: c_int = 0x3443;
    pub const EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT: c_int = 0x3444;
    pub const EGL_DMA_BUF_PLANE1_MODIFIER_LO_EXT: c_int = 0x3445;
    pub const EGL_DMA_BUF_PLANE1_MODIFIER_HI_EXT: c_int = 0x3446;
    pub const EGL_DMA_BUF_PLANE2_MODIFIER_LO_EXT: c_int = 0x3447;
    pub const EGL_DMA_BUF_PLANE2_MODIFIER_HI_EXT: c_int = 0x3448;
    pub const EGL_DMA_BUF_PLANE3_MODIFIER_LO_EXT: c_int = 0x3449;
    pub const EGL_DMA_BUF_PLANE3_MODIFIER_HI_EXT: c_int = 0x344A;

    pub const GL_TEXTURE_2D: c_uint = 0x0DE1;
    pub const GL_TEXTURE_EXTERNAL_OES: c_uint = 0x8D65;
    pub const GL_RGBA: c_uint = 0x1908;
    pub const GL_UNSIGNED_BYTE: c_uint = 0x1401;
    pub const GL_COLOR_ATTACHMENT0: c_uint = 0x8CE0;
    pub const GL_FRAMEBUFFER: c_uint = 0x8D40;
    pub const GL_FRAMEBUFFER_COMPLETE: c_uint = 0x8CD5;
    pub const GL_FRAGMENT_SHADER: c_uint = 0x8B30;
    pub const GL_VERTEX_SHADER: c_uint = 0x8B31;
    pub const GL_COMPILE_STATUS: c_uint = 0x8B81;
    pub const GL_LINK_STATUS: c_uint = 0x8B82;
    pub const GL_LINEAR: c_int = 0x2601;
    pub const GL_NEAREST: c_int = 0x2600;
    pub const GL_CLAMP_TO_EDGE: c_int = 0x812F;
    pub const GL_TEXTURE_MIN_FILTER: c_uint = 0x2801;
    pub const GL_TEXTURE_MAG_FILTER: c_uint = 0x2800;
    pub const GL_TEXTURE_WRAP_S: c_uint = 0x2802;
    pub const GL_TEXTURE_WRAP_T: c_uint = 0x2803;
    pub const GL_TRIANGLE_STRIP: c_uint = 0x0005;
    pub const GL_FLOAT: c_uint = 0x1406;

    pub struct EglGlesLib {
        pub egl_get_display: unsafe extern "C" fn(*mut c_void) -> EglDisplay,
        pub egl_initialize: unsafe extern "C" fn(EglDisplay, *mut c_int, *mut c_int) -> c_uint,
        pub egl_terminate: unsafe extern "C" fn(EglDisplay) -> c_uint,
        pub egl_bind_api: unsafe extern "C" fn(c_uint) -> c_uint,
        pub egl_choose_config:
            unsafe extern "C" fn(EglDisplay, *const c_int, *mut *mut c_void, c_int, *mut c_int) -> c_uint,
        pub egl_create_context:
            unsafe extern "C" fn(EglDisplay, *mut c_void, EglContext, *const c_int) -> EglContext,
        pub egl_destroy_context: unsafe extern "C" fn(EglDisplay, EglContext) -> c_uint,
        pub egl_create_pbuffer_surface:
            unsafe extern "C" fn(EglDisplay, *mut c_void, *const c_int) -> EglSurface,
        pub egl_destroy_surface: unsafe extern "C" fn(EglDisplay, EglSurface) -> c_uint,
        pub egl_make_current:
            unsafe extern "C" fn(EglDisplay, EglSurface, EglSurface, EglContext) -> c_uint,
        pub egl_query_string: unsafe extern "C" fn(EglDisplay, c_int) -> *const c_char,
        pub egl_get_platform_display_ext: Option<
            unsafe extern "C" fn(c_uint, *mut c_void, *const c_int) -> EglDisplay,
        >,
        pub egl_query_devices_ext:
            Option<unsafe extern "C" fn(c_int, *mut EglDeviceExt, *mut c_int) -> c_uint>,
        pub egl_query_device_string_ext:
            Option<unsafe extern "C" fn(EglDeviceExt, c_int) -> *const c_char>,
        pub egl_create_image_khr: Option<
            unsafe extern "C" fn(EglDisplay, EglContext, c_uint, *mut c_void, *const c_int) -> EglImageKhr,
        >,
        pub egl_destroy_image_khr: Option<unsafe extern "C" fn(EglDisplay, EglImageKhr) -> c_uint>,
        pub egl_query_dmabuf_modifiers_ext: Option<
            unsafe extern "C" fn(
                EglDisplay,
                c_int,
                c_int,
                *mut u64,
                *mut c_uint,
                *mut c_int,
            ) -> c_uint,
        >,
        pub gbm_create_device: Option<unsafe extern "C" fn(c_int) -> *mut c_void>,
        pub gbm_device_destroy: Option<unsafe extern "C" fn(*mut c_void)>,

        pub gl_egl_image_target_texture2d_oes:
            Option<unsafe extern "C" fn(c_uint, EglImageKhr)>,
        pub gl_gen_textures: unsafe extern "C" fn(c_int, *mut c_uint),
        pub gl_delete_textures: unsafe extern "C" fn(c_int, *const c_uint),
        pub gl_bind_texture: unsafe extern "C" fn(c_uint, c_uint),
        pub gl_tex_parameter_i: unsafe extern "C" fn(c_uint, c_uint, c_int),
        pub gl_tex_image_2d: unsafe extern "C" fn(
            c_uint,
            c_int,
            c_int,
            c_int,
            c_int,
            c_int,
            c_uint,
            c_uint,
            *const c_void,
        ),
        pub gl_gen_framebuffers: unsafe extern "C" fn(c_int, *mut c_uint),
        pub gl_delete_framebuffers: unsafe extern "C" fn(c_int, *const c_uint),
        pub gl_bind_framebuffer: unsafe extern "C" fn(c_uint, c_uint),
        pub gl_framebuffer_texture_2d:
            unsafe extern "C" fn(c_uint, c_uint, c_uint, c_uint, c_int),
        pub gl_check_framebuffer_status: unsafe extern "C" fn(c_uint) -> c_uint,
        pub gl_viewport: unsafe extern "C" fn(c_int, c_int, c_int, c_int),
        pub gl_create_shader: unsafe extern "C" fn(c_uint) -> c_uint,
        pub gl_shader_source:
            unsafe extern "C" fn(c_uint, c_int, *const *const c_char, *const c_int),
        pub gl_compile_shader: unsafe extern "C" fn(c_uint),
        pub gl_get_shader_iv: unsafe extern "C" fn(c_uint, c_uint, *mut c_int),
        pub gl_delete_shader: unsafe extern "C" fn(c_uint),
        pub gl_create_program: unsafe extern "C" fn() -> c_uint,
        pub gl_attach_shader: unsafe extern "C" fn(c_uint, c_uint),
        pub gl_link_program: unsafe extern "C" fn(c_uint),
        pub gl_get_program_iv: unsafe extern "C" fn(c_uint, c_uint, *mut c_int),
        pub gl_use_program: unsafe extern "C" fn(c_uint),
        pub gl_delete_program: unsafe extern "C" fn(c_uint),
        pub gl_get_attrib_location: unsafe extern "C" fn(c_uint, *const c_char) -> c_int,
        pub gl_get_uniform_location: unsafe extern "C" fn(c_uint, *const c_char) -> c_int,
        pub gl_uniform1i: unsafe extern "C" fn(c_int, c_int),
        pub gl_uniform1f: unsafe extern "C" fn(c_int, f32),
        pub gl_uniform4f: unsafe extern "C" fn(c_int, f32, f32, f32, f32),
        pub gl_active_texture: unsafe extern "C" fn(c_uint),
        pub gl_enable_vertex_attrib_array: unsafe extern "C" fn(c_uint),
        pub gl_vertex_attrib_pointer:
            unsafe extern "C" fn(c_uint, c_int, c_uint, u8, c_int, *const c_void),
        pub gl_draw_arrays: unsafe extern "C" fn(c_uint, c_int, c_int),
        pub gl_read_pixels:
            unsafe extern "C" fn(c_int, c_int, c_int, c_int, c_uint, c_uint, *mut c_void),
        pub gl_get_error: unsafe extern "C" fn() -> c_uint,
    }

    static EGL_GLES_LIB: OnceLock<Option<EglGlesLib>> = OnceLock::new();

    unsafe fn proc_sym<T: Copy>(
        gpa: unsafe extern "C" fn(*const c_char) -> *const c_void,
        name: &CStr,
    ) -> Option<T> {
        let p = unsafe { gpa(name.as_ptr()) };
        if p.is_null() {
            None
        } else {
            Some(unsafe { std::mem::transmute_copy::<*const c_void, T>(&p) })
        }
    }

    impl EglGlesLib {
        pub fn load() -> Option<&'static Self> {
            EGL_GLES_LIB
                .get_or_init(|| unsafe {
                    let egl_h = super::super::sys_dl::open_any(&[c"libEGL.so.1", c"libEGL.so"]);
                    let gl_h =
                        super::super::sys_dl::open_any(&[c"libGLESv2.so.2", c"libGLESv2.so"]);
                    if egl_h.is_null() || gl_h.is_null() {
                        return None;
                    }
                    let gbm_h = super::super::sys_dl::open_any(&[c"libgbm.so.1", c"libgbm.so"]);
                    let gpa: unsafe extern "C" fn(*const c_char) -> *const c_void =
                        super::super::sys_dl::load_sym(egl_h, c"eglGetProcAddress")?;

                    Some(Self {
                        egl_get_display: super::super::sys_dl::load_sym(egl_h, c"eglGetDisplay")?,
                        egl_initialize: super::super::sys_dl::load_sym(egl_h, c"eglInitialize")?,
                        egl_terminate: super::super::sys_dl::load_sym(egl_h, c"eglTerminate")?,
                        egl_bind_api: super::super::sys_dl::load_sym(egl_h, c"eglBindAPI")?,
                        egl_choose_config: super::super::sys_dl::load_sym(
                            egl_h,
                            c"eglChooseConfig",
                        )?,
                        egl_create_context: super::super::sys_dl::load_sym(
                            egl_h,
                            c"eglCreateContext",
                        )?,
                        egl_destroy_context: super::super::sys_dl::load_sym(
                            egl_h,
                            c"eglDestroyContext",
                        )?,
                        egl_create_pbuffer_surface: super::super::sys_dl::load_sym(
                            egl_h,
                            c"eglCreatePbufferSurface",
                        )?,
                        egl_destroy_surface: super::super::sys_dl::load_sym(
                            egl_h,
                            c"eglDestroySurface",
                        )?,
                        egl_make_current: super::super::sys_dl::load_sym(
                            egl_h,
                            c"eglMakeCurrent",
                        )?,
                        egl_query_string: super::super::sys_dl::load_sym(
                            egl_h,
                            c"eglQueryString",
                        )?,
                        egl_get_platform_display_ext: proc_sym(gpa, c"eglGetPlatformDisplayEXT")
                            .or_else(|| {
                                super::super::sys_dl::load_sym(egl_h, c"eglGetPlatformDisplayEXT")
                            }),
                        egl_query_devices_ext: proc_sym(gpa, c"eglQueryDevicesEXT"),
                        egl_query_device_string_ext: proc_sym(gpa, c"eglQueryDeviceStringEXT"),
                        egl_create_image_khr: proc_sym(gpa, c"eglCreateImageKHR"),
                        egl_destroy_image_khr: proc_sym(gpa, c"eglDestroyImageKHR"),
                        egl_query_dmabuf_modifiers_ext: proc_sym(
                            gpa,
                            c"eglQueryDmaBufModifiersEXT",
                        ),
                        gbm_create_device: super::super::sys_dl::load_sym(
                            gbm_h,
                            c"gbm_create_device",
                        ),
                        gbm_device_destroy: super::super::sys_dl::load_sym(
                            gbm_h,
                            c"gbm_device_destroy",
                        ),

                        gl_egl_image_target_texture2d_oes: proc_sym(
                            gpa,
                            c"glEGLImageTargetTexture2DOES",
                        ),
                        gl_gen_textures: super::super::sys_dl::load_sym(gl_h, c"glGenTextures")?,
                        gl_delete_textures: super::super::sys_dl::load_sym(
                            gl_h,
                            c"glDeleteTextures",
                        )?,
                        gl_bind_texture: super::super::sys_dl::load_sym(gl_h, c"glBindTexture")?,
                        gl_tex_parameter_i: super::super::sys_dl::load_sym(
                            gl_h,
                            c"glTexParameteri",
                        )?,
                        gl_tex_image_2d: super::super::sys_dl::load_sym(gl_h, c"glTexImage2D")?,
                        gl_gen_framebuffers: super::super::sys_dl::load_sym(
                            gl_h,
                            c"glGenFramebuffers",
                        )?,
                        gl_delete_framebuffers: super::super::sys_dl::load_sym(
                            gl_h,
                            c"glDeleteFramebuffers",
                        )?,
                        gl_bind_framebuffer: super::super::sys_dl::load_sym(
                            gl_h,
                            c"glBindFramebuffer",
                        )?,
                        gl_framebuffer_texture_2d: super::super::sys_dl::load_sym(
                            gl_h,
                            c"glFramebufferTexture2D",
                        )?,
                        gl_check_framebuffer_status: super::super::sys_dl::load_sym(
                            gl_h,
                            c"glCheckFramebufferStatus",
                        )?,
                        gl_viewport: super::super::sys_dl::load_sym(gl_h, c"glViewport")?,
                        gl_create_shader: super::super::sys_dl::load_sym(gl_h, c"glCreateShader")?,
                        gl_shader_source: super::super::sys_dl::load_sym(gl_h, c"glShaderSource")?,
                        gl_compile_shader: super::super::sys_dl::load_sym(
                            gl_h,
                            c"glCompileShader",
                        )?,
                        gl_get_shader_iv: super::super::sys_dl::load_sym(gl_h, c"glGetShaderiv")?,
                        gl_delete_shader: super::super::sys_dl::load_sym(gl_h, c"glDeleteShader")?,
                        gl_create_program: super::super::sys_dl::load_sym(
                            gl_h,
                            c"glCreateProgram",
                        )?,
                        gl_attach_shader: super::super::sys_dl::load_sym(gl_h, c"glAttachShader")?,
                        gl_link_program: super::super::sys_dl::load_sym(gl_h, c"glLinkProgram")?,
                        gl_get_program_iv: super::super::sys_dl::load_sym(
                            gl_h,
                            c"glGetProgramiv",
                        )?,
                        gl_use_program: super::super::sys_dl::load_sym(gl_h, c"glUseProgram")?,
                        gl_delete_program: super::super::sys_dl::load_sym(
                            gl_h,
                            c"glDeleteProgram",
                        )?,
                        gl_get_attrib_location: super::super::sys_dl::load_sym(
                            gl_h,
                            c"glGetAttribLocation",
                        )?,
                        gl_get_uniform_location: super::super::sys_dl::load_sym(
                            gl_h,
                            c"glGetUniformLocation",
                        )?,
                        gl_uniform1i: super::super::sys_dl::load_sym(gl_h, c"glUniform1i")?,
                        gl_uniform1f: super::super::sys_dl::load_sym(gl_h, c"glUniform1f")?,
                        gl_uniform4f: super::super::sys_dl::load_sym(gl_h, c"glUniform4f")?,
                        gl_active_texture: super::super::sys_dl::load_sym(
                            gl_h,
                            c"glActiveTexture",
                        )?,
                        gl_enable_vertex_attrib_array: super::super::sys_dl::load_sym(
                            gl_h,
                            c"glEnableVertexAttribArray",
                        )?,
                        gl_vertex_attrib_pointer: super::super::sys_dl::load_sym(
                            gl_h,
                            c"glVertexAttribPointer",
                        )?,
                        gl_draw_arrays: super::super::sys_dl::load_sym(gl_h, c"glDrawArrays")?,
                        gl_read_pixels: super::super::sys_dl::load_sym(gl_h, c"glReadPixels")?,
                        gl_get_error: super::super::sys_dl::load_sym(gl_h, c"glGetError")?,
                    })
                })
                .as_ref()
        }
    }
}

#[cfg(target_os = "linux")]
struct EglCurrentGuard<'a> {
    lib: &'a egl_sys::EglGlesLib,
    dpy: egl_sys::EglDisplay,
}

#[cfg(target_os = "linux")]
impl Drop for EglCurrentGuard<'_> {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.lib.egl_make_current)(
                self.dpy,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            );
        }
    }
}

#[cfg(target_os = "linux")]
struct EglContextState {
    lib: &'static egl_sys::EglGlesLib,
    dpy: egl_sys::EglDisplay,
    ctx: egl_sys::EglContext,
    surface: egl_sys::EglSurface,
    gbm_dev: *mut c_void,
    gbm_fd: c_int,
    supports_modifiers: bool,
    program: c_uint,
    attr_pos: c_int,
    attr_uv: c_int,
    u_keep_alpha: c_int,
    u_uv_rect: c_int,
    src_tex: c_uint,
    fbo: c_uint,
    fbo_tex: c_uint,
    fbo_w: u32,
    fbo_h: u32,
}

#[cfg(target_os = "linux")]
unsafe impl Send for EglContextState {}

#[cfg(target_os = "linux")]
impl Drop for EglContextState {
    fn drop(&mut self) {
        unsafe {
            let made_current = !self.dpy.is_null()
                && !self.ctx.is_null()
                && (self.lib.egl_make_current)(self.dpy, self.surface, self.surface, self.ctx)
                    == egl_sys::EGL_TRUE;
            if made_current {
                if self.fbo != 0 {
                    (self.lib.gl_delete_framebuffers)(1, &self.fbo);
                }
                if self.fbo_tex != 0 {
                    (self.lib.gl_delete_textures)(1, &self.fbo_tex);
                }
                if self.src_tex != 0 {
                    (self.lib.gl_delete_textures)(1, &self.src_tex);
                }
                if self.program != 0 {
                    (self.lib.gl_delete_program)(self.program);
                }
                let _ = (self.lib.egl_make_current)(
                    self.dpy,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                );
            }
            if !self.surface.is_null() && !self.dpy.is_null() {
                let _ = (self.lib.egl_destroy_surface)(self.dpy, self.surface);
            }
            if !self.ctx.is_null() && !self.dpy.is_null() {
                (self.lib.egl_destroy_context)(self.dpy, self.ctx);
            }
            if !self.dpy.is_null() {
                (self.lib.egl_terminate)(self.dpy);
            }
            if !self.gbm_dev.is_null()
                && let Some(destroy_fn) = self.lib.gbm_device_destroy
            {
                destroy_fn(self.gbm_dev);
            }
            if self.gbm_fd >= 0 {
                let _ = libc::close(self.gbm_fd);
            }
        }
    }
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn select_preferred_drm_card_from_entries(
    entries: &[(String, bool, Option<String>)],
) -> Option<String> {
    let is_nvidia = |drv: &Option<String>| {
        drv.as_deref()
            .is_some_and(|d| d.eq_ignore_ascii_case("nvidia") || d.eq_ignore_ascii_case("nvidia-drm"))
    };
    // 1. Prefer a connected non-NVIDIA display card (Intel i915/xe or AMD amdgpu on Optimus).
    if let Some((card, _, _)) = entries
        .iter()
        .find(|(_, connected, drv)| *connected && !is_nvidia(drv))
    {
        return Some(card.clone());
    }
    // 2. Next prefer any connected display card (single-GPU NVIDIA desktops).
    if let Some((card, _, _)) = entries.iter().find(|(_, connected, _)| *connected) {
        return Some(card.clone());
    }
    // 3. Fallback when connector sysfs status is unavailable: pick non-NVIDIA Mesa card.
    if let Some((card, _, _)) = entries
        .iter()
        .find(|(_, _, drv)| drv.is_some() && !is_nvidia(drv))
    {
        return Some(card.clone());
    }
    None
}

#[cfg(target_os = "linux")]
fn read_drm_node_driver_name(node_name: &str) -> Option<String> {
    let link = std::fs::read_link(format!("/sys/class/drm/{node_name}/device/driver")).ok()?;
    link.file_name()?.to_str().map(str::to_owned)
}

#[cfg(target_os = "linux")]
fn is_nvidia_drm_device_path(path: &str) -> bool {
    let Some(name) = std::path::Path::new(path).file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    read_drm_node_driver_name(name)
        .is_some_and(|d| d.eq_ignore_ascii_case("nvidia") || d.eq_ignore_ascii_case("nvidia-drm"))
}

#[cfg(target_os = "linux")]
fn detect_primary_display_drm_card() -> Option<String> {
    let dir = std::fs::read_dir("/sys/class/drm").ok()?;
    let mut cards: Vec<(u32, String)> = Vec::new();
    for entry in dir.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(rest) = name.strip_prefix("card")
            && !rest.is_empty()
            && !rest.contains('-')
            && let Ok(idx) = rest.parse::<u32>()
        {
            cards.push((idx, name));
        }
    }
    cards.sort_by_key(|(idx, _)| *idx);

    let mut entries: Vec<(String, bool, Option<String>)> = Vec::with_capacity(cards.len());
    for (_, card) in cards {
        let prefix = format!("{card}-");
        let mut connected = false;
        if let Ok(subs) = std::fs::read_dir("/sys/class/drm") {
            for sub in subs.flatten() {
                let sname = sub.file_name().to_string_lossy().into_owned();
                if sname.starts_with(&prefix)
                    && let Ok(status) = std::fs::read_to_string(sub.path().join("status"))
                    && status.trim().eq_ignore_ascii_case("connected")
                {
                    connected = true;
                    break;
                }
            }
        }
        let drv = read_drm_node_driver_name(&card);
        entries.push((card, connected, drv));
    }
    select_preferred_drm_card_from_entries(&entries).map(|card| format!("/dev/dri/{card}"))
}

#[cfg(target_os = "linux")]
fn resolve_card_render_node(card_hint: &str) -> Option<String> {
    let card_name = std::path::Path::new(card_hint).file_name()?.to_str()?;
    if card_name.starts_with("renderD") {
        return Some(format!("/dev/dri/{card_name}"));
    }
    let target_dev = std::fs::canonicalize(format!("/sys/class/drm/{card_name}/device")).ok()?;
    for idx in 128..=135 {
        let cand_sys = format!("/sys/class/drm/renderD{idx}/device");
        if std::fs::canonicalize(cand_sys).ok().as_ref() == Some(&target_dev) {
            return Some(format!("/dev/dri/renderD{idx}"));
        }
    }
    None
}

#[cfg(target_os = "linux")]
impl EglContextState {
    fn try_open_display(
        lib: &'static egl_sys::EglGlesLib,
        dpy: egl_sys::EglDisplay,
        gbm_dev: *mut c_void,
        gbm_fd: c_int,
    ) -> Option<Self> {
        use egl_sys::*;
        if dpy.is_null() {
            if !gbm_dev.is_null()
                && let Some(destroy_fn) = lib.gbm_device_destroy
            {
                unsafe { destroy_fn(gbm_dev) };
            }
            if gbm_fd >= 0 {
                unsafe { libc::close(gbm_fd) };
            }
            return None;
        }
        let mut major = 0;
        let mut minor = 0;
        if unsafe { (lib.egl_initialize)(dpy, &mut major, &mut minor) } != EGL_TRUE {
            unsafe { (lib.egl_terminate)(dpy) };
            if !gbm_dev.is_null()
                && let Some(destroy_fn) = lib.gbm_device_destroy
            {
                unsafe { destroy_fn(gbm_dev) };
            }
            if gbm_fd >= 0 {
                unsafe { libc::close(gbm_fd) };
            }
            return None;
        }

        let _ = unsafe { (lib.egl_bind_api)(EGL_OPENGL_ES_API) };

        let mut cfg = ptr::null_mut();
        let mut num_cfg = 0;
        let pbuf_cfg_attribs = [
            EGL_SURFACE_TYPE,
            EGL_PBUFFER_BIT,
            EGL_RENDERABLE_TYPE,
            EGL_OPENGL_ES2_BIT,
            EGL_NONE,
        ];
        let mut ok_cfg = unsafe {
            (lib.egl_choose_config)(dpy, pbuf_cfg_attribs.as_ptr(), &mut cfg, 1, &mut num_cfg)
        } == EGL_TRUE
            && num_cfg > 0
            && !cfg.is_null();

        if !ok_cfg {
            let generic_attribs = [EGL_RENDERABLE_TYPE, EGL_OPENGL_ES2_BIT, EGL_NONE];
            ok_cfg = unsafe {
                (lib.egl_choose_config)(dpy, generic_attribs.as_ptr(), &mut cfg, 1, &mut num_cfg)
            } == EGL_TRUE
                && num_cfg > 0
                && !cfg.is_null();
        }
        if !ok_cfg {
            cfg = ptr::null_mut();
        }

        let ctx_attribs = [EGL_CONTEXT_CLIENT_VERSION, 2, EGL_NONE];
        let ctx = unsafe { (lib.egl_create_context)(dpy, cfg, ptr::null_mut(), ctx_attribs.as_ptr()) };
        if ctx.is_null() {
            unsafe { (lib.egl_terminate)(dpy) };
            if !gbm_dev.is_null()
                && let Some(destroy_fn) = lib.gbm_device_destroy
            {
                unsafe { destroy_fn(gbm_dev) };
            }
            if gbm_fd >= 0 {
                unsafe { libc::close(gbm_fd) };
            }
            return None;
        }

        // Prefer surfaceless makeCurrent; fall back to 1x1 pbuffer when surfaceless is unsupported.
        let mut surface: EglSurface = ptr::null_mut();
        let mut made = unsafe { (lib.egl_make_current)(dpy, ptr::null_mut(), ptr::null_mut(), ctx) }
            == EGL_TRUE;
        if !made && !cfg.is_null() {
            let pbuf_attribs = [EGL_WIDTH, 1, EGL_HEIGHT, 1, EGL_NONE];
            let pb = unsafe { (lib.egl_create_pbuffer_surface)(dpy, cfg, pbuf_attribs.as_ptr()) };
            if !pb.is_null() {
                if unsafe { (lib.egl_make_current)(dpy, pb, pb, ctx) } == EGL_TRUE {
                    surface = pb;
                    made = true;
                } else {
                    unsafe {
                        let _ = (lib.egl_destroy_surface)(dpy, pb);
                    }
                }
            }
        }
        if !made {
            unsafe {
                (lib.egl_destroy_context)(dpy, ctx);
                (lib.egl_terminate)(dpy);
            }
            if !gbm_dev.is_null()
                && let Some(destroy_fn) = lib.gbm_device_destroy
            {
                unsafe { destroy_fn(gbm_dev) };
            }
            if gbm_fd >= 0 {
                unsafe { libc::close(gbm_fd) };
            }
            return None;
        }

        // Construct `Self` immediately so any error exit runs `Drop` cleanly (zero resource leaks).
        let mut state = Self {
            lib,
            dpy,
            ctx,
            surface,
            gbm_dev,
            gbm_fd,
            supports_modifiers: false,
            program: 0,
            attr_pos: -1,
            attr_uv: -1,
            u_keep_alpha: -1,
            u_uv_rect: -1,
            src_tex: 0,
            fbo: 0,
            fbo_tex: 0,
            fbo_w: 0,
            fbo_h: 0,
        };
        let _cur_guard = EglCurrentGuard { lib, dpy };

        let exts_ptr = unsafe { (lib.egl_query_string)(dpy, 0x3055) }; // EGL_EXTENSIONS
        let exts = if exts_ptr.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(exts_ptr) }
                .to_string_lossy()
                .into_owned()
        };
        if !exts.contains("EGL_EXT_image_dma_buf_import") {
            return None;
        }
        state.supports_modifiers = exts.contains("EGL_EXT_image_dma_buf_import_modifiers");
        let vendor_ptr = unsafe { (lib.egl_query_string)(dpy, egl_sys::EGL_VENDOR) };
        let vendor = if vendor_ptr.is_null() {
            "unknown".to_owned()
        } else {
            unsafe { CStr::from_ptr(vendor_ptr) }
                .to_string_lossy()
                .into_owned()
        };
        set_last_egl_vendor(&vendor);

        let (program, attr_pos, attr_uv, u_keep_alpha, u_uv_rect) =
            Self::compile_quad_program(lib)?;
        state.program = program;
        state.attr_pos = attr_pos;
        state.attr_uv = attr_uv;
        state.u_keep_alpha = u_keep_alpha;
        state.u_uv_rect = u_uv_rect;

        unsafe {
            (lib.gl_gen_textures)(1, &mut state.src_tex);
            (lib.gl_gen_framebuffers)(1, &mut state.fbo);
            (lib.gl_gen_textures)(1, &mut state.fbo_tex);
        }
        tracing::info!(
            vendor = %vendor,
            supports_modifiers = state.supports_modifiers,
            "Initialized headless Linux EGL detile context"
        );
        Some(state)
    }

    fn open_gbm_path(
        lib: &'static egl_sys::EglGlesLib,
        path: &str,
    ) -> Option<Self> {
        let gbm_create = lib.gbm_create_device?;
        let get_plat = lib.egl_get_platform_display_ext?;
        let cpath = std::ffi::CString::new(path).ok()?;
        let fd = unsafe { libc::open(cpath.as_ptr(), libc::O_RDWR | libc::O_CLOEXEC) };
        if fd < 0 {
            return None;
        }
        if std::path::Path::new(path)
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("card"))
        {
            super::drm_capture::drop_drm_master_best_effort(fd, path);
        }
        let dev = unsafe { gbm_create(fd) };
        if dev.is_null() {
            unsafe { libc::close(fd) };
            return None;
        }
        let cand_dpy = unsafe { get_plat(egl_sys::EGL_PLATFORM_GBM_KHR, dev, ptr::null()) };
        Self::try_open_display(lib, cand_dpy, dev, fd)
    }

    fn open_for_card(card_hint: Option<&str>) -> Option<Self> {
        use egl_sys::*;
        let lib = EglGlesLib::load()?;
        let _create_img = lib.egl_create_image_khr?;
        let _destroy_img = lib.egl_destroy_image_khr?;
        let _gl_img_tex = lib.gl_egl_image_target_texture2d_oes?;

        let env_override = std::env::var("KUKU_EGL_DRM_DEVICE")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let effective_card_owned = env_override
            .or_else(|| card_hint.map(str::to_owned))
            .or_else(detect_primary_display_drm_card);
        let effective_card = effective_card_owned.as_deref();
        let render_hint = effective_card.and_then(resolve_card_render_node);

        let mut other_mesa_devs = Vec::new();
        let mut other_nvidia_devs = Vec::new();

        // 1. Prefer EGL_PLATFORM_DEVICE_EXT strictly matching effective primary display GPU.
        if let (Some(q_devs), Some(q_str), Some(get_plat)) = (
            lib.egl_query_devices_ext,
            lib.egl_query_device_string_ext,
            lib.egl_get_platform_display_ext,
        ) {
            let mut devices = [ptr::null_mut(); 16];
            let mut count = 0;
            if unsafe { q_devs(16, devices.as_mut_ptr(), &mut count) } == EGL_TRUE && count > 0 {
                let n = (count as usize).min(16);
                let mut exact = Vec::new();
                for &dev in &devices[..n] {
                    let card_ptr = unsafe { q_str(dev, EGL_DRM_DEVICE_FILE_EXT) };
                    let card_file = if card_ptr.is_null() {
                        None
                    } else {
                        Some(unsafe { CStr::from_ptr(card_ptr) }.to_string_lossy().into_owned())
                    };
                    let rnd_ptr = unsafe { q_str(dev, EGL_DRM_RENDER_NODE_FILE_EXT) };
                    let render_file = if rnd_ptr.is_null() {
                        None
                    } else {
                        Some(unsafe { CStr::from_ptr(rnd_ptr) }.to_string_lossy().into_owned())
                    };
                    let matches_effective = effective_card.is_some_and(|h| {
                        card_file.as_deref() == Some(h) || render_file.as_deref() == Some(h)
                    }) || render_hint.as_deref().is_some_and(|r| {
                        card_file.as_deref() == Some(r) || render_file.as_deref() == Some(r)
                    });
                    if matches_effective {
                        exact.push(dev);
                    } else {
                        let any_path = render_file.as_deref().or(card_file.as_deref());
                        if let Some(p) = any_path
                            && !is_nvidia_drm_device_path(p)
                        {
                            other_mesa_devs.push(dev);
                        } else {
                            other_nvidia_devs.push(dev);
                        }
                    }
                }
                for dev in exact {
                    let dpy = unsafe { get_plat(EGL_PLATFORM_DEVICE_EXT, dev, ptr::null()) };
                    if let Some(st) = Self::try_open_display(lib, dpy, ptr::null_mut(), -1) {
                        return Some(st);
                    }
                }
            }
        }

        // 2. Try GBM directly on the detected display card/render node before unrelated devices
        // (avoids NVIDIA EGL vendor hijacking when glvnd enumerates dGPU before i915/amdgpu).
        if let Some(ref rh) = render_hint
            && let Some(st) = Self::open_gbm_path(lib, rh)
        {
            return Some(st);
        }
        if let Some(h) = effective_card
            && render_hint.as_deref() != Some(h)
            && let Some(st) = Self::open_gbm_path(lib, h)
        {
            return Some(st);
        }

        // 3. Fallback: other Mesa EGL devices first, then GBM render nodes (non-NVIDIA first).
        if let Some(get_plat) = lib.egl_get_platform_display_ext {
            for dev in other_mesa_devs {
                let dpy = unsafe { get_plat(EGL_PLATFORM_DEVICE_EXT, dev, ptr::null()) };
                if let Some(st) = Self::try_open_display(lib, dpy, ptr::null_mut(), -1) {
                    return Some(st);
                }
            }
        }
        let mut fallback_gbm: Vec<String> = (128..=135)
            .map(|idx| format!("/dev/dri/renderD{idx}"))
            .filter(|p| {
                render_hint.as_deref() != Some(p.as_str())
                    && effective_card != Some(p.as_str())
            })
            .collect();
        fallback_gbm.sort_by_key(|p| u8::from(is_nvidia_drm_device_path(p)));
        for path in fallback_gbm {
            if let Some(st) = Self::open_gbm_path(lib, &path) {
                return Some(st);
            }
        }

        // 4. Last-resort fallbacks: remaining EGL devices (e.g. NVIDIA single GPU) / surfaceless.
        if let Some(get_plat) = lib.egl_get_platform_display_ext {
            for dev in other_nvidia_devs {
                let dpy = unsafe { get_plat(EGL_PLATFORM_DEVICE_EXT, dev, ptr::null()) };
                if let Some(st) = Self::try_open_display(lib, dpy, ptr::null_mut(), -1) {
                    return Some(st);
                }
            }
            let dpy =
                unsafe { get_plat(EGL_PLATFORM_SURFACELESS_MESA, ptr::null_mut(), ptr::null()) };
            if let Some(st) = Self::try_open_display(lib, dpy, ptr::null_mut(), -1) {
                return Some(st);
            }
        }
        let dpy = unsafe { (lib.egl_get_display)(ptr::null_mut()) };
        Self::try_open_display(lib, dpy, ptr::null_mut(), -1)
    }

    fn compile_quad_program(
        lib: &egl_sys::EglGlesLib,
    ) -> Option<(c_uint, c_int, c_int, c_int, c_int)> {
        use egl_sys::*;
        let vs_src = c"attribute vec2 a_pos;
attribute vec2 a_uv;
uniform vec4 u_uv_rect;
varying vec2 v_uv;
void main() {
    v_uv = u_uv_rect.xy + a_uv * u_uv_rect.zw;
    gl_Position = vec4(a_pos, 0.0, 1.0);
}";
        let fs_src = c"#extension GL_OES_EGL_image_external : require
precision mediump float;
varying vec2 v_uv;
uniform samplerExternalOES u_tex;
uniform float u_keep_alpha;
void main() {
    vec4 c = texture2D(u_tex, v_uv);
    gl_FragColor = vec4(c.rgb, mix(1.0, c.a, u_keep_alpha));
}";
        unsafe {
            let vs = (lib.gl_create_shader)(GL_VERTEX_SHADER);
            let vs_p = vs_src.as_ptr();
            (lib.gl_shader_source)(vs, 1, &vs_p, ptr::null());
            (lib.gl_compile_shader)(vs);
            let mut ok = 0;
            (lib.gl_get_shader_iv)(vs, GL_COMPILE_STATUS, &mut ok);
            if ok == 0 {
                (lib.gl_delete_shader)(vs);
                return None;
            }

            let fs = (lib.gl_create_shader)(GL_FRAGMENT_SHADER);
            let fs_p = fs_src.as_ptr();
            (lib.gl_shader_source)(fs, 1, &fs_p, ptr::null());
            (lib.gl_compile_shader)(fs);
            (lib.gl_get_shader_iv)(fs, GL_COMPILE_STATUS, &mut ok);
            if ok == 0 {
                (lib.gl_delete_shader)(vs);
                (lib.gl_delete_shader)(fs);
                return None;
            }

            let prog = (lib.gl_create_program)();
            (lib.gl_attach_shader)(prog, vs);
            (lib.gl_attach_shader)(prog, fs);
            (lib.gl_link_program)(prog);
            (lib.gl_delete_shader)(vs);
            (lib.gl_delete_shader)(fs);
            (lib.gl_get_program_iv)(prog, GL_LINK_STATUS, &mut ok);
            if ok == 0 {
                (lib.gl_delete_program)(prog);
                return None;
            }

            let attr_pos = (lib.gl_get_attrib_location)(prog, c"a_pos".as_ptr());
            let attr_uv = (lib.gl_get_attrib_location)(prog, c"a_uv".as_ptr());
            let u_tex = (lib.gl_get_uniform_location)(prog, c"u_tex".as_ptr());
            let u_keep_alpha = (lib.gl_get_uniform_location)(prog, c"u_keep_alpha".as_ptr());
            let u_uv_rect = (lib.gl_get_uniform_location)(prog, c"u_uv_rect".as_ptr());
            (lib.gl_use_program)(prog);
            if u_tex >= 0 {
                (lib.gl_uniform1i)(u_tex, 0);
            }
            if u_keep_alpha >= 0 {
                (lib.gl_uniform1f)(u_keep_alpha, 0.0);
            }
            if u_uv_rect >= 0 {
                (lib.gl_uniform4f)(u_uv_rect, 0.0, 0.0, 1.0, 1.0);
            }
            Some((prog, attr_pos, attr_uv, u_keep_alpha, u_uv_rect))
        }
    }

    fn ensure_fbo_size(&mut self, w: u32, h: u32) -> bool {
        use egl_sys::*;
        if self.fbo_w == w && self.fbo_h == h {
            unsafe { (self.lib.gl_bind_framebuffer)(GL_FRAMEBUFFER, self.fbo) };
            return true;
        }
        unsafe {
            (self.lib.gl_bind_texture)(GL_TEXTURE_2D, self.fbo_tex);
            (self.lib.gl_tex_parameter_i)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
            (self.lib.gl_tex_parameter_i)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
            (self.lib.gl_tex_parameter_i)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
            (self.lib.gl_tex_parameter_i)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            (self.lib.gl_tex_image_2d)(
                GL_TEXTURE_2D,
                0,
                GL_RGBA as c_int,
                w as c_int,
                h as c_int,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                ptr::null(),
            );
            (self.lib.gl_bind_framebuffer)(GL_FRAMEBUFFER, self.fbo);
            (self.lib.gl_framebuffer_texture_2d)(
                GL_FRAMEBUFFER,
                GL_COLOR_ATTACHMENT0,
                GL_TEXTURE_2D,
                self.fbo_tex,
                0,
            );
            if (self.lib.gl_check_framebuffer_status)(GL_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE {
                return false;
            }
        }
        self.fbo_w = w;
        self.fbo_h = h;
        true
    }

    fn detile_into_rgba(
        &mut self,
        desc: &DmaBufDesc,
        out_w: u32,
        out_h: u32,
        keep_alpha: bool,
        out_rgba: &mut Vec<u8>,
    ) -> bool {
        use egl_sys::*;
        let (Some(create_img), Some(destroy_img), Some(img_tex)) = (
            self.lib.egl_create_image_khr,
            self.lib.egl_destroy_image_khr,
            self.lib.gl_egl_image_target_texture2d_oes,
        ) else {
            return false;
        };
        if unsafe {
            (self.lib.egl_make_current)(self.dpy, self.surface, self.surface, self.ctx)
        } != EGL_TRUE
        {
            return false;
        }
        let _cur_guard = EglCurrentGuard {
            lib: self.lib,
            dpy: self.dpy,
        };

        let mut attrs: Vec<c_int> = Vec::with_capacity(48);
        attrs.extend_from_slice(&[
            EGL_WIDTH,
            desc.width as c_int,
            EGL_HEIGHT,
            desc.height as c_int,
            EGL_LINUX_DRM_FOURCC_EXT,
            desc.fourcc as c_int,
        ]);

        const PLANE_KEYS: [[c_int; 5]; 4] = [
            [
                EGL_DMA_BUF_PLANE0_FD_EXT,
                EGL_DMA_BUF_PLANE0_OFFSET_EXT,
                EGL_DMA_BUF_PLANE0_PITCH_EXT,
                EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT,
                EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT,
            ],
            [
                EGL_DMA_BUF_PLANE1_FD_EXT,
                EGL_DMA_BUF_PLANE1_OFFSET_EXT,
                EGL_DMA_BUF_PLANE1_PITCH_EXT,
                EGL_DMA_BUF_PLANE1_MODIFIER_LO_EXT,
                EGL_DMA_BUF_PLANE1_MODIFIER_HI_EXT,
            ],
            [
                EGL_DMA_BUF_PLANE2_FD_EXT,
                EGL_DMA_BUF_PLANE2_OFFSET_EXT,
                EGL_DMA_BUF_PLANE2_PITCH_EXT,
                EGL_DMA_BUF_PLANE2_MODIFIER_LO_EXT,
                EGL_DMA_BUF_PLANE2_MODIFIER_HI_EXT,
            ],
            [
                EGL_DMA_BUF_PLANE3_FD_EXT,
                EGL_DMA_BUF_PLANE3_OFFSET_EXT,
                EGL_DMA_BUF_PLANE3_PITCH_EXT,
                EGL_DMA_BUF_PLANE3_MODIFIER_LO_EXT,
                EGL_DMA_BUF_PLANE3_MODIFIER_HI_EXT,
            ],
        ];

        let planes = desc.num_planes.clamp(1, 4);
        for (i, keys) in PLANE_KEYS.iter().enumerate().take(planes) {
            if desc.fds[i] < 0 {
                break;
            }
            attrs.extend_from_slice(&[
                keys[0],
                desc.fds[i] as c_int,
                keys[1],
                desc.offsets[i] as c_int,
                keys[2],
                desc.pitches[i] as c_int,
            ]);
            if self.supports_modifiers
                && desc.has_modifiers
                && desc.modifiers[i] != DRM_FORMAT_MOD_INVALID
            {
                let lo = (desc.modifiers[i] & 0xffff_ffff) as u32 as c_int;
                let hi = (desc.modifiers[i] >> 32) as u32 as c_int;
                attrs.extend_from_slice(&[keys[3], lo, keys[4], hi]);
            }
        }
        attrs.push(EGL_NONE);

        wait_dmabuf_implicit_read_fence(desc, DMABUF_IMPLICIT_FENCE_POLL_MS);

        let image = unsafe {
            create_img(
                self.dpy,
                ptr::null_mut(),
                EGL_LINUX_DMA_BUF_EXT,
                ptr::null_mut(),
                attrs.as_ptr(),
            )
        };
        if image.is_null() {
            return false;
        }

        if !self.ensure_fbo_size(out_w, out_h) {
            unsafe {
                let _ = destroy_img(self.dpy, image);
            }
            return false;
        }

        let needed = (out_w as usize) * (out_h as usize) * 4;
        out_rgba.resize(needed, 0);

        let (u0, v0, u_scale, v_scale) = if let Some((cx, cy, cw, ch)) = desc.crop {
            let fw = f32::from(desc.width.max(1) as u16);
            let fh = f32::from(desc.height.max(1) as u16);
            let clamped_x = (cx.min(desc.width) as f32) / fw;
            let clamped_y = (cy.min(desc.height) as f32) / fh;
            let clamped_w = (cw.min(desc.width.saturating_sub(cx)).max(1) as f32) / fw;
            let clamped_h = (ch.min(desc.height.saturating_sub(cy)).max(1) as f32) / fh;
            (clamped_x, clamped_y, clamped_w, clamped_h)
        } else {
            (0.0f32, 0.0f32, 1.0f32, 1.0f32)
        };

        #[rustfmt::skip]
        const VERTS: [f32; 16] = [
            -1.0, -1.0, 0.0, 0.0,
             1.0, -1.0, 1.0, 0.0,
            -1.0,  1.0, 0.0, 1.0,
             1.0,  1.0, 1.0, 1.0,
        ];

        unsafe {
            // Drain any stale GL error before drawing.
            while (self.lib.gl_get_error)() != 0 {}

            (self.lib.gl_viewport)(0, 0, out_w as c_int, out_h as c_int);
            (self.lib.gl_use_program)(self.program);
            if self.u_keep_alpha >= 0 {
                (self.lib.gl_uniform1f)(self.u_keep_alpha, if keep_alpha { 1.0 } else { 0.0 });
            }
            if self.u_uv_rect >= 0 {
                (self.lib.gl_uniform4f)(self.u_uv_rect, u0, v0, u_scale, v_scale);
            }
            (self.lib.gl_active_texture)(0x84C0); // GL_TEXTURE0
            (self.lib.gl_bind_texture)(GL_TEXTURE_EXTERNAL_OES, self.src_tex);
            img_tex(GL_TEXTURE_EXTERNAL_OES, image);
            (self.lib.gl_tex_parameter_i)(GL_TEXTURE_EXTERNAL_OES, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
            (self.lib.gl_tex_parameter_i)(GL_TEXTURE_EXTERNAL_OES, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
            (self.lib.gl_tex_parameter_i)(
                GL_TEXTURE_EXTERNAL_OES,
                GL_TEXTURE_WRAP_S,
                GL_CLAMP_TO_EDGE,
            );
            (self.lib.gl_tex_parameter_i)(
                GL_TEXTURE_EXTERNAL_OES,
                GL_TEXTURE_WRAP_T,
                GL_CLAMP_TO_EDGE,
            );

            let stride = 4 * std::mem::size_of::<f32>() as c_int;
            if self.attr_pos >= 0 {
                (self.lib.gl_enable_vertex_attrib_array)(self.attr_pos as c_uint);
                (self.lib.gl_vertex_attrib_pointer)(
                    self.attr_pos as c_uint,
                    2,
                    GL_FLOAT,
                    0,
                    stride,
                    VERTS.as_ptr().cast::<c_void>(),
                );
            }
            if self.attr_uv >= 0 {
                (self.lib.gl_enable_vertex_attrib_array)(self.attr_uv as c_uint);
                (self.lib.gl_vertex_attrib_pointer)(
                    self.attr_uv as c_uint,
                    2,
                    GL_FLOAT,
                    0,
                    stride,
                    VERTS.as_ptr().add(2).cast::<c_void>(),
                );
            }
            (self.lib.gl_draw_arrays)(GL_TRIANGLE_STRIP, 0, 4);
            (self.lib.gl_read_pixels)(
                0,
                0,
                out_w as c_int,
                out_h as c_int,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                out_rgba.as_mut_ptr().cast::<c_void>(),
            );
            let gl_err = (self.lib.gl_get_error)();
            (self.lib.gl_bind_texture)(GL_TEXTURE_EXTERNAL_OES, 0);
            let _ = destroy_img(self.dpy, image);
            gl_err == 0
        }
    }
}

#[cfg(any(target_os = "linux", test))]
const EGL_DETILE_COOLDOWN_MS: u64 = 10_000;
#[cfg(target_os = "linux")]
const DMABUF_IMPLICIT_FENCE_POLL_MS: c_int = 16;

#[cfg(target_os = "linux")]
static LAST_EGL_VENDOR: OnceLock<Mutex<Option<String>>> = OnceLock::new();

#[cfg(target_os = "linux")]
fn set_last_egl_vendor(vendor: &str) {
    if let Ok(mut g) = LAST_EGL_VENDOR.get_or_init(|| Mutex::new(None)).lock() {
        *g = Some(vendor.to_owned());
    }
}

/// Returns the most recently initialized headless EGL vendor string, if any.
#[cfg(target_os = "linux")]
pub fn last_egl_vendor() -> Option<String> {
    LAST_EGL_VENDOR
        .get()
        .and_then(|cell| cell.lock().ok())
        .and_then(|g| g.clone())
}

/// Waits briefly for the implicit producer read fence on each unique DMA-BUF plane FD via
/// bounded `poll(POLLIN, timeout_ms)`. Non-fatal on timeout, `ENOSYS`, `EINVAL`, or `EOPNOTSUPP`
/// so drivers without implicit sync-poll support continue operating safely.
#[cfg(target_os = "linux")]
fn wait_dmabuf_implicit_read_fence(desc: &DmaBufDesc, timeout_ms: c_int) {
    static TIMEOUT_COUNT: AtomicU64 = AtomicU64::new(0);
    let planes = desc.num_planes.clamp(1, 4);
    let mut pollfds = [libc::pollfd {
        fd: -1,
        events: libc::POLLIN,
        revents: 0,
    }; 4];
    let mut count = 0usize;
    for &fd in &desc.fds[..planes] {
        if fd < 0 {
            continue;
        }
        if pollfds[..count].iter().any(|p| p.fd == fd) {
            continue;
        }
        pollfds[count].fd = fd;
        pollfds[count].events = libc::POLLIN;
        pollfds[count].revents = 0;
        count += 1;
    }
    if count == 0 {
        return;
    }
    let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(1) as u64);
    loop {
        let rem_ms = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .min(c_int::MAX as u128) as c_int;
        let rc = unsafe { libc::poll(pollfds.as_mut_ptr(), count as libc::nfds_t, rem_ms) };
        if rc > 0 {
            return;
        }
        if rc == 0 {
            let n = TIMEOUT_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
            if n == 1 || n.is_multiple_of(120) {
                tracing::debug!(
                    count = n,
                    timeout_ms,
                    width = desc.width,
                    height = desc.height,
                    "DMA-BUF implicit read fence poll timed out; proceeding non-fatally"
                );
            }
            return;
        }
        let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        if errno == libc::EINTR && Instant::now() < deadline {
            continue;
        }
        if errno == libc::ENOSYS || errno == libc::EINVAL || errno == libc::EOPNOTSUPP {
            return;
        }
        return;
    }
}

#[cfg(target_os = "linux")]
const EGL_DETILE_COLD_TIMEOUT_MS: u64 = 4_000;
#[cfg(target_os = "linux")]
const EGL_DETILE_WARM_TIMEOUT_MS: u64 = 500;

#[cfg(target_os = "linux")]
static EGL_DETILE_COOLDOWN_UNTIL_MS: AtomicU64 = AtomicU64::new(0);

#[cfg(target_os = "linux")]
static EGL_DETILE_WARM: AtomicBool = AtomicBool::new(false);

#[cfg(target_os = "linux")]
fn egl_monotonic_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

#[cfg(any(target_os = "linux", test))]
fn is_egl_cooldown_active(cooldown_until_ms: u64, now_ms: u64) -> bool {
    cooldown_until_ms != 0 && now_ms < cooldown_until_ms
}

#[cfg(any(target_os = "linux", test))]
fn arm_egl_cooldown(target: &AtomicU64, now_ms: u64, cooldown_ms: u64) {
    let until = now_ms.saturating_add(cooldown_ms).max(1);
    target.store(until, Ordering::Release);
}

#[cfg(any(target_os = "linux", test))]
fn clear_egl_cooldown(target: &AtomicU64) {
    target.store(0, Ordering::Release);
}

/// Returns `true` when headless EGL detile is currently backing off after a recent init timeout.
#[cfg(target_os = "linux")]
pub fn is_egl_detile_in_cooldown() -> bool {
    is_egl_cooldown_active(
        EGL_DETILE_COOLDOWN_UNTIL_MS.load(Ordering::Acquire),
        egl_monotonic_ms(),
    )
}

#[cfg(target_os = "linux")]
struct OwnedDmaBufDesc {
    desc: DmaBufDesc,
}

#[cfg(target_os = "linux")]
impl Drop for OwnedDmaBufDesc {
    fn drop(&mut self) {
        let count = self.desc.num_planes.min(4);
        for fd in &mut self.desc.fds[..count] {
            if *fd >= 0 {
                // SAFETY: Duplicated fd owned exclusively by this guard.
                unsafe {
                    let _ = libc::close(*fd);
                }
                *fd = -1;
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn dup_dmabuf_desc(src: &DmaBufDesc) -> Option<OwnedDmaBufDesc> {
    let mut duped = src.clone();
    duped.fds = [-1; 4];
    let mut owned = OwnedDmaBufDesc { desc: duped };
    let count = src.num_planes.clamp(1, 4);
    for i in 0..count {
        let raw_fd = src.fds[i];
        if raw_fd < 0 {
            return None;
        }
        // SAFETY: `raw_fd` is valid for the duration of caller's callback.
        let new_fd = unsafe { libc::fcntl(raw_fd, libc::F_DUPFD_CLOEXEC, 0) };
        if new_fd < 0 {
            return None;
        }
        owned.desc.fds[i] = new_fd;
    }
    Some(owned)
}

#[cfg(target_os = "linux")]
enum EglWorkerCmd {
    QueryModifiers {
        card_hint: Option<String>,
        fourcc: u32,
        reply: mpsc::SyncSender<Vec<i64>>,
    },
    Detile {
        card_hint: Option<String>,
        owned: OwnedDmaBufDesc,
        out_w: u32,
        out_h: u32,
        keep_alpha: bool,
        buf: Vec<u8>,
        reply: mpsc::SyncSender<Option<Vec<u8>>>,
    },
}

#[cfg(target_os = "linux")]
struct EglWorkerClient {
    tx: mpsc::SyncSender<EglWorkerCmd>,
}

#[cfg(target_os = "linux")]
static EGL_WORKER: OnceLock<Mutex<Option<EglWorkerClient>>> = OnceLock::new();

#[cfg(target_os = "linux")]
fn spawn_egl_worker() -> Option<EglWorkerClient> {
    let (tx, rx) = mpsc::sync_channel::<EglWorkerCmd>(2);
    let spawned = std::thread::Builder::new()
        .name("kuku-egl-detile".into())
        .spawn(move || {
            let mut contexts: HashMap<String, EglContextState> = HashMap::new();
            while let Ok(cmd) = rx.recv() {
                match cmd {
                    EglWorkerCmd::QueryModifiers {
                        card_hint,
                        fourcc,
                        reply,
                    } => {
                        let key = card_hint.clone().unwrap_or_else(|| "default".to_owned());
                        if !contexts.contains_key(&key)
                            && let Some(ctx) = EglContextState::open_for_card(card_hint.as_deref())
                        {
                            contexts.insert(key.clone(), ctx);
                        }
                        let mut out: Vec<i64> = Vec::new();
                        if let Some(ctx) = contexts.get(&key)
                            && ctx.supports_modifiers
                            && let Some(q_mods) = ctx.lib.egl_query_dmabuf_modifiers_ext
                        {
                            let mut total: c_int = 0;
                            let ok_cnt = unsafe {
                                q_mods(
                                    ctx.dpy,
                                    fourcc as c_int,
                                    0,
                                    ptr::null_mut(),
                                    ptr::null_mut(),
                                    &mut total,
                                )
                            };
                            if ok_cnt == egl_sys::EGL_TRUE && total > 0 {
                                let cap = (total as usize).min(64);
                                let mut raw_mods = vec![0u64; cap];
                                let mut ext_only = vec![0 as c_uint; cap];
                                let mut actual: c_int = 0;
                                let ok_list = unsafe {
                                    q_mods(
                                        ctx.dpy,
                                        fourcc as c_int,
                                        cap as c_int,
                                        raw_mods.as_mut_ptr(),
                                        ext_only.as_mut_ptr(),
                                        &mut actual,
                                    )
                                };
                                if ok_list == egl_sys::EGL_TRUE && actual > 0 {
                                    for &m in &raw_mods[..(actual as usize).min(cap)] {
                                        let mi = m as i64;
                                        if !out.contains(&mi) {
                                            out.push(mi);
                                        }
                                    }
                                }
                            }
                        }
                        let _ = reply.send(out);
                    }
                    EglWorkerCmd::Detile {
                        card_hint,
                        owned,
                        out_w,
                        out_h,
                        keep_alpha,
                        mut buf,
                        reply,
                    } => {
                        let key = card_hint.clone().unwrap_or_else(|| "default".to_owned());
                        if !contexts.contains_key(&key)
                            && let Some(ctx) = EglContextState::open_for_card(card_hint.as_deref())
                        {
                            contexts.insert(key.clone(), ctx);
                        }
                        let ok = if let Some(ctx) = contexts.get_mut(&key) {
                            ctx.detile_into_rgba(&owned.desc, out_w, out_h, keep_alpha, &mut buf)
                        } else {
                            false
                        };
                        drop(owned);
                        if ok {
                            let _ = reply.send(Some(buf));
                        } else {
                            let _ = reply.send(None);
                        }
                    }
                }
            }
        });
    spawned.ok().map(|_| EglWorkerClient { tx })
}

#[cfg(target_os = "linux")]
pub fn is_egl_detile_available() -> bool {
    if is_egl_detile_in_cooldown() {
        return false;
    }
    let Some(lib) = egl_sys::EglGlesLib::load() else {
        return false;
    };
    if lib.egl_create_image_khr.is_none()
        || lib.egl_destroy_image_khr.is_none()
        || lib.gl_egl_image_target_texture2d_oes.is_none()
    {
        return false;
    }
    // Lightweight dlopen + symbol probe only; never initialize a full EGL/GLES2 context
    // or compile GLSL shaders just to render the Service status badge.
    lib.gbm_create_device.is_some()
        || lib.egl_get_platform_display_ext.is_some()
        || lib.egl_query_devices_ext.is_some()
}

#[cfg(target_os = "linux")]
struct DmaBufSyncEndGuard {
    fd: c_int,
}

#[cfg(target_os = "linux")]
impl Drop for DmaBufSyncEndGuard {
    fn drop(&mut self) {
        use super::drm_uapi::{DMA_BUF_IOCTL_SYNC, DMA_BUF_SYNC_END, DMA_BUF_SYNC_READ, DmaBufSync, drm_ioctl_retry};
        let mut sync_end = DmaBufSync {
            flags: DMA_BUF_SYNC_END | DMA_BUF_SYNC_READ,
        };
        let _ = drm_ioctl_retry(
            self.fd,
            DMA_BUF_IOCTL_SYNC,
            (&raw mut sync_end).cast::<c_void>(),
        );
    }
}

/// Linear DMA-BUF `mmap` fallback when `modifier` is `LINEAR` or `INVALID` without EGL.
#[cfg(target_os = "linux")]
pub fn mmap_linear_dmabuf_to_rgba(
    desc: &DmaBufDesc,
    keep_alpha: bool,
    out_rgba: &mut Vec<u8>,
) -> bool {
    use super::drm_uapi::{DMA_BUF_IOCTL_SYNC, DMA_BUF_SYNC_READ, DMA_BUF_SYNC_START, DmaBufSync, drm_ioctl_retry};

    let fd = desc.fds[0];
    if fd < 0 || desc.width == 0 || desc.height == 0 {
        return false;
    }
    if desc.has_modifiers
        && desc.modifiers[0] != DRM_FORMAT_MOD_LINEAR
        && desc.modifiers[0] != DRM_FORMAT_MOD_INVALID
    {
        return false;
    }
    let (crop_x, crop_y, crop_w, crop_h) = if let Some((cx, cy, cw, ch)) = desc.crop {
        let cx = cx.min(desc.width.saturating_sub(1));
        let cy = cy.min(desc.height.saturating_sub(1));
        let cw = cw.min(desc.width - cx).max(1);
        let ch = ch.min(desc.height - cy).max(1);
        (cx as usize, cy as usize, cw as usize, ch as usize)
    } else {
        (0usize, 0usize, desc.width as usize, desc.height as usize)
    };
    let pitch = desc.pitches[0] as usize;
    let full_row_bytes = (desc.width as usize).saturating_mul(4);
    if pitch < full_row_bytes {
        return false;
    }
    let offset = desc.offsets[0] as usize;
    let Some(plane_bytes) = pitch.checked_mul(desc.height as usize) else {
        return false;
    };
    let Some(map_len) = offset.checked_add(plane_bytes) else {
        return false;
    };
    if map_len == 0 {
        return false;
    }

    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut st) } == 0 && st.st_size > 0 && (st.st_size as usize) < map_len {
        return false;
    }

    let mut sync_start = DmaBufSync {
        flags: DMA_BUF_SYNC_START | DMA_BUF_SYNC_READ,
    };
    let _ = drm_ioctl_retry(
        fd,
        DMA_BUF_IOCTL_SYNC,
        (&raw mut sync_start).cast::<c_void>(),
    );
    let _sync_guard = DmaBufSyncEndGuard { fd };

    let ptr = unsafe {
        libc::mmap(
            ptr::null_mut(),
            map_len,
            libc::PROT_READ,
            libc::MAP_SHARED,
            fd,
            0,
        )
    };
    if ptr == libc::MAP_FAILED {
        return false;
    }

    let src = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), map_len) };
    let dst_stride = crop_w * 4;
    out_rgba.resize(dst_stride * crop_h, 0);

    let mut ok = true;
    for y in 0..crop_h {
        let src_row_idx = crop_y + y;
        let soff = offset + src_row_idx * pitch + crop_x * 4;
        let doff = y * dst_stride;
        if soff + dst_stride > src.len()
            || !convert_linear_fourcc_row_to_rgba(
                desc.fourcc,
                &src[soff..],
                &mut out_rgba[doff..doff + dst_stride],
                crop_w,
                keep_alpha,
            )
        {
            ok = false;
            break;
        }
    }

    unsafe {
        let _ = libc::munmap(ptr, map_len);
    }
    ok
}

/// Queries GPU-supported DRM format modifiers for `fourcc` via `eglQueryDmaBufModifiersEXT`,
/// preserving driver order and always ensuring `LINEAR (0)` and `INVALID` fallback candidates.
#[cfg(target_os = "linux")]
pub fn query_supported_dmabuf_modifiers(card_hint: Option<&str>, fourcc: u32) -> Vec<i64> {
    let mut out: Vec<i64> = Vec::new();
    if !is_egl_detile_in_cooldown() {
        let cell = EGL_WORKER.get_or_init(|| Mutex::new(None));
        if let Ok(mut guard) = cell.lock() {
            if guard.is_none() {
                *guard = spawn_egl_worker();
            }
            if let Some(worker) = guard.as_ref() {
                let (rtx, rrx) = mpsc::sync_channel(1);
                let sent = worker.tx.send(EglWorkerCmd::QueryModifiers {
                    card_hint: card_hint.map(str::to_owned),
                    fourcc,
                    reply: rtx,
                });
                if sent.is_ok() {
                    let timeout = if EGL_DETILE_WARM.load(Ordering::Acquire) {
                        Duration::from_millis(1500)
                    } else {
                        Duration::from_millis(EGL_DETILE_COLD_TIMEOUT_MS)
                    };
                    match rrx.recv_timeout(timeout) {
                        Ok(mods) => {
                            clear_egl_cooldown(&EGL_DETILE_COOLDOWN_UNTIL_MS);
                            out = mods;
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            tracing::error!(
                                fourcc,
                                timeout_ms = timeout.as_millis() as u64,
                                cooldown_ms = EGL_DETILE_COOLDOWN_MS,
                                "EGL modifier query timed out; entering cooldown before retry"
                            );
                            arm_egl_cooldown(
                                &EGL_DETILE_COOLDOWN_UNTIL_MS,
                                egl_monotonic_ms(),
                                EGL_DETILE_COOLDOWN_MS,
                            );
                            *guard = None;
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => {
                            *guard = None;
                        }
                    }
                }
            }
        }
    }
    let linear = DRM_FORMAT_MOD_LINEAR as i64;
    if !out.contains(&linear) {
        out.push(linear);
    }
    let invalid = DRM_FORMAT_MOD_INVALID as i64;
    if !out.contains(&invalid) {
        out.push(invalid);
    }
    out
}

/// Converts a DMA-BUF (tiled/compressed or linear) to tightly packed linear `RGBA8888`
/// of dimensions `(out_w, out_h)` via headless EGL/GLES2, falling back to linear `mmap`.
#[cfg(target_os = "linux")]
pub fn detile_dmabuf_to_rgba(
    card_hint: Option<&str>,
    desc: &DmaBufDesc,
    max_short_edge: u32,
    keep_alpha: bool,
    out_rgba: &mut Vec<u8>,
) -> Option<(u32, u32)> {
    if desc.width == 0 || desc.height == 0 || desc.fds[0] < 0 {
        return None;
    }
    let (src_w, src_h) = if let Some((_, _, cw, ch)) = desc.crop {
        (cw.max(1), ch.max(1))
    } else {
        (desc.width, desc.height)
    };
    let (out_w, out_h) = compute_scaled_output_dims(src_w, src_h, max_short_edge);

    // Fast zero-EGL path for explicit LINEAR (`modifier == 0`) or implicit cursor buffers when unscaled.
    let explicit_linear = desc.has_modifiers && desc.modifiers[0] == DRM_FORMAT_MOD_LINEAR;
    let implicit_linear =
        keep_alpha && (!desc.has_modifiers || desc.modifiers[0] == DRM_FORMAT_MOD_INVALID);
    if (out_w, out_h) == (src_w, src_h)
        && (explicit_linear || implicit_linear)
    {
        wait_dmabuf_implicit_read_fence(desc, DMABUF_IMPLICIT_FENCE_POLL_MS);
        if mmap_linear_dmabuf_to_rgba(desc, keep_alpha, out_rgba) {
            return Some((src_w, src_h));
        }
    }

    if !is_egl_detile_in_cooldown()
        && let Some(owned) = dup_dmabuf_desc(desc)
    {
        let cell = EGL_WORKER.get_or_init(|| Mutex::new(None));
        if let Ok(mut guard) = cell.lock() {
            if guard.is_none() {
                *guard = spawn_egl_worker();
            }
            if let Some(worker) = guard.as_ref() {
                let (rtx, rrx) = mpsc::sync_channel(1);
                let staging = std::mem::take(out_rgba);
                let timeout = if EGL_DETILE_WARM.load(Ordering::Acquire) {
                    Duration::from_millis(EGL_DETILE_WARM_TIMEOUT_MS)
                } else {
                    Duration::from_millis(EGL_DETILE_COLD_TIMEOUT_MS)
                };
                let sent = worker.tx.send(EglWorkerCmd::Detile {
                    card_hint: card_hint.map(str::to_owned),
                    owned,
                    out_w,
                    out_h,
                    keep_alpha,
                    buf: staging,
                    reply: rtx,
                });
                if sent.is_ok() {
                    match rrx.recv_timeout(timeout) {
                        Ok(Some(ret_buf)) => {
                            EGL_DETILE_WARM.store(true, Ordering::Release);
                            clear_egl_cooldown(&EGL_DETILE_COOLDOWN_UNTIL_MS);
                            *out_rgba = ret_buf;
                            return Some((out_w, out_h));
                        }
                        Ok(None) => {}
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            tracing::error!(
                                width = desc.width,
                                height = desc.height,
                                modifier = desc.modifiers[0],
                                timeout_ms = timeout.as_millis() as u64,
                                cooldown_ms = EGL_DETILE_COOLDOWN_MS,
                                "EGL DMA-BUF detile timed out; entering cooldown before retry"
                            );
                            arm_egl_cooldown(
                                &EGL_DETILE_COOLDOWN_UNTIL_MS,
                                egl_monotonic_ms(),
                                EGL_DETILE_COOLDOWN_MS,
                            );
                            *guard = None;
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => {
                            *guard = None;
                        }
                    }
                }
            }
        }
    }

    if mmap_linear_dmabuf_to_rgba(desc, keep_alpha, out_rgba) {
        if (out_w, out_h) != (src_w, src_h)
            && let Some((sw, sh, scaled)) =
                crate::desktop_host::downscale_rgba_short_edge(src_w, src_h, out_rgba, max_short_edge)
        {
            *out_rgba = scaled;
            return Some((sw, sh));
        }
        return Some((src_w, src_h));
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear_fourcc_converts_xrgb8888_and_10bit_formats() {
        let src_xrgb = [0x10u8, 0x20, 0x30, 0x00, 0xAA, 0xBB, 0xCC, 0x40];
        let mut dst = [0u8; 8];
        assert!(convert_linear_fourcc_row_to_rgba(
            DRM_FORMAT_XRGB8888,
            &src_xrgb,
            &mut dst,
            2,
            false
        ));
        assert_eq!(dst, [0x30, 0x20, 0x10, 255, 0xCC, 0xBB, 0xAA, 255]);

        // 10-bit XRGB2101010: R=1023<<20, G=512<<10, B=128
        let px10: u32 = (1023 << 20) | (512 << 10) | 128;
        let mut dst10 = [0u8; 4];
        assert!(convert_linear_fourcc_row_to_rgba(
            DRM_FORMAT_XRGB2101010,
            &px10.to_le_bytes(),
            &mut dst10,
            1,
            false
        ));
        assert_eq!(dst10, [255, 128, 32, 255]);
    }

    #[test]
    fn cursor_blend_clips_and_composites_premultiplied_alpha_and_scaling() {
        let mut frame = vec![100u8; 4 * 4 * 4]; // 4x4 gray [100,100,100,100]
        let cursor = CursorOverlayDesc {
            x: 2,
            y: 2,
            width: 3,
            height: 3,
            // Premultiplied RGBA: first pixel [128, 0, 0, 128] (~50% red), others opaque red
            rgba: {
                let mut v = Vec::with_capacity(3 * 3 * 4);
                for idx in 0..9 {
                    if idx == 0 {
                        v.extend_from_slice(&[128, 0, 0, 128]);
                    } else {
                        v.extend_from_slice(&[255, 0, 0, 255]);
                    }
                }
                v
            },
        };
        blend_rgba_cursor_onto_frame(4, 4, &mut frame, &cursor);
        // Pixel (2, 2): premultiplied 128 + (100 * 127 + 127) / 255 ~= 178, green ~= 50
        let off_22 = (2 * 4 + 2) * 4;
        assert!(frame[off_22] >= 175 && frame[off_22 + 1] <= 55 && frame[off_22 + 3] == 255);
        // Pixel (3, 2) opaque red
        let off_32 = (2 * 4 + 3) * 4;
        assert_eq!(&frame[off_32..off_32 + 4], &[255, 0, 0, 255]);
        // Pixel (0, 0) untouched
        assert_eq!(&frame[0..4], &[100, 100, 100, 100]);
    }

    #[test]
    fn preferred_drm_card_prefers_connected_non_nvidia_and_handles_single_gpu_nvidia() {
        // Hybrid Optimus (Intel iGPU connected + NVIDIA dGPU): picks Intel `card0`.
        assert_eq!(
            select_preferred_drm_card_from_entries(&[
                ("card0".into(), true, Some("i915".into())),
                ("card1".into(), false, Some("nvidia-drm".into())),
            ]),
            Some("card0".into())
        );
        // Connected NVIDIA first in list + connected AMD second: still picks AMD `card1`.
        assert_eq!(
            select_preferred_drm_card_from_entries(&[
                ("card0".into(), true, Some("nvidia-drm".into())),
                ("card1".into(), true, Some("amdgpu".into())),
            ]),
            Some("card1".into())
        );
        // Single-GPU NVIDIA desktop: picks connected NVIDIA `card0`.
        assert_eq!(
            select_preferred_drm_card_from_entries(&[("card0".into(), true, Some("nvidia-drm".into()))]),
            Some("card0".into())
        );
        // Intel disconnected + external monitor plugged only into NVIDIA dGPU: picks NVIDIA `card1`.
        assert_eq!(
            select_preferred_drm_card_from_entries(&[
                ("card0".into(), false, Some("i915".into())),
                ("card1".into(), true, Some("nvidia".into())),
            ]),
            Some("card1".into())
        );
    }

    #[test]
    fn egl_cooldown_skips_retries_expires_and_clears_on_success() {
        let latch = AtomicU64::new(0);
        // Initially inactive even at timestamp 0.
        assert!(!is_egl_cooldown_active(latch.load(Ordering::Acquire), 0));
        assert!(!is_egl_cooldown_active(latch.load(Ordering::Acquire), 500));

        // Arming at t=1000ms blocks until t=11000ms.
        arm_egl_cooldown(&latch, 1_000, EGL_DETILE_COOLDOWN_MS);
        assert!(is_egl_cooldown_active(latch.load(Ordering::Acquire), 1_000));
        assert!(is_egl_cooldown_active(latch.load(Ordering::Acquire), 10_999));
        assert!(!is_egl_cooldown_active(latch.load(Ordering::Acquire), 11_000));
        assert!(!is_egl_cooldown_active(latch.load(Ordering::Acquire), 20_000));

        // Re-arming and clearing immediately restores availability.
        arm_egl_cooldown(&latch, 20_000, EGL_DETILE_COOLDOWN_MS);
        assert!(is_egl_cooldown_active(latch.load(Ordering::Acquire), 20_500));
        clear_egl_cooldown(&latch);
        assert!(!is_egl_cooldown_active(latch.load(Ordering::Acquire), 20_500));
    }
}
