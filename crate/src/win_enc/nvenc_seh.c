/*
 * Windows MSVC Structured Exception Handling (SEH) trampolines for `nvEncodeAPI64.dll`.
 *
 * NVIDIA WDDM NVENC driver UMD calls can raise native hardware access violations (`0xC0000005`)
 * across TDR / DXGI_ERROR_ACCESS_LOST / surface teardown races. Rust cannot catch Win32 SEH
 * natively; these thin C trampolines isolate NVENC FFI calls inside `__try / __except` and
 * translate any SEH fault into `KUKU_NVENC_SEH_CRASH_STATUS` (`0x7FFF0001`) + `*out_exc_code`
 * so the host safely trips its NVENC circuit breaker and falls back to MFT/SW with zero crash.
 */

#if defined(_MSC_VER)

#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stddef.h>
#include <stdint.h>

#define KUKU_NVENC_SEH_CRASH_STATUS ((int32_t)0x7FFF0001u)
#define KUKU_NVENC_ERR_INVALID_PTR ((int32_t)6)

typedef struct kuku_nvenc_guid_t {
    uint32_t data1;
    uint16_t data2;
    uint16_t data3;
    uint8_t data4[8];
} kuku_nvenc_guid_t;

typedef char kuku_nvenc_guid_size_check[(sizeof(kuku_nvenc_guid_t) == sizeof(GUID)) ? 1 : -1];

typedef int32_t(__stdcall *kuku_nvenc_fn_1_t)(void *encoder);
typedef int32_t(__stdcall *kuku_nvenc_fn_2_t)(void *arg0, void *arg1);
typedef const char *(__stdcall *kuku_nvenc_fn_get_err_t)(void *encoder);
typedef int32_t(__stdcall *kuku_nvenc_fn_get_guids_t)(
    void *encoder,
    void *guids,
    uint32_t guid_array_size,
    uint32_t *guid_count
);
typedef int32_t(__stdcall *kuku_nvenc_fn_get_caps_t)(
    void *encoder,
    kuku_nvenc_guid_t codec_guid,
    void *caps_param,
    int32_t *caps_val
);
typedef int32_t(__stdcall *kuku_nvenc_fn_get_preset_t)(
    void *encoder,
    kuku_nvenc_guid_t codec_guid,
    kuku_nvenc_guid_t preset_guid,
    void *preset_cfg
);
typedef int32_t(__stdcall *kuku_nvenc_fn_get_preset_ex_t)(
    void *encoder,
    kuku_nvenc_guid_t codec_guid,
    kuku_nvenc_guid_t preset_guid,
    uint32_t tuning_info,
    void *preset_cfg
);

static __declspec(noinline) int32_t kuku_nvenc_seh_call1(
    kuku_nvenc_fn_1_t fn,
    void *arg0,
    uint32_t *out_exc_code
) {
    int32_t status = KUKU_NVENC_SEH_CRASH_STATUS;
    if (out_exc_code != NULL) {
        *out_exc_code = 0u;
    }
    if (fn == NULL) {
        return KUKU_NVENC_ERR_INVALID_PTR;
    }
    __try {
        status = fn(arg0);
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        if (out_exc_code != NULL) {
            *out_exc_code = (uint32_t)GetExceptionCode();
        }
        status = KUKU_NVENC_SEH_CRASH_STATUS;
    }
    return status;
}

static __declspec(noinline) int32_t kuku_nvenc_seh_call2(
    kuku_nvenc_fn_2_t fn,
    void *arg0,
    void *arg1,
    uint32_t *out_exc_code
) {
    int32_t status = KUKU_NVENC_SEH_CRASH_STATUS;
    if (out_exc_code != NULL) {
        *out_exc_code = 0u;
    }
    if (fn == NULL) {
        return KUKU_NVENC_ERR_INVALID_PTR;
    }
    __try {
        status = fn(arg0, arg1);
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        if (out_exc_code != NULL) {
            *out_exc_code = (uint32_t)GetExceptionCode();
        }
        status = KUKU_NVENC_SEH_CRASH_STATUS;
    }
    return status;
}

int32_t kuku_nvenc_seh_open_session_ex(
    kuku_nvenc_fn_2_t fn,
    void *params,
    void **out_encoder,
    uint32_t *out_exc_code
) {
    return kuku_nvenc_seh_call2(fn, params, (void *)out_encoder, out_exc_code);
}

int32_t kuku_nvenc_seh_init_encoder(
    kuku_nvenc_fn_2_t fn,
    void *encoder,
    void *params,
    uint32_t *out_exc_code
) {
    return kuku_nvenc_seh_call2(fn, encoder, params, out_exc_code);
}

int32_t kuku_nvenc_seh_create_bitstream(
    kuku_nvenc_fn_2_t fn,
    void *encoder,
    void *params,
    uint32_t *out_exc_code
) {
    return kuku_nvenc_seh_call2(fn, encoder, params, out_exc_code);
}

int32_t kuku_nvenc_seh_destroy_bitstream(
    kuku_nvenc_fn_2_t fn,
    void *encoder,
    void *bitstream_buf,
    uint32_t *out_exc_code
) {
    return kuku_nvenc_seh_call2(fn, encoder, bitstream_buf, out_exc_code);
}

int32_t kuku_nvenc_seh_reconfigure(
    kuku_nvenc_fn_2_t fn,
    void *encoder,
    void *params,
    uint32_t *out_exc_code
) {
    return kuku_nvenc_seh_call2(fn, encoder, params, out_exc_code);
}

int32_t kuku_nvenc_seh_register_resource(
    kuku_nvenc_fn_2_t fn,
    void *encoder,
    void *params,
    uint32_t *out_exc_code
) {
    return kuku_nvenc_seh_call2(fn, encoder, params, out_exc_code);
}

int32_t kuku_nvenc_seh_unregister_resource(
    kuku_nvenc_fn_2_t fn,
    void *encoder,
    void *registered_resource,
    uint32_t *out_exc_code
) {
    return kuku_nvenc_seh_call2(fn, encoder, registered_resource, out_exc_code);
}

int32_t kuku_nvenc_seh_map_input(
    kuku_nvenc_fn_2_t fn,
    void *encoder,
    void *params,
    uint32_t *out_exc_code
) {
    return kuku_nvenc_seh_call2(fn, encoder, params, out_exc_code);
}

int32_t kuku_nvenc_seh_unmap_input(
    kuku_nvenc_fn_2_t fn,
    void *encoder,
    void *mapped_resource,
    uint32_t *out_exc_code
) {
    return kuku_nvenc_seh_call2(fn, encoder, mapped_resource, out_exc_code);
}

int32_t kuku_nvenc_seh_encode_picture(
    kuku_nvenc_fn_2_t fn,
    void *encoder,
    void *pic_params,
    uint32_t *out_exc_code
) {
    return kuku_nvenc_seh_call2(fn, encoder, pic_params, out_exc_code);
}

int32_t kuku_nvenc_seh_lock_bitstream(
    kuku_nvenc_fn_2_t fn,
    void *encoder,
    void *lock_params,
    uint32_t *out_exc_code
) {
    return kuku_nvenc_seh_call2(fn, encoder, lock_params, out_exc_code);
}

int32_t kuku_nvenc_seh_unlock_bitstream(
    kuku_nvenc_fn_2_t fn,
    void *encoder,
    void *bitstream_buf,
    uint32_t *out_exc_code
) {
    return kuku_nvenc_seh_call2(fn, encoder, bitstream_buf, out_exc_code);
}

int32_t kuku_nvenc_seh_destroy_encoder(
    kuku_nvenc_fn_1_t fn,
    void *encoder,
    uint32_t *out_exc_code
) {
    return kuku_nvenc_seh_call1(fn, encoder, out_exc_code);
}

int32_t kuku_nvenc_seh_get_max_supported_version(
    kuku_nvenc_fn_1_t fn,
    void *out_version,
    uint32_t *out_exc_code
) {
    return kuku_nvenc_seh_call1(fn, out_version, out_exc_code);
}

int32_t kuku_nvenc_seh_create_instance(
    kuku_nvenc_fn_1_t fn,
    void *fn_list,
    uint32_t *out_exc_code
) {
    return kuku_nvenc_seh_call1(fn, fn_list, out_exc_code);
}

int32_t kuku_nvenc_seh_get_encode_guid_count(
    kuku_nvenc_fn_2_t fn,
    void *encoder,
    void *out_count,
    uint32_t *out_exc_code
) {
    return kuku_nvenc_seh_call2(fn, encoder, out_count, out_exc_code);
}

static __declspec(noinline) int32_t kuku_nvenc_seh_get_last_error_string_inner(
    kuku_nvenc_fn_get_err_t fn,
    void *encoder,
    char *out_buf,
    size_t out_buf_cap,
    uint32_t *out_exc_code
) {
    int32_t status = KUKU_NVENC_SEH_CRASH_STATUS;
    if (out_exc_code != NULL) {
        *out_exc_code = 0u;
    }
    if (out_buf != NULL && out_buf_cap > 0u) {
        out_buf[0] = '\0';
    }
    if (fn == NULL) {
        return KUKU_NVENC_ERR_INVALID_PTR;
    }
    __try {
        const char *s = fn(encoder);
        if (s != NULL && out_buf != NULL && out_buf_cap > 1u) {
            size_t i = 0u;
            while (i + 1u < out_buf_cap && s[i] != '\0') {
                out_buf[i] = s[i];
                i++;
            }
            out_buf[i] = '\0';
        }
        status = 0;
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        if (out_exc_code != NULL) {
            *out_exc_code = (uint32_t)GetExceptionCode();
        }
        if (out_buf != NULL && out_buf_cap > 0u) {
            out_buf[0] = '\0';
        }
        status = KUKU_NVENC_SEH_CRASH_STATUS;
    }
    return status;
}

int32_t kuku_nvenc_seh_get_last_error_string(
    kuku_nvenc_fn_get_err_t fn,
    void *encoder,
    char *out_buf,
    size_t out_buf_cap,
    uint32_t *out_exc_code
) {
    return kuku_nvenc_seh_get_last_error_string_inner(
        fn,
        encoder,
        out_buf,
        out_buf_cap,
        out_exc_code
    );
}

static __declspec(noinline) int32_t kuku_nvenc_seh_get_encode_guids_inner(
    kuku_nvenc_fn_get_guids_t fn,
    void *encoder,
    void *guids,
    uint32_t guid_array_size,
    uint32_t *out_guid_count,
    uint32_t *out_exc_code
) {
    int32_t status = KUKU_NVENC_SEH_CRASH_STATUS;
    if (out_exc_code != NULL) {
        *out_exc_code = 0u;
    }
    if (fn == NULL) {
        return KUKU_NVENC_ERR_INVALID_PTR;
    }
    __try {
        status = fn(encoder, guids, guid_array_size, out_guid_count);
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        if (out_exc_code != NULL) {
            *out_exc_code = (uint32_t)GetExceptionCode();
        }
        status = KUKU_NVENC_SEH_CRASH_STATUS;
    }
    return status;
}

int32_t kuku_nvenc_seh_get_encode_guids(
    kuku_nvenc_fn_get_guids_t fn,
    void *encoder,
    void *guids,
    uint32_t guid_array_size,
    uint32_t *out_guid_count,
    uint32_t *out_exc_code
) {
    return kuku_nvenc_seh_get_encode_guids_inner(
        fn,
        encoder,
        guids,
        guid_array_size,
        out_guid_count,
        out_exc_code
    );
}

static __declspec(noinline) int32_t kuku_nvenc_seh_get_encode_caps_inner(
    kuku_nvenc_fn_get_caps_t fn,
    void *encoder,
    const kuku_nvenc_guid_t *codec_guid,
    void *caps_param,
    int32_t *out_caps_val,
    uint32_t *out_exc_code
) {
    int32_t status = KUKU_NVENC_SEH_CRASH_STATUS;
    if (out_exc_code != NULL) {
        *out_exc_code = 0u;
    }
    if (fn == NULL || codec_guid == NULL) {
        return KUKU_NVENC_ERR_INVALID_PTR;
    }
    __try {
        status = fn(encoder, *codec_guid, caps_param, out_caps_val);
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        if (out_exc_code != NULL) {
            *out_exc_code = (uint32_t)GetExceptionCode();
        }
        status = KUKU_NVENC_SEH_CRASH_STATUS;
    }
    return status;
}

int32_t kuku_nvenc_seh_get_encode_caps(
    kuku_nvenc_fn_get_caps_t fn,
    void *encoder,
    const kuku_nvenc_guid_t *codec_guid,
    void *caps_param,
    int32_t *out_caps_val,
    uint32_t *out_exc_code
) {
    return kuku_nvenc_seh_get_encode_caps_inner(
        fn,
        encoder,
        codec_guid,
        caps_param,
        out_caps_val,
        out_exc_code
    );
}

static __declspec(noinline) int32_t kuku_nvenc_seh_get_encode_preset_config_inner(
    kuku_nvenc_fn_get_preset_t fn,
    void *encoder,
    const kuku_nvenc_guid_t *codec_guid,
    const kuku_nvenc_guid_t *preset_guid,
    void *preset_cfg,
    uint32_t *out_exc_code
) {
    int32_t status = KUKU_NVENC_SEH_CRASH_STATUS;
    if (out_exc_code != NULL) {
        *out_exc_code = 0u;
    }
    if (fn == NULL || codec_guid == NULL || preset_guid == NULL) {
        return KUKU_NVENC_ERR_INVALID_PTR;
    }
    __try {
        status = fn(encoder, *codec_guid, *preset_guid, preset_cfg);
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        if (out_exc_code != NULL) {
            *out_exc_code = (uint32_t)GetExceptionCode();
        }
        status = KUKU_NVENC_SEH_CRASH_STATUS;
    }
    return status;
}

int32_t kuku_nvenc_seh_get_encode_preset_config(
    kuku_nvenc_fn_get_preset_t fn,
    void *encoder,
    const kuku_nvenc_guid_t *codec_guid,
    const kuku_nvenc_guid_t *preset_guid,
    void *preset_cfg,
    uint32_t *out_exc_code
) {
    return kuku_nvenc_seh_get_encode_preset_config_inner(
        fn,
        encoder,
        codec_guid,
        preset_guid,
        preset_cfg,
        out_exc_code
    );
}

static __declspec(noinline) int32_t kuku_nvenc_seh_get_encode_preset_config_ex_inner(
    kuku_nvenc_fn_get_preset_ex_t fn,
    void *encoder,
    const kuku_nvenc_guid_t *codec_guid,
    const kuku_nvenc_guid_t *preset_guid,
    uint32_t tuning_info,
    void *preset_cfg,
    uint32_t *out_exc_code
) {
    int32_t status = KUKU_NVENC_SEH_CRASH_STATUS;
    if (out_exc_code != NULL) {
        *out_exc_code = 0u;
    }
    if (fn == NULL || codec_guid == NULL || preset_guid == NULL) {
        return KUKU_NVENC_ERR_INVALID_PTR;
    }
    __try {
        status = fn(encoder, *codec_guid, *preset_guid, tuning_info, preset_cfg);
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        if (out_exc_code != NULL) {
            *out_exc_code = (uint32_t)GetExceptionCode();
        }
        status = KUKU_NVENC_SEH_CRASH_STATUS;
    }
    return status;
}

int32_t kuku_nvenc_seh_get_encode_preset_config_ex(
    kuku_nvenc_fn_get_preset_ex_t fn,
    void *encoder,
    const kuku_nvenc_guid_t *codec_guid,
    const kuku_nvenc_guid_t *preset_guid,
    uint32_t tuning_info,
    void *preset_cfg,
    uint32_t *out_exc_code
) {
    return kuku_nvenc_seh_get_encode_preset_config_ex_inner(
        fn,
        encoder,
        codec_guid,
        preset_guid,
        tuning_info,
        preset_cfg,
        out_exc_code
    );
}

#endif /* defined(_MSC_VER) */
