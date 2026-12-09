//! Thread-pinned engine handle registry for JNI and multi-threaded embedders.
//!
//! `SoftnMobileEngine` owns `!Send` VM state (`zipp_vm::embed::ScriptState`) and
//! interacts with thread-local canvas/2D/WebGL registries (`canvas`, `canvas2d`,
//! `webgl`). Calling methods on it from arbitrary ART/UI/render threads or
//! freeing a raw pointer while another thread is in flight is undefined behavior.
//!
//! Each engine instance is therefore created, driven, and dropped exclusively on
//! its own dedicated worker thread (`EngineActor`), addressed by a monotonic
//! non-zero `i64` handle stored in a global `RwLock<HashMap<i64, Arc<EngineActor>>>`.
//! `destroy(handle)` removes the entry and signals shutdown: any in-flight call
//! holding an `Arc<EngineActor>` finishes safely, and subsequent calls on the
//! destroyed handle return harmless defaults without ever touching freed memory.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use std::thread::JoinHandle;

use crate::engine::{HostDeviceInfo, InteractionResult, PendingDeviceRequest, SoftnMobileEngine};

struct EngineActor {
    tx: Sender<Cmd>,
    /// Reusable framebuffer shared between the actor thread and JNI render caller
    /// so `render_rgba` avoids per-frame heap allocations without passing raw pointers.
    render_buf: Arc<Mutex<Vec<u8>>>,
    join: Mutex<Option<JoinHandle<()>>>,
}

enum Cmd {
    Resize {
        width: u32,
        height: u32,
        density: f32,
        reply: Sender<()>,
    },
    Render {
        max_len: usize,
        reply: Sender<Option<usize>>,
    },
    Tap {
        x: f32,
        y: f32,
        reply: Sender<InteractionResult>,
    },
    Scroll {
        delta_y: f32,
        reply: Sender<bool>,
    },
    Scroll2D {
        delta_x: f32,
        delta_y: f32,
        reply: Sender<bool>,
    },
    PointerDown {
        x: f32,
        y: f32,
        reply: Sender<bool>,
    },
    PointerMove {
        x: f32,
        y: f32,
        reply: Sender<InteractionResult>,
    },
    PointerUp {
        x: f32,
        y: f32,
        reply: Sender<InteractionResult>,
    },
    SelectOption {
        flid: u32,
        index: i32,
        reply: Sender<InteractionResult>,
    },
    TextInput {
        text: String,
        reply: Sender<InteractionResult>,
    },
    SubmitIme {
        reply: Sender<InteractionResult>,
    },
    ResolveDeviceCall {
        request_id: u64,
        ok: bool,
        payload: String,
        reply: Sender<InteractionResult>,
    },
    DrainPendingCalls {
        reply: Sender<Vec<PendingDeviceRequest>>,
    },
    Tick {
        reply: Sender<InteractionResult>,
    },
    BundleInfo {
        reply: Sender<String>,
    },
    ClearCache {
        reply: Sender<String>,
    },
    ClearSiteData {
        reply: Sender<String>,
    },
    Shutdown,
}

static NEXT_HANDLE: AtomicI64 = AtomicI64::new(1);
static REGISTRY: LazyLock<RwLock<HashMap<i64, Arc<EngineActor>>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

fn lookup(handle: i64) -> Option<Arc<EngineActor>> {
    if handle <= 0 {
        return None;
    }
    REGISTRY
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(&handle)
        .cloned()
}

/// Spawn a dedicated worker thread, boot `SoftnMobileEngine` on that thread,
/// and return an opaque positive handle ID.
pub fn create(
    bundle_bytes: Vec<u8>,
    data_dir: PathBuf,
    width: u32,
    height: u32,
    density: f32,
    host_info: HostDeviceInfo,
) -> Result<(i64, String), String> {
    let (tx, rx) = mpsc::channel::<Cmd>();
    let (boot_tx, boot_rx) = mpsc::channel::<Result<String, String>>();
    let render_buf = Arc::new(Mutex::new(Vec::<u8>::new()));
    let worker_buf = Arc::clone(&render_buf);

    let join = std::thread::Builder::new()
        .name("zipp-mobile-engine".into())
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            let boot = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                SoftnMobileEngine::load_bundle(
                    &bundle_bytes,
                    &data_dir,
                    width,
                    height,
                    density,
                    host_info,
                )
            }));
            let mut engine = match boot {
                Ok(Ok(eng)) => {
                    let info = eng.bundle_info_json();
                    let _ = boot_tx.send(Ok(info));
                    eng
                }
                Ok(Err(e)) => {
                    let _ = boot_tx.send(Err(e));
                    return;
                }
                Err(_) => {
                    let _ = boot_tx.send(Err("SoftnMobileEngine panicked during boot".into()));
                    return;
                }
            };

            while let Ok(cmd) = rx.recv() {
                match cmd {
                    Cmd::Shutdown => break,
                    Cmd::Resize {
                        width,
                        height,
                        density,
                        reply,
                    } => {
                        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            engine.resize(width, height, density);
                        }));
                        let _ = reply.send(());
                    }
                    Cmd::Render { max_len, reply } => {
                        let written =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                let expected = engine.rgba_byte_len()?;
                                if expected > max_len {
                                    return None;
                                }
                                let mut buf = worker_buf.lock().unwrap_or_else(|e| e.into_inner());
                                if buf.len() < expected {
                                    buf.resize(expected, 0);
                                }
                                if engine.render_rgba(&mut buf[..expected]) {
                                    Some(expected)
                                } else {
                                    None
                                }
                            }))
                            .ok()
                            .flatten();
                        let _ = reply.send(written);
                    }
                    Cmd::Tap { x, y, reply } => {
                        if let Ok(res) =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                engine.on_tap(x, y)
                            }))
                        {
                            let _ = reply.send(res);
                        }
                    }
                    Cmd::Scroll { delta_y, reply } => {
                        let moved =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                engine.on_scroll(delta_y)
                            }))
                            .unwrap_or(false);
                        let _ = reply.send(moved);
                    }
                    Cmd::Scroll2D {
                        delta_x,
                        delta_y,
                        reply,
                    } => {
                        let moved =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                engine.on_scroll_2d(delta_x, delta_y)
                            }))
                            .unwrap_or(false);
                        let _ = reply.send(moved);
                    }
                    Cmd::PointerDown { x, y, reply } => {
                        let captured =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                engine.on_pointer_down(x, y)
                            }))
                            .unwrap_or(false);
                        let _ = reply.send(captured);
                    }
                    Cmd::PointerMove { x, y, reply } => {
                        if let Ok(res) =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                engine.on_pointer_move(x, y)
                            }))
                        {
                            let _ = reply.send(res);
                        }
                    }
                    Cmd::PointerUp { x, y, reply } => {
                        if let Ok(res) =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                engine.on_pointer_up(x, y)
                            }))
                        {
                            let _ = reply.send(res);
                        }
                    }
                    Cmd::SelectOption { flid, index, reply } => {
                        if let Ok(res) =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                engine.on_select_option(flid, index)
                            }))
                        {
                            let _ = reply.send(res);
                        }
                    }
                    Cmd::TextInput { text, reply } => {
                        if let Ok(res) =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                engine.on_text_input(&text)
                            }))
                        {
                            let _ = reply.send(res);
                        }
                    }
                    Cmd::SubmitIme { reply } => {
                        if let Ok(res) =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                engine.on_submit_ime()
                            }))
                        {
                            let _ = reply.send(res);
                        }
                    }
                    Cmd::ResolveDeviceCall {
                        request_id,
                        ok,
                        payload,
                        reply,
                    } => {
                        if let Ok(res) =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                engine.resolve_device_call(request_id, ok, &payload)
                            }))
                        {
                            let _ = reply.send(res);
                        }
                    }
                    Cmd::DrainPendingCalls { reply } => {
                        let calls =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                engine.drain_pending_calls()
                            }))
                            .unwrap_or_default();
                        let _ = reply.send(calls);
                    }
                    Cmd::Tick { reply } => {
                        if let Ok(res) =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                engine.tick()
                            }))
                        {
                            let _ = reply.send(res);
                        }
                    }
                    Cmd::BundleInfo { reply } => {
                        let info =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                engine.bundle_info_json()
                            }))
                            .unwrap_or_else(|_| "{}".to_string());
                        let _ = reply.send(info);
                    }
                    Cmd::ClearCache { reply } => {
                        let out =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                engine.clear_cache()
                            }))
                            .unwrap_or_else(|_| r#"{"ok":false}"#.to_string());
                        let _ = reply.send(out);
                    }
                    Cmd::ClearSiteData { reply } => {
                        let out =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                engine.clear_site_data()
                            }))
                            .unwrap_or_else(|_| r#"{"ok":false}"#.to_string());
                        let _ = reply.send(out);
                    }
                }
            }

            // Clean up per-thread canvas / WebGL state before exiting the thread.
            crate::canvas::forget_shown();
            crate::canvas2d::clear_all();
            #[cfg(target_os = "android")]
            crate::webgl::reset_all();
            drop(engine);
        })
        .map_err(|e| format!("failed to spawn engine thread: {e}"))?;

    let info = match boot_rx.recv() {
        Ok(Ok(info)) => info,
        Ok(Err(e)) => {
            let _ = join.join();
            return Err(e);
        }
        Err(_) => {
            let _ = join.join();
            return Err("engine thread terminated during boot".into());
        }
    };

    let handle = NEXT_HANDLE.fetch_add(1, Ordering::Relaxed);
    let actor = Arc::new(EngineActor {
        tx,
        render_buf,
        join: Mutex::new(Some(join)),
    });
    REGISTRY
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .insert(handle, actor);
    Ok((handle, info))
}

pub fn resize(handle: i64, width: u32, height: u32, density: f32) {
    let Some(actor) = lookup(handle) else { return };
    let (reply, rx) = mpsc::channel();
    if actor
        .tx
        .send(Cmd::Resize {
            width,
            height,
            density,
            reply,
        })
        .is_ok()
    {
        let _ = rx.recv();
    }
}

pub fn render_rgba(handle: i64, out_rgba: &mut [u8]) -> bool {
    let Some(actor) = lookup(handle) else {
        return false;
    };
    let (reply, rx) = mpsc::channel();
    if actor
        .tx
        .send(Cmd::Render {
            max_len: out_rgba.len(),
            reply,
        })
        .is_err()
    {
        return false;
    }
    let Ok(Some(written)) = rx.recv() else {
        return false;
    };
    let buf = actor.render_buf.lock().unwrap_or_else(|e| e.into_inner());
    if written <= buf.len() && written <= out_rgba.len() {
        out_rgba[..written].copy_from_slice(&buf[..written]);
        true
    } else {
        false
    }
}

pub fn on_tap(handle: i64, x: f32, y: f32) -> Option<InteractionResult> {
    let actor = lookup(handle)?;
    let (reply, rx) = mpsc::channel();
    actor.tx.send(Cmd::Tap { x, y, reply }).ok()?;
    rx.recv().ok()
}

pub fn on_scroll(handle: i64, delta_y: f32) -> bool {
    let Some(actor) = lookup(handle) else {
        return false;
    };
    let (reply, rx) = mpsc::channel();
    if actor.tx.send(Cmd::Scroll { delta_y, reply }).is_err() {
        return false;
    }
    rx.recv().unwrap_or(false)
}

pub fn on_scroll_2d(handle: i64, delta_x: f32, delta_y: f32) -> bool {
    let Some(actor) = lookup(handle) else {
        return false;
    };
    let (reply, rx) = mpsc::channel();
    if actor
        .tx
        .send(Cmd::Scroll2D {
            delta_x,
            delta_y,
            reply,
        })
        .is_err()
    {
        return false;
    }
    rx.recv().unwrap_or(false)
}

pub fn on_pointer_down(handle: i64, x: f32, y: f32) -> bool {
    let Some(actor) = lookup(handle) else {
        return false;
    };
    let (reply, rx) = mpsc::channel();
    if actor.tx.send(Cmd::PointerDown { x, y, reply }).is_err() {
        return false;
    }
    rx.recv().unwrap_or(false)
}

pub fn on_pointer_move(handle: i64, x: f32, y: f32) -> Option<InteractionResult> {
    let actor = lookup(handle)?;
    let (reply, rx) = mpsc::channel();
    actor.tx.send(Cmd::PointerMove { x, y, reply }).ok()?;
    rx.recv().ok()
}

pub fn on_pointer_up(handle: i64, x: f32, y: f32) -> Option<InteractionResult> {
    let actor = lookup(handle)?;
    let (reply, rx) = mpsc::channel();
    actor.tx.send(Cmd::PointerUp { x, y, reply }).ok()?;
    rx.recv().ok()
}

pub fn on_select_option(handle: i64, flid: u32, index: i32) -> Option<InteractionResult> {
    let actor = lookup(handle)?;
    let (reply, rx) = mpsc::channel();
    actor.tx.send(Cmd::SelectOption { flid, index, reply }).ok()?;
    rx.recv().ok()
}

pub fn on_text_input(handle: i64, text: String) -> Option<InteractionResult> {
    let actor = lookup(handle)?;
    let (reply, rx) = mpsc::channel();
    actor.tx.send(Cmd::TextInput { text, reply }).ok()?;
    rx.recv().ok()
}

pub fn on_submit_ime(handle: i64) -> Option<InteractionResult> {
    let actor = lookup(handle)?;
    let (reply, rx) = mpsc::channel();
    actor.tx.send(Cmd::SubmitIme { reply }).ok()?;
    rx.recv().ok()
}

pub fn resolve_device_call(
    handle: i64,
    request_id: u64,
    ok: bool,
    payload: String,
) -> Option<InteractionResult> {
    let actor = lookup(handle)?;
    let (reply, rx) = mpsc::channel();
    actor
        .tx
        .send(Cmd::ResolveDeviceCall {
            request_id,
            ok,
            payload,
            reply,
        })
        .ok()?;
    rx.recv().ok()
}

pub fn drain_pending_calls(handle: i64) -> Vec<PendingDeviceRequest> {
    let Some(actor) = lookup(handle) else {
        return Vec::new();
    };
    let (reply, rx) = mpsc::channel();
    if actor.tx.send(Cmd::DrainPendingCalls { reply }).is_err() {
        return Vec::new();
    }
    rx.recv().unwrap_or_default()
}

pub fn tick(handle: i64) -> Option<InteractionResult> {
    let actor = lookup(handle)?;
    let (reply, rx) = mpsc::channel();
    actor.tx.send(Cmd::Tick { reply }).ok()?;
    rx.recv().ok()
}

pub fn bundle_info_json(handle: i64) -> String {
    let Some(actor) = lookup(handle) else {
        return "{}".to_string();
    };
    let (reply, rx) = mpsc::channel();
    if actor.tx.send(Cmd::BundleInfo { reply }).is_err() {
        return "{}".to_string();
    }
    rx.recv().unwrap_or_else(|_| "{}".to_string())
}

pub fn clear_cache(handle: i64) -> String {
    let Some(actor) = lookup(handle) else {
        return r#"{"ok":false}"#.to_string();
    };
    let (reply, rx) = mpsc::channel();
    if actor.tx.send(Cmd::ClearCache { reply }).is_err() {
        return r#"{"ok":false}"#.to_string();
    }
    rx.recv().unwrap_or_else(|_| r#"{"ok":false}"#.to_string())
}

pub fn clear_site_data(handle: i64) -> String {
    let Some(actor) = lookup(handle) else {
        return r#"{"ok":false}"#.to_string();
    };
    let (reply, rx) = mpsc::channel();
    if actor.tx.send(Cmd::ClearSiteData { reply }).is_err() {
        return r#"{"ok":false}"#.to_string();
    }
    rx.recv().unwrap_or_else(|_| r#"{"ok":false}"#.to_string())
}

/// Remove `handle` from the registry, stop its worker thread cleanly, and wait
/// for any in-flight command to finish. Idempotent on invalid or repeated handles.
pub fn destroy(handle: i64) {
    if handle <= 0 {
        return;
    }
    let removed = REGISTRY
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&handle);
    if let Some(actor) = removed {
        let _ = actor.tx.send(Cmd::Shutdown);
        if let Some(join) = actor.join.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = join.join();
        }
    }
}
