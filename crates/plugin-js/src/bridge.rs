use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use plugin_http::{FetchPool, FetchReply, FetchRequest};
use quickjs_oxide::engine::api::core::{
    CallableRef, Context, NativeErrorKind, ObjectRef, PromiseCapability, Runtime, RuntimeError,
    Scope, Value,
};

use crate::worker::PluginMsg;

pub(crate) struct TimerEntry {
    pub(crate) callback: CallableRef,
    pub(crate) cancelled: Arc<AtomicBool>,
}

pub(crate) struct BridgeState<'a> {
    pub(crate) fetch_pool: &'a FetchPool,
    pub(crate) msg_tx: &'a mpsc::Sender<PluginMsg>,
    pub(crate) pending_fetches: &'a Rc<RefCell<HashMap<u64, PromiseCapability>>>,
    pub(crate) pending_timers: &'a Rc<RefCell<HashMap<u64, TimerEntry>>>,
    pub(crate) next_id: &'a Rc<Cell<u64>>,
    pub(crate) logs: &'a Rc<RefCell<Vec<String>>>,
}

pub(crate) fn install_host_bridge(
    runtime: &Runtime,
    context: &Context,
    state: &BridgeState<'_>,
) -> Result<(), RuntimeError> {
    let global = context.global_object()?;
    let bridge = context.new_object()?;

    register_fetch(context, &bridge, state)?;
    register_timers(context, &bridge, state)?;
    register_log(context, &bridge, state)?;
    register_text_decode(context, &bridge)?;

    let key = runtime.intern_property_key("__unimusic")?;
    context.set_property(&global, &key, Value::Object(bridge))?;
    Ok(())
}

fn register_fetch(
    context: &Context,
    bridge: &ObjectRef,
    state: &BridgeState<'_>,
) -> Result<(), RuntimeError> {
    let pool = state.fetch_pool.clone();
    let tx_fetch = state.msg_tx.clone();
    let fetches_ref = Rc::clone(state.pending_fetches);
    let ids_fetch = Rc::clone(state.next_id);

    context.define_function(
        bridge,
        "fetch",
        1,
        move |scope: &mut Scope<'_>, req_json: String| {
            let req: FetchRequest = serde_json::from_str(&req_json).map_err(|err| {
                scope.throw_error(
                    NativeErrorKind::Type,
                    &format!("invalid fetch request: {err}"),
                )
            })?;
            let req_id = ids_fetch.get();
            ids_fetch.set(req_id + 1);
            let cap = scope.new_promise()?;
            let promise = cap.promise.clone();
            fetches_ref.borrow_mut().insert(req_id, cap);

            let tx_reply = tx_fetch.clone();
            if let Err(err) = pool.submit(req_id, req, move |reply| {
                let FetchReply::Done { req_id, response } = reply;
                let json = serde_json::to_string(&response).unwrap_or_else(|e| {
                    format!(
                        r#"{{"status":0,"statusText":"","headers":{{}},"bodyBase64":"","error":"{e}"}}"#
                    )
                });
                let _ = tx_reply.send(PluginMsg::FetchDone { req_id, json });
            }) {
                fetches_ref.borrow_mut().remove(&req_id);
                return Err(scope.throw_error(NativeErrorKind::Internal, &err));
            }
            Ok(Value::Object(promise))
        },
    )?;
    Ok(())
}

fn register_timers(
    context: &Context,
    bridge: &ObjectRef,
    state: &BridgeState<'_>,
) -> Result<(), RuntimeError> {
    let tx_timer = state.msg_tx.clone();
    let timers_set = Rc::clone(state.pending_timers);
    let ids_timer = Rc::clone(state.next_id);

    context.define_function(
        bridge,
        "setTimeout",
        3,
        move |_scope: &mut Scope<'_>, cb: CallableRef, ms: f64, repeat: bool| {
            let timer_id = ids_timer.get();
            ids_timer.set(timer_id + 1);
            let flag = Arc::new(AtomicBool::new(false));
            let entry = TimerEntry {
                callback: cb,
                cancelled: Arc::clone(&flag),
            };
            timers_set.borrow_mut().insert(timer_id, entry);
            let delay_ms = if ms.is_finite() {
                ms.clamp(0.0, 60_000.0)
            } else {
                0.0
            };
            let delay = Duration::from_secs_f64(delay_ms / 1_000.0);
            let tx = tx_timer.clone();
            std::thread::spawn(move || {
                loop {
                    std::thread::sleep(delay);
                    if flag.load(Ordering::Relaxed) {
                        break;
                    }
                    if tx.send(PluginMsg::TimerFired { timer_id, repeat }).is_err() || !repeat {
                        break;
                    }
                }
            });
            #[expect(
                clippy::cast_precision_loss,
                reason = "sequential timer IDs stay well below 2^53"
            )]
            Ok(timer_id as f64)
        },
    )?;

    let timers_clear = Rc::clone(state.pending_timers);
    context.define_function(
        bridge,
        "clearTimer",
        1,
        move |_: &mut Scope<'_>, id: f64| {
            if id.is_finite() && id >= 0.0 {
                #[expect(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "timer IDs are small non-negative integers"
                )]
                let timer_id = id as u64;
                if let Some(entry) = timers_clear.borrow_mut().remove(&timer_id) {
                    entry.cancelled.store(true, Ordering::Relaxed);
                }
            }
            Ok(())
        },
    )?;
    Ok(())
}

fn register_log(
    context: &Context,
    bridge: &ObjectRef,
    state: &BridgeState<'_>,
) -> Result<(), RuntimeError> {
    let logs_ref = Rc::clone(state.logs);
    context.define_function(
        bridge,
        "log",
        2,
        move |_: &mut Scope<'_>, level: String, text: String| {
            logs_ref.borrow_mut().push(format!("[{level}] {text}"));
            Ok(())
        },
    )?;
    Ok(())
}

fn decode_hex_bytes(scope: &mut Scope<'_>, hex_bytes: &str) -> Result<Vec<u8>, RuntimeError> {
    let raw = hex_bytes.trim();
    let (chunks, rem) = raw.as_bytes().as_chunks::<2>();
    if !rem.is_empty() {
        return Err(scope.throw_error(NativeErrorKind::Range, "invalid hex byte length"));
    }
    let mut bytes = Vec::with_capacity(chunks.len());
    for chunk in chunks {
        let pair = std::str::from_utf8(chunk)
            .map_err(|_| scope.throw_error(NativeErrorKind::Range, "invalid hex input"))?;
        let byte = u8::from_str_radix(pair, 16)
            .map_err(|_| scope.throw_error(NativeErrorKind::Range, "invalid hex input"))?;
        bytes.push(byte);
    }
    Ok(bytes)
}

fn resolve_encoding(
    scope: &mut Scope<'_>,
    label: &str,
) -> Result<&'static encoding_rs::Encoding, RuntimeError> {
    let trimmed = label.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("utf-8")
        || trimmed.eq_ignore_ascii_case("utf8")
    {
        Ok(encoding_rs::UTF_8)
    } else if trimmed.eq_ignore_ascii_case("cp936") {
        Ok(encoding_rs::GBK)
    } else {
        encoding_rs::Encoding::for_label(trimmed.as_bytes()).ok_or_else(|| {
            scope.throw_error(
                NativeErrorKind::Range,
                &format!("Unsupported text encoding: {trimmed}"),
            )
        })
    }
}

fn register_text_decode(context: &Context, bridge: &ObjectRef) -> Result<(), RuntimeError> {
    context.define_function(
        bridge,
        "textDecode",
        2,
        |scope: &mut Scope<'_>, hex_bytes: String, label: String| {
            let bytes = decode_hex_bytes(scope, &hex_bytes)?;
            let enc = resolve_encoding(scope, &label)?;
            Ok(enc.decode(&bytes).0.into_owned())
        },
    )?;
    Ok(())
}
