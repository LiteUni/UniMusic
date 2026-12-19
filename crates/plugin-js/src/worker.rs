use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use plugin_http::FetchPool;
use plugin_types::PluginMeta;
use quickjs_oxide::engine::api::core::{
    CallableRef, Context, HeapLimits, Runtime, RuntimeError, RuntimeOptions, Value,
    declare_thread_stack,
};
use quickjs_oxide_host::SystemHost;

use crate::bridge::{BridgeState, PendingFetch, TimerEntry, install_host_bridge};
use crate::error::format_runtime_error;
use crate::eval::{
    DeadlineGuard, PendingCall, build_fetch_response_object, compile_plugin, drain_settled_calls,
    invoke_plugin_method, lookup_global_callable, run_jobs_until, set_plugin_variables,
    unload_plugin,
};
use crate::host::PluginHost;

const PRELUDE_JS: &str = include_str!("../prelude/dist/prelude.js");
const PRELUDE_INIT_TIMEOUT: Duration = Duration::from_secs(30);
// Automatic GC only runs on heap growth, so an idle host would keep its peak arenas
const IDLE_GC_DELAY: Duration = Duration::from_secs(5);
const WORKER_THREAD_STACK_BYTES: usize = 8 * 1024 * 1024;
const MAX_JS_HEAP_BYTES: usize = 128 * 1024 * 1024;
const MAX_JS_STACK_SLOTS: u32 = 128 * 1024;
const MAX_JS_NATIVE_DEPTH: u32 = 256;

pub(crate) struct FetchCompletion {
    pub(crate) req_id: u64,
    pub(crate) status: u16,
    pub(crate) status_text: String,
    pub(crate) headers: HashMap<String, String>,
    pub(crate) body_bytes: Vec<u8>,
    pub(crate) error: Option<String>,
    pub(crate) code: Option<String>,
}

pub(crate) enum HostMsg {
    Load {
        id: u32,
        source: String,
        user_vars: HashMap<String, String>,
        reply: mpsc::Sender<Result<PluginMeta, String>>,
    },
    Unload {
        id: u32,
    },
    SetVariables {
        id: u32,
        user_vars: HashMap<String, String>,
        reply: mpsc::Sender<Result<(), String>>,
    },
    Call {
        id: u32,
        method: String,
        args: serde_json::Value,
        reply: mpsc::Sender<Result<String, String>>,
    },
    FetchDone(Box<FetchCompletion>),
    Shutdown,
}

struct HostCallables {
    compile: CallableRef,
    call: CallableRef,
    set_vars: CallableRef,
    unload: CallableRef,
}

struct HostEngine {
    runtime: Runtime,
    context: Context,
    callables: HostCallables,
    deadline: Rc<Cell<Option<Instant>>>,
    default_timeout: Duration,
    pending_fetches: Rc<RefCell<HashMap<u64, PendingFetch>>>,
    pending_timers: Rc<RefCell<HashMap<u64, TimerEntry>>>,
    current_plugin_id: Rc<Cell<Option<u32>>>,
    loaded_plugins: HashSet<u32>,
    active_calls: Vec<PendingCall>,
    gc_due: Option<Instant>,
}

pub(crate) fn spawn_host(fetch_pool: FetchPool, call_timeout: Duration) -> mpsc::Sender<HostMsg> {
    let (msg_tx, msg_rx) = mpsc::channel::<HostMsg>();
    let worker_tx = msg_tx.clone();

    std::thread::Builder::new()
        .name("unimusic-js-host".to_owned())
        .stack_size(WORKER_THREAD_STACK_BYTES)
        .spawn(move || {
            declare_thread_stack(WORKER_THREAD_STACK_BYTES);
            run_host(&fetch_pool, call_timeout, &worker_tx, &msg_rx);
        })
        .expect("spawn JS plugin host");

    msg_tx
}

fn eval_prelude(
    runtime: &Runtime,
    context: &Context,
    bridge_state: &BridgeState<'_>,
) -> Result<(), String> {
    install_host_bridge(runtime, context, bridge_state)
        .map_err(|err| format_runtime_error(runtime, err))?;
    context.eval(PRELUDE_JS).map_err(|err| {
        format!(
            "prelude init failed: {}",
            format_runtime_error(runtime, err)
        )
    })?;
    Ok(())
}

fn strip_host_globals(runtime: &Runtime, context: &Context) -> Result<(), RuntimeError> {
    let global = context.global_object()?;
    for name in [
        "__unimusic",
        "__unimusic_compile",
        "__unimusic_call",
        "__unimusic_set_variables",
        "__unimusic_unload",
        "__unimusic_prelude",
    ] {
        let key = runtime.intern_property_key(name)?;
        let _ = context.delete_property(&global, &key)?;
    }
    Ok(())
}

fn init_host_engine(
    fetch_pool: &FetchPool,
    default_timeout: Duration,
    msg_tx: &mpsc::Sender<HostMsg>,
) -> Result<HostEngine, String> {
    let deadline = Rc::new(Cell::new(None));
    let host = PluginHost {
        system: SystemHost::default(),
        deadline: Rc::clone(&deadline),
    };
    let options = RuntimeOptions {
        heap: HeapLimits {
            max_bytes: MAX_JS_HEAP_BYTES,
        },
        stack_limit: MAX_JS_STACK_SLOTS,
        native_depth_limit: MAX_JS_NATIVE_DEPTH,
        ..RuntimeOptions::default()
    };
    let runtime = Runtime::with_host(host, options);
    let context = runtime.context();
    let pending_fetches: Rc<RefCell<HashMap<u64, PendingFetch>>> = Rc::default();
    let pending_timers: Rc<RefCell<HashMap<u64, TimerEntry>>> = Rc::default();
    let next_id: Rc<Cell<u64>> = Rc::new(Cell::new(1));
    let current_plugin_id: Rc<Cell<Option<u32>>> = Rc::new(Cell::new(None));

    let bridge_state = BridgeState {
        fetch_pool,
        msg_tx,
        pending_fetches: &pending_fetches,
        pending_timers: &pending_timers,
        next_id: &next_id,
        current_plugin_id: &current_plugin_id,
    };

    let init_guard = DeadlineGuard::arm(
        &runtime,
        &deadline,
        Instant::now() + default_timeout.max(PRELUDE_INIT_TIMEOUT),
    );
    let eval_res = eval_prelude(&runtime, &context, &bridge_state);
    drop(init_guard);
    eval_res?;

    let callables = HostCallables {
        compile: lookup_global_callable(&runtime, &context, "__unimusic_compile")?,
        call: lookup_global_callable(&runtime, &context, "__unimusic_call")?,
        set_vars: lookup_global_callable(&runtime, &context, "__unimusic_set_variables")?,
        unload: lookup_global_callable(&runtime, &context, "__unimusic_unload")?,
    };
    strip_host_globals(&runtime, &context).map_err(|err| format_runtime_error(&runtime, err))?;

    Ok(HostEngine {
        runtime,
        context,
        callables,
        deadline,
        default_timeout,
        pending_fetches,
        pending_timers,
        current_plugin_id,
        loaded_plugins: HashSet::new(),
        active_calls: Vec::new(),
        gc_due: None,
    })
}

fn run_host(
    fetch_pool: &FetchPool,
    default_timeout: Duration,
    msg_tx: &mpsc::Sender<HostMsg>,
    msg_rx: &mpsc::Receiver<HostMsg>,
) {
    // Delay QuickJS init until the first JS plugin loads so idle hosts pay zero prelude cost
    let mut engine: Option<HostEngine> = None;
    let mut init_error: Option<String> = None;

    loop {
        let wake_at = engine.as_ref().and_then(next_wake_at);
        let Ok(msg) = recv_next_msg(msg_rx, wake_at) else {
            break;
        };
        if let Some(msg) = msg {
            if matches!(msg, HostMsg::Shutdown) {
                break;
            }
            if engine.is_none() && init_error.is_none() {
                if matches!(msg, HostMsg::Load { .. }) {
                    match init_host_engine(fetch_pool, default_timeout, msg_tx) {
                        Ok(created) => engine = Some(created),
                        Err(err) => init_error = Some(err),
                    }
                } else {
                    reply_without_engine(msg, "JS plugin not loaded");
                    continue;
                }
            }
            if let Some(ref err) = init_error {
                reply_without_engine(msg, err);
                continue;
            }
            if let Some(host) = engine.as_mut() {
                handle_host_msg(host, msg);
                host.gc_due = Some(Instant::now() + IDLE_GC_DELAY);
            }
        }
        if let Some(host) = engine.as_mut() {
            fire_due_timers(host);
            drain_settled_calls(
                &host.runtime,
                &host.context,
                &host.deadline,
                &mut host.active_calls,
            );
            if host.active_calls.is_empty()
                && host.pending_timers.borrow().is_empty()
                && host.gc_due.is_some_and(|due| Instant::now() >= due)
            {
                let _ = host.runtime.run_gc();
                host.gc_due = None;
            }
        }
    }
}

fn reply_without_engine(msg: HostMsg, err: &str) {
    match msg {
        HostMsg::Load { reply, .. } => {
            let _ = reply.send(Err(err.to_owned()));
        }
        HostMsg::SetVariables { reply, .. } => {
            let _ = reply.send(Err(err.to_owned()));
        }
        HostMsg::Call { reply, .. } => {
            let _ = reply.send(Err(err.to_owned()));
        }
        HostMsg::Unload { .. } | HostMsg::FetchDone(_) | HostMsg::Shutdown => {}
    }
}

fn next_wake_at(host: &HostEngine) -> Option<Instant> {
    let call_due = host.active_calls.iter().map(|c| c.deadline).min();
    let timer_due = host
        .pending_timers
        .borrow()
        .values()
        .map(|t| t.fire_at)
        .min();
    let gc_due = if host.active_calls.is_empty() && host.pending_timers.borrow().is_empty() {
        host.gc_due
    } else {
        None
    };
    [call_due, timer_due, gc_due].into_iter().flatten().min()
}

fn recv_next_msg(
    msg_rx: &mpsc::Receiver<HostMsg>,
    wake_at: Option<Instant>,
) -> Result<Option<HostMsg>, ()> {
    wake_at.map_or_else(
        || msg_rx.recv().map(Some).map_err(|_| ()),
        |due| {
            let wait = due.saturating_duration_since(Instant::now());
            match msg_rx.recv_timeout(wait) {
                Ok(msg) => Ok(Some(msg)),
                Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
                Err(mpsc::RecvTimeoutError::Disconnected) => Err(()),
            }
        },
    )
}

fn effective_job_limit(host: &HostEngine, plugin_id: Option<u32>) -> Instant {
    let default_limit = Instant::now() + host.default_timeout;
    let Some(pid) = plugin_id else {
        return default_limit;
    };
    host.active_calls
        .iter()
        .filter(|call| call.plugin_id == pid)
        .map(|call| call.deadline)
        .min()
        .map_or(default_limit, |d| d.min(default_limit))
}

fn fail_plugin_calls(host: &mut HostEngine, plugin_id: u32, message: &str) {
    let mut idx = 0;
    while idx < host.active_calls.len() {
        if host.active_calls[idx].plugin_id == plugin_id {
            let call = host.active_calls.swap_remove(idx);
            let _ = call.reply.send(Err(message.to_owned()));
        } else {
            idx += 1;
        }
    }
}

fn cleanup_plugin_resources(host: &HostEngine, plugin_id: u32) {
    host.pending_timers
        .borrow_mut()
        .retain(|_, entry| entry.plugin_id != Some(plugin_id));
    host.pending_fetches
        .borrow_mut()
        .retain(|_, entry| entry.plugin_id != Some(plugin_id));
}

fn handle_host_msg(host: &mut HostEngine, msg: HostMsg) {
    match msg {
        HostMsg::Shutdown => {}
        HostMsg::Load {
            id,
            source,
            user_vars,
            reply,
        } => {
            host.current_plugin_id.set(Some(id));
            let res = {
                let _guard = DeadlineGuard::arm(
                    &host.runtime,
                    &host.deadline,
                    Instant::now() + host.default_timeout,
                );
                compile_plugin(
                    &host.runtime,
                    &host.context,
                    &host.callables.compile,
                    id,
                    &source,
                    &user_vars,
                )
            };
            host.current_plugin_id.set(None);
            if res.is_ok() {
                host.loaded_plugins.insert(id);
            } else {
                cleanup_plugin_resources(host, id);
                let _ = host.runtime.run_gc();
            }
            let _ = reply.send(res);
        }
        HostMsg::Unload { id } => {
            host.loaded_plugins.remove(&id);
            cleanup_plugin_resources(host, id);
            fail_plugin_calls(host, id, "plugin unloaded");

            {
                let _guard = DeadlineGuard::arm(
                    &host.runtime,
                    &host.deadline,
                    Instant::now() + host.default_timeout,
                );
                unload_plugin(&host.context, &host.callables.unload, id);
            }
            let _ = host.runtime.run_gc();
        }
        HostMsg::SetVariables {
            id,
            user_vars,
            reply,
        } => {
            let res = {
                let _guard = DeadlineGuard::arm(
                    &host.runtime,
                    &host.deadline,
                    Instant::now() + host.default_timeout,
                );
                set_plugin_variables(
                    &host.runtime,
                    &host.context,
                    &host.callables.set_vars,
                    id,
                    &user_vars,
                )
            };
            let _ = reply.send(res);
        }
        HostMsg::Call {
            id,
            method,
            args,
            reply,
        } => handle_call(host, id, &method, &args, reply),
        HostMsg::FetchDone(completion) => handle_fetch_done(host, completion),
    }
}

fn handle_call(
    host: &mut HostEngine,
    id: u32,
    method: &str,
    args: &serde_json::Value,
    reply: mpsc::Sender<Result<String, String>>,
) {
    let call_limit = Instant::now() + host.default_timeout;
    host.current_plugin_id.set(Some(id));
    let invocation = {
        let _guard = DeadlineGuard::arm(&host.runtime, &host.deadline, call_limit);
        invoke_plugin_method(
            &host.runtime,
            &host.context,
            &host.callables.call,
            id,
            method,
            args,
        )
    };
    host.current_plugin_id.set(None);
    match invocation {
        Ok(promise) => host.active_calls.push(PendingCall {
            plugin_id: id,
            promise,
            deadline: call_limit,
            reply,
        }),
        Err(err) => {
            let _ = host.runtime.run_gc();
            let _ = reply.send(Err(err));
        }
    }
}

fn handle_fetch_done(host: &mut HostEngine, completion: Box<FetchCompletion>) {
    let Some(pending) = host.pending_fetches.borrow_mut().remove(&completion.req_id) else {
        return;
    };
    if let Some(pid) = pending.plugin_id
        && !host.loaded_plugins.contains(&pid)
    {
        return;
    }

    match build_fetch_response_object(
        &host.runtime,
        &host.context,
        &completion,
        pending.want_array_buffer,
    ) {
        Ok(resp_obj) => {
            let _ = pending
                .cap
                .resolve(&mut host.context, Value::Object(resp_obj));
        }
        Err(_) => {
            let _ = pending.cap.reject(&mut host.context, Value::Undefined);
        }
    }
    drop(completion);

    let limit = effective_job_limit(host, pending.plugin_id);
    host.current_plugin_id.set(pending.plugin_id);
    let job_res = run_jobs_until(&host.runtime, &host.deadline, limit);
    host.current_plugin_id.set(None);
    if let Err(err) = job_res {
        if let Some(pid) = pending.plugin_id {
            let msg = format_runtime_error(&host.runtime, err);
            fail_plugin_calls(host, pid, &msg);
        }
        let _ = host.runtime.run_gc();
    }
}

fn fire_due_timers(host: &mut HostEngine) {
    let now = Instant::now();
    let due_ids: Vec<u64> = host
        .pending_timers
        .borrow()
        .iter()
        .filter(|(_, entry)| entry.fire_at <= now)
        .map(|(&id, _)| id)
        .collect();

    for timer_id in due_ids {
        let (callback, plugin_id, interval) = {
            let mut map = host.pending_timers.borrow_mut();
            let Some(entry) = map.get(&timer_id) else {
                continue;
            };
            if let Some(pid) = entry.plugin_id
                && !host.loaded_plugins.contains(&pid)
            {
                map.remove(&timer_id);
                continue;
            }
            let cb = entry.callback.clone();
            let pid = entry.plugin_id;
            let interval = entry.interval;
            if interval.is_none() {
                map.remove(&timer_id);
            }
            (cb, pid, interval)
        };

        let limit = effective_job_limit(host, plugin_id);
        host.current_plugin_id.set(plugin_id);
        let run_res = {
            let _guard = DeadlineGuard::arm(&host.runtime, &host.deadline, limit);
            match host.context.call(&callback, Value::Undefined, &[]) {
                Ok(_) => host.runtime.run_jobs(),
                Err(err) => Err(err),
            }
        };
        host.current_plugin_id.set(None);

        match run_res {
            Ok(()) => {
                if let Some(step) = interval
                    && let Some(entry) = host.pending_timers.borrow_mut().get_mut(&timer_id)
                {
                    entry.fire_at = Instant::now() + step;
                }
            }
            Err(err) => {
                // Cancel failing or timed-out repeating timers so they cannot spin forever
                host.pending_timers.borrow_mut().remove(&timer_id);
                if let Some(pid) = plugin_id {
                    let msg = format_runtime_error(&host.runtime, err);
                    fail_plugin_calls(host, pid, &msg);
                }
                let _ = host.runtime.run_gc();
            }
        }
    }
}
