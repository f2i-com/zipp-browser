//! Android JNI bindings for `com.softn.android.SoftnNative`.
//!
//! Every `SoftnMobileEngine` lives on its own thread-pinned `crate::actor`
//! worker addressed by a monotonic positive `jlong` handle in a global
//! `RwLock<HashMap<i64, Arc<EngineActor>>>` registry — preventing raw-pointer
//! use-after-free on `nativeDestroy`, cross-thread `!Send` UB, `thread_local!`
//! canvas/WebGL corruption, and mutex poisoning. All JNI entry points are
//! additionally wrapped in `std::panic::catch_unwind`.

use std::path::PathBuf;

use jni::objects::{JByteArray, JByteBuffer, JClass, JString};
use jni::sys::{jboolean, jfloat, jint, jlong, jstring, JNI_FALSE, JNI_TRUE};
use jni::JNIEnv;
use serde_json::json;

use crate::actor;
use crate::engine::{HostDeviceInfo, InteractionResult};

fn init_android_logging() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        android_logger::init_once(
            android_logger::Config::default()
                .with_max_level(log::LevelFilter::Info)
                .with_tag("SoftN"),
        );
    });
}

fn clamp_density(d: jfloat) -> f32 {
    if d.is_finite() {
        d.clamp(0.5, 8.0)
    } else {
        1.0
    }
}

fn jstr(env: &mut JNIEnv, s: &str) -> jstring {
    if env.exception_check().unwrap_or(true) {
        return std::ptr::null_mut();
    }
    env.new_string(s)
        .map(|js| js.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

fn result_to_json(res: Option<InteractionResult>) -> String {
    res.and_then(|r| serde_json::to_string(&r).ok())
        .unwrap_or_else(|| "{}".to_string())
}

#[no_mangle]
pub extern "system" fn Java_com_softn_android_SoftnNative_nativeCreate(
    mut env: JNIEnv,
    _class: JClass,
    bundle_bytes: JByteArray,
    data_dir: JString,
    width: jint,
    height: jint,
    density: jfloat,
    device_info_json: JString,
) -> jlong {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        init_android_logging();

        let Ok(bytes) = env.convert_byte_array(&bundle_bytes) else {
            log::error!("nativeCreate: failed to read bundle bytes");
            return 0;
        };
        let Ok(data_dir_str) = env.get_string(&data_dir) else {
            log::error!("nativeCreate: failed to read dataDir");
            return 0;
        };
        let data_dir_path = PathBuf::from(data_dir_str.to_string_lossy().into_owned());

        let host_info: HostDeviceInfo = env
            .get_string(&device_info_json)
            .ok()
            .and_then(|s| serde_json::from_str(&s.to_string_lossy()).ok())
            .unwrap_or_default();

        match actor::create(
            bytes,
            data_dir_path,
            width.clamp(1, 8192) as u32,
            height.clamp(1, 8192) as u32,
            clamp_density(density),
            host_info,
        ) {
            Ok((handle, info)) => {
                log::info!("SoftN Mobile Engine booted (handle={handle}): {info}");
                handle as jlong
            }
            Err(err) => {
                log::error!("SoftN Mobile Engine boot failed: {err}");
                0
            }
        }
    }))
    .unwrap_or_else(|_| {
        log::error!("SoftN Mobile Engine panicked during nativeCreate");
        0
    })
}

#[no_mangle]
pub extern "system" fn Java_com_softn_android_SoftnNative_nativeResize(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
    width: jint,
    height: jint,
    density: jfloat,
) {
    if handle <= 0 {
        return;
    }
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        actor::resize(
            handle,
            width.clamp(1, 8192) as u32,
            height.clamp(1, 8192) as u32,
            clamp_density(density),
        );
    }));
}

#[no_mangle]
pub extern "system" fn Java_com_softn_android_SoftnNative_nativeRender(
    env: JNIEnv,
    _class: JClass,
    handle: jlong,
    rgba_buffer: JByteBuffer,
) -> jboolean {
    if handle <= 0 {
        return JNI_FALSE;
    }
    let ok = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Ok(ptr) = env.get_direct_buffer_address(&rgba_buffer) else {
            log::error!("nativeRender: buffer is not a direct ByteBuffer");
            return false;
        };
        let Ok(cap) = env.get_direct_buffer_capacity(&rgba_buffer) else {
            return false;
        };
        if ptr.is_null() || cap == 0 {
            return false;
        }
        // SAFETY: `rgba_buffer` is a valid direct ByteBuffer pinned for this JNI call.
        let slice = unsafe { std::slice::from_raw_parts_mut(ptr, cap) };
        actor::render_rgba(handle, slice)
    })) {
        Ok(v) => v,
        Err(p) => {
            let msg = p
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| p.downcast_ref::<String>().map(String::as_str))
                .unwrap_or("unknown panic");
            log::error!("nativeRender panicked: {msg}");
            false
        }
    };

    if ok {
        JNI_TRUE
    } else {
        JNI_FALSE
    }
}

#[no_mangle]
pub extern "system" fn Java_com_softn_android_SoftnNative_nativeTap(
    mut env: JNIEnv,
    _class: JClass,
    handle: jlong,
    x: jfloat,
    y: jfloat,
) -> jstring {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if handle <= 0 {
            return jstr(&mut env, "{}");
        }
        let out = result_to_json(actor::on_tap(handle, x, y));
        jstr(&mut env, &out)
    }))
    .unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_com_softn_android_SoftnNative_nativeScroll(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
    delta_y: jfloat,
) -> jboolean {
    if handle <= 0 {
        return JNI_FALSE;
    }
    let moved = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        actor::on_scroll(handle, delta_y)
    }))
    .unwrap_or(false);
    if moved {
        JNI_TRUE
    } else {
        JNI_FALSE
    }
}

#[no_mangle]
pub extern "system" fn Java_com_softn_android_SoftnNative_nativeScroll2D(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
    delta_x: jfloat,
    delta_y: jfloat,
) -> jboolean {
    if handle <= 0 {
        return JNI_FALSE;
    }
    let moved = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        actor::on_scroll_2d(handle, delta_x, delta_y)
    }))
    .unwrap_or(false);
    if moved {
        JNI_TRUE
    } else {
        JNI_FALSE
    }
}

#[no_mangle]
pub extern "system" fn Java_com_softn_android_SoftnNative_nativePointerDown(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
    x: jfloat,
    y: jfloat,
) -> jboolean {
    if handle <= 0 {
        return JNI_FALSE;
    }
    let captured = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        actor::on_pointer_down(handle, x, y)
    }))
    .unwrap_or(false);
    if captured {
        JNI_TRUE
    } else {
        JNI_FALSE
    }
}

#[no_mangle]
pub extern "system" fn Java_com_softn_android_SoftnNative_nativePointerMove(
    mut env: JNIEnv,
    _class: JClass,
    handle: jlong,
    x: jfloat,
    y: jfloat,
) -> jstring {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if handle <= 0 {
            return jstr(&mut env, "{}");
        }
        let out = result_to_json(actor::on_pointer_move(handle, x, y));
        jstr(&mut env, &out)
    }))
    .unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_com_softn_android_SoftnNative_nativePointerUp(
    mut env: JNIEnv,
    _class: JClass,
    handle: jlong,
    x: jfloat,
    y: jfloat,
) -> jstring {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if handle <= 0 {
            return jstr(&mut env, "{}");
        }
        let out = result_to_json(actor::on_pointer_up(handle, x, y));
        jstr(&mut env, &out)
    }))
    .unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_com_softn_android_SoftnNative_nativeSelectOption(
    mut env: JNIEnv,
    _class: JClass,
    handle: jlong,
    flid: jint,
    index: jint,
) -> jstring {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if handle <= 0 {
            return jstr(&mut env, "{}");
        }
        let out = result_to_json(actor::on_select_option(handle, flid as u32, index));
        jstr(&mut env, &out)
    }))
    .unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_com_softn_android_SoftnNative_nativeTextInput(
    mut env: JNIEnv,
    _class: JClass,
    handle: jlong,
    text: JString,
) -> jstring {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if handle <= 0 {
            return jstr(&mut env, "{}");
        }
        let txt = env
            .get_string(&text)
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let out = result_to_json(actor::on_text_input(handle, txt));
        jstr(&mut env, &out)
    }))
    .unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_com_softn_android_SoftnNative_nativeSubmitIme(
    mut env: JNIEnv,
    _class: JClass,
    handle: jlong,
) -> jstring {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if handle <= 0 {
            return jstr(&mut env, "{}");
        }
        let out = result_to_json(actor::on_submit_ime(handle));
        jstr(&mut env, &out)
    }))
    .unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_com_softn_android_SoftnNative_nativeResolveDeviceCall(
    mut env: JNIEnv,
    _class: JClass,
    handle: jlong,
    request_id: jlong,
    ok: jboolean,
    payload_json: JString,
) -> jstring {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if handle <= 0 {
            return jstr(&mut env, "{}");
        }
        let payload = env
            .get_string(&payload_json)
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let out = result_to_json(actor::resolve_device_call(
            handle,
            request_id as u64,
            ok == JNI_TRUE,
            payload,
        ));
        jstr(&mut env, &out)
    }))
    .unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_com_softn_android_SoftnNative_nativeDrainPendingCalls(
    mut env: JNIEnv,
    _class: JClass,
    handle: jlong,
) -> jstring {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if handle <= 0 {
            return jstr(&mut env, "[]");
        }
        let calls = actor::drain_pending_calls(handle);
        let out = serde_json::to_string(&calls).unwrap_or_else(|_| "[]".to_string());
        jstr(&mut env, &out)
    }))
    .unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_com_softn_android_SoftnNative_nativeTick(
    mut env: JNIEnv,
    _class: JClass,
    handle: jlong,
) -> jstring {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if handle <= 0 {
            return jstr(&mut env, "{}");
        }
        let out = result_to_json(actor::tick(handle));
        jstr(&mut env, &out)
    }))
    .unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_com_softn_android_SoftnNative_nativeGetBundleInfo(
    mut env: JNIEnv,
    _class: JClass,
    handle: jlong,
) -> jstring {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if handle <= 0 {
            return jstr(&mut env, &json!({}).to_string());
        }
        let out = actor::bundle_info_json(handle);
        jstr(&mut env, &out)
    }))
    .unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_com_softn_android_SoftnNative_nativeClearCache(
    mut env: JNIEnv,
    _class: JClass,
    handle: jlong,
) -> jstring {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if handle <= 0 {
            return jstr(&mut env, r#"{"ok":false}"#);
        }
        let out = actor::clear_cache(handle);
        jstr(&mut env, &out)
    }))
    .unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_com_softn_android_SoftnNative_nativeClearSiteData(
    mut env: JNIEnv,
    _class: JClass,
    handle: jlong,
) -> jstring {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if handle <= 0 {
            return jstr(&mut env, r#"{"ok":false}"#);
        }
        let out = actor::clear_site_data(handle);
        jstr(&mut env, &out)
    }))
    .unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_com_softn_android_SoftnNative_nativeDestroy(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
) {
    if handle <= 0 {
        return;
    }
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        actor::destroy(handle);
    }));
}
