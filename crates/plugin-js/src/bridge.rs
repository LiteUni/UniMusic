use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use plugin_http::{FetchPool, FetchReply, FetchRequest};
use quickjs_oxide::engine::api::core::{
    CallableRef, CompleteOrdinaryPropertyDescriptor, Context, JsString, NativeErrorKind, ObjectRef,
    PromiseCapability, Runtime, RuntimeError, Scope, Value,
};

use crate::worker::{FetchCompletion, HostMsg};

const MAX_PENDING_FETCHES: usize = 128;
const MAX_TIMERS: usize = 512;
const MAX_URL_BYTES: usize = 64 * 1024;
const MAX_HEADERS: usize = 128;
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_REQUEST_BODY_BYTES: usize = 16 * 1024 * 1024;
const MAX_TEXT_DECODE_BYTES: usize = 32 * 1024 * 1024;

pub(crate) struct PendingFetch {
    pub(crate) cap: PromiseCapability,
    pub(crate) plugin_id: Option<u32>,
    pub(crate) want_array_buffer: bool,
}

pub(crate) struct TimerEntry {
    pub(crate) callback: CallableRef,
    pub(crate) plugin_id: Option<u32>,
    pub(crate) fire_at: Instant,
    pub(crate) interval: Option<Duration>,
}

pub(crate) struct BridgeState<'a> {
    pub(crate) fetch_pool: &'a FetchPool,
    pub(crate) msg_tx: &'a mpsc::Sender<HostMsg>,
    pub(crate) pending_fetches: &'a Rc<RefCell<HashMap<u64, PendingFetch>>>,
    pub(crate) pending_timers: &'a Rc<RefCell<HashMap<u64, TimerEntry>>>,
    pub(crate) next_id: &'a Rc<Cell<u64>>,
    pub(crate) current_plugin_id: &'a Rc<Cell<Option<u32>>>,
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
    register_text_decode(context, &bridge)?;

    let key = runtime.intern_property_key("__unimusic")?;
    context.set_property(&global, &key, Value::Object(bridge))?;
    Ok(())
}

fn is_valid_header_name(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

fn is_valid_header_value(value: &str) -> bool {
    !value
        .bytes()
        .any(|b| b == b'\0' || b == b'\r' || b == b'\n' || (b < 0x20 && b != b'\t') || b == 0x7f)
}

fn validate_fetch_url(scope: &mut Scope<'_>, url: &str) -> Result<(), RuntimeError> {
    let has_http_scheme = url
        .get(..7)
        .is_some_and(|s| s.eq_ignore_ascii_case("http://"))
        || url
            .get(..8)
            .is_some_and(|s| s.eq_ignore_ascii_case("https://"));
    if url.is_empty()
        || url.len() > MAX_URL_BYTES
        || url.bytes().any(|b| b.is_ascii_control())
        || !has_http_scheme
    {
        return Err(scope.throw_error(
            NativeErrorKind::Type,
            &format!("invalid or unsupported fetch URL: {url}"),
        ));
    }
    Ok(())
}

fn read_headers_object(
    scope: &mut Scope<'_>,
    headers_val: Value,
) -> Result<HashMap<String, String>, RuntimeError> {
    let Value::Object(headers_obj) = headers_val else {
        return Ok(HashMap::new());
    };
    let keys = scope.own_property_keys(&headers_obj)?;
    if keys.len() > MAX_HEADERS {
        return Err(scope.throw_error(NativeErrorKind::Range, "too many HTTP request headers"));
    }
    let mut out = HashMap::with_capacity(keys.len());
    let mut total_bytes = 0usize;
    for key in keys {
        let Some(key_js) = key.to_js_string() else {
            continue;
        };
        let Some(CompleteOrdinaryPropertyDescriptor::Data {
            value, enumerable, ..
        }) = scope.get_own_property(&headers_obj, &key)?
        else {
            continue;
        };
        if !enumerable || matches!(value, Value::Undefined | Value::Null) {
            continue;
        }
        let name = key_js.to_utf8_lossy();
        if !is_valid_header_name(&name) {
            return Err(scope.throw_error(
                NativeErrorKind::Type,
                &format!("invalid HTTP header name: {name}"),
            ));
        }
        let val_text = scope.to_js_string(&value)?.to_utf8_lossy();
        if !is_valid_header_value(&val_text) {
            return Err(scope.throw_error(
                NativeErrorKind::Type,
                &format!("invalid HTTP header value for {name}"),
            ));
        }
        total_bytes = total_bytes
            .saturating_add(name.len())
            .saturating_add(val_text.len());
        if total_bytes > MAX_HEADER_BYTES {
            return Err(scope.throw_error(
                NativeErrorKind::Range,
                "HTTP request headers exceed maximum size",
            ));
        }
        out.insert(name, val_text);
    }
    Ok(out)
}

fn parse_fetch_request(
    scope: &mut Scope<'_>,
    method: &str,
    url: String,
    headers_val: Value,
    body: Option<String>,
    timeout_ms: f64,
) -> Result<FetchRequest, RuntimeError> {
    let trimmed_method = method.trim().to_ascii_uppercase();
    if !matches!(
        trimmed_method.as_str(),
        "GET" | "HEAD" | "DELETE" | "POST" | "PUT" | "PATCH"
    ) {
        return Err(scope.throw_error(
            NativeErrorKind::Type,
            &format!("unsupported HTTP method: {method}"),
        ));
    }
    validate_fetch_url(scope, &url)?;
    if let Some(ref body_str) = body
        && body_str.len() > MAX_REQUEST_BODY_BYTES
    {
        return Err(scope.throw_error(
            NativeErrorKind::Range,
            "HTTP request body exceeds maximum size",
        ));
    }
    let headers = read_headers_object(scope, headers_val)?;
    let clamped_timeout = if timeout_ms.is_finite() && timeout_ms > 0.0 {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "clamped positive finite timeout fits u64"
        )]
        Some(timeout_ms.clamp(100.0, 60_000.0) as u64)
    } else {
        Some(10_000)
    };
    Ok(FetchRequest {
        method: trimmed_method,
        url,
        headers,
        body,
        timeout_ms: clamped_timeout,
    })
}

fn send_fetch_completion(tx_reply: &mpsc::Sender<HostMsg>, reply: FetchReply) {
    let FetchReply::Done { req_id, response } = reply;
    let (body_bytes, decode_err) = if response.body_base64.is_empty() {
        (Vec::new(), None)
    } else {
        match base64::engine::general_purpose::STANDARD.decode(response.body_base64.trim()) {
            Ok(bytes) => (bytes, None),
            Err(e) => (Vec::new(), Some(format!("invalid response base64: {e}"))),
        }
    };
    let completion = FetchCompletion {
        req_id,
        status: response.status,
        status_text: response.status_text,
        headers: response.headers,
        body_bytes,
        error: response.error.or(decode_err),
        code: response.code,
    };
    let _ = tx_reply.send(HostMsg::FetchDone(Box::new(completion)));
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
    let plugin_id_ref = Rc::clone(state.current_plugin_id);

    context.define_function(
        bridge,
        "fetch",
        6,
        move |scope: &mut Scope<'_>,
              method: String,
              url: String,
              headers_val: Value,
              body: Option<String>,
              timeout_ms: f64,
              want_array_buffer: bool| {
            let req = parse_fetch_request(scope, &method, url, headers_val, body, timeout_ms)?;
            if fetches_ref.borrow().len() >= MAX_PENDING_FETCHES {
                return Err(
                    scope.throw_error(NativeErrorKind::Range, "too many concurrent fetch requests")
                );
            }

            let req_id = ids_fetch.get();
            ids_fetch.set(req_id + 1);
            let cap = scope.new_promise()?;
            let promise = cap.promise.clone();
            fetches_ref.borrow_mut().insert(
                req_id,
                PendingFetch {
                    cap,
                    plugin_id: plugin_id_ref.get(),
                    want_array_buffer,
                },
            );

            let tx_reply = tx_fetch.clone();
            if let Err(err) = pool.submit(req_id, req, move |reply| {
                send_fetch_completion(&tx_reply, reply);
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
    let timers_set = Rc::clone(state.pending_timers);
    let ids_timer = Rc::clone(state.next_id);
    let plugin_id_ref = Rc::clone(state.current_plugin_id);

    context.define_function(
        bridge,
        "setTimeout",
        3,
        move |scope: &mut Scope<'_>, cb: CallableRef, ms: f64, repeat: bool| {
            if timers_set.borrow().len() >= MAX_TIMERS {
                return Err(scope.throw_error(NativeErrorKind::Range, "too many active timers"));
            }
            let timer_id = ids_timer.get();
            ids_timer.set(timer_id + 1);
            let min_ms = if repeat { 10.0 } else { 0.0 };
            let delay_ms = if ms.is_finite() {
                ms.clamp(min_ms, 60_000.0)
            } else {
                min_ms
            };
            let delay = Duration::from_secs_f64(delay_ms / 1_000.0);
            timers_set.borrow_mut().insert(
                timer_id,
                TimerEntry {
                    callback: cb,
                    plugin_id: plugin_id_ref.get(),
                    fire_at: Instant::now() + delay,
                    interval: repeat.then_some(delay),
                },
            );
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
                timers_clear.borrow_mut().remove(&timer_id);
            }
            Ok(())
        },
    )?;
    Ok(())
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

fn decode_buffer_slice(
    scope: &mut Scope<'_>,
    input: &ObjectRef,
    enc: &'static encoding_rs::Encoding,
) -> Result<JsString, RuntimeError> {
    if let Some(view) = scope.typed_array_view(input)? {
        let Some(elem_count) = view.length else {
            return Err(scope.throw_error(
                NativeErrorKind::Type,
                "detached or out-of-bounds typed array",
            ));
        };
        let Some(byte_len) = elem_count.checked_mul(view.kind.size()) else {
            return Err(scope.throw_error(NativeErrorKind::Range, "typed array too large"));
        };
        if byte_len > MAX_TEXT_DECODE_BYTES {
            return Err(scope.throw_error(
                NativeErrorKind::Range,
                "textDecode input exceeds maximum size",
            ));
        }
        let Some(end) = view.byte_offset.checked_add(byte_len) else {
            return Err(scope.throw_error(NativeErrorKind::Range, "typed array offset overflow"));
        };
        return scope
            .with_array_buffer_bytes(&view.buffer, |buf| {
                let slice = buf.get(view.byte_offset..end).unwrap_or_default();
                JsString::try_from_utf8(&enc.decode(slice).0)
            })?
            .map_err(RuntimeError::from);
    }

    if let Some(byte_len) = scope.array_buffer_len(input)? {
        if byte_len > MAX_TEXT_DECODE_BYTES {
            return Err(scope.throw_error(
                NativeErrorKind::Range,
                "textDecode input exceeds maximum size",
            ));
        }
        return scope
            .with_array_buffer_bytes(input, |buf| JsString::try_from_utf8(&enc.decode(buf).0))?
            .map_err(RuntimeError::from);
    }

    Err(scope.throw_error(NativeErrorKind::Type, "expected Uint8Array or ArrayBuffer"))
}

fn register_text_decode(context: &Context, bridge: &ObjectRef) -> Result<(), RuntimeError> {
    context.define_function(
        bridge,
        "textDecode",
        2,
        |scope: &mut Scope<'_>, input: ObjectRef, label: String| {
            if label.len() > 64 {
                return Err(scope.throw_error(NativeErrorKind::Range, "encoding label too long"));
            }
            let enc = resolve_encoding(scope, &label)?;
            decode_buffer_slice(scope, &input, enc)
        },
    )?;
    Ok(())
}
