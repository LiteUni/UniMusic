use std::collections::HashMap;
use std::sync::{Arc, OnceLock, mpmc, mpsc};
use std::time::Instant;

use plugin_types::{HttpBatchRequest, HttpBatchResponse};
use serde::{Deserialize, Serialize};

use crate::client::{
    BATCH_OUTPUT_LIMIT_ERR, OutputBudget, account_error_response, batch_error,
    execute_batch_request_with_budget, execute_fetch_request,
};

#[derive(Clone, Copy, Debug, Default)]
pub struct BatchBudget {
    pub deadline: Option<Instant>,
    pub max_output_bytes: Option<usize>,
}

static GLOBAL_POOL: OnceLock<FetchPool> = OnceLock::new();

#[must_use]
pub fn global_fetch_pool() -> &'static FetchPool {
    GLOBAL_POOL.get_or_init(|| FetchPool::new(8))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchRequest {
    pub method: String,
    pub url: String,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    pub body: Option<String>,
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchResponse {
    pub status: u16,
    pub status_text: String,
    pub headers: HashMap<String, String>,
    pub body_base64: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

pub enum FetchReply {
    Done {
        req_id: u64,
        response: FetchResponse,
    },
}

type PoolJob = Box<dyn FnOnce() + Send>;

#[derive(Clone)]
pub struct FetchPool {
    tx: mpmc::Sender<PoolJob>,
}

impl FetchPool {
    /// # Panics
    ///
    /// Panics if the OS refuses to spawn a fetch worker thread
    #[must_use]
    pub fn new(workers: usize) -> Self {
        let (tx, rx) = mpmc::channel::<PoolJob>();
        for idx in 0..workers.max(1) {
            let rx = rx.clone();
            std::thread::Builder::new()
                .name(format!("unimusic-fetch-{idx}"))
                .spawn(move || {
                    while let Ok(job) = rx.recv() {
                        job();
                    }
                })
                .expect("spawn fetch worker");
        }
        Self { tx }
    }

    /// # Errors
    ///
    /// Returns an error if the fetch worker pool has shut down
    pub fn submit(
        &self,
        req_id: u64,
        req: FetchRequest,
        reply: impl FnOnce(FetchReply) + Send + 'static,
    ) -> Result<(), String> {
        self.tx
            .send(Box::new(move || {
                let response = execute_fetch(req);
                reply(FetchReply::Done { req_id, response });
            }))
            .map_err(|_| "fetch pool shut down".to_owned())
    }

    #[must_use]
    pub fn execute_batch(
        &self,
        requests: Vec<HttpBatchRequest>,
        allowed_hosts: Option<Vec<String>>,
    ) -> Vec<HttpBatchResponse> {
        self.execute_batch_with_budget(requests, allowed_hosts, BatchBudget::default())
            .unwrap_or_default()
    }

    /// # Errors
    ///
    /// Returns an error if the cumulative serialized response size exceeds `budget.max_output_bytes`
    pub fn execute_batch_with_budget(
        &self,
        requests: Vec<HttpBatchRequest>,
        allowed_hosts: Option<Vec<String>>,
        budget: BatchBudget,
    ) -> Result<Vec<HttpBatchResponse>, String> {
        let total = requests.len();
        let output_budget = budget
            .max_output_bytes
            .map(|limit| Arc::new(OutputBudget::new(limit)));
        if let Some(ref ob) = output_budget {
            let framing_bytes = if total == 0 { 2 } else { total + 1 };
            if !ob.try_reserve(framing_bytes) {
                return Err(BATCH_OUTPUT_LIMIT_ERR.to_owned());
            }
        }
        let mut iter = requests.into_iter();
        let Some(first_req) = iter.next() else {
            return Ok(Vec::new());
        };
        if total == 1 {
            let resp = execute_batch_request_with_budget(
                first_req,
                allowed_hosts.as_deref(),
                budget.deadline,
                output_budget.as_deref(),
            )?;
            return Ok(vec![resp]);
        }

        let hosts_shared = allowed_hosts.map(Arc::new);
        let (done_tx, done_rx) = mpsc::channel::<(usize, Result<HttpBatchResponse, String>)>();
        for (offset, req) in iter.enumerate() {
            let idx = offset + 1;
            let hosts = hosts_shared.clone();
            let tx = done_tx.clone();
            let ob = output_budget.clone();
            let deadline = budget.deadline;
            let send_res = self.tx.send(Box::new(move || {
                let res = execute_batch_request_with_budget(
                    req,
                    hosts.as_deref().map(Vec::as_slice),
                    deadline,
                    ob.as_deref(),
                );
                let _ = tx.send((idx, res));
            }));
            if send_res.is_err() {
                let err_res = account_error_response(
                    batch_error("fetch pool shut down".to_owned(), "ERR_NETWORK"),
                    output_budget.as_deref(),
                );
                let _ = done_tx.send((idx, err_res));
            }
        }
        drop(done_tx);

        // Execute one request on the caller thread so batching avoids extra queue hop and stalling
        let first_resp = execute_batch_request_with_budget(
            first_req,
            hosts_shared.as_deref().map(Vec::as_slice),
            budget.deadline,
            output_budget.as_deref(),
        )?;

        let mut slots: Vec<Option<HttpBatchResponse>> = vec![None; total];
        slots[0] = Some(first_resp);
        collect_batch_slots(
            &mut slots,
            &done_rx,
            budget.deadline,
            output_budget.as_deref(),
        )
    }
}

fn record_batch_slot(
    slots: &mut [Option<HttpBatchResponse>],
    idx: usize,
    res: Result<HttpBatchResponse, String>,
    received: &mut usize,
) -> Result<(), String> {
    let resp = res?;
    if idx < slots.len() {
        slots[idx] = Some(resp);
    }
    *received += 1;
    Ok(())
}

fn collect_batch_slots(
    slots: &mut [Option<HttpBatchResponse>],
    done_rx: &mpsc::Receiver<(usize, Result<HttpBatchResponse, String>)>,
    deadline: Option<Instant>,
    output_budget: Option<&OutputBudget>,
) -> Result<Vec<HttpBatchResponse>, String> {
    let remaining_expected = slots.len() - 1;
    let mut received = 0;
    if let Some(dl) = deadline {
        while received < remaining_expected {
            while let Ok((idx, res)) = done_rx.try_recv() {
                record_batch_slot(slots, idx, res, &mut received)?;
            }
            if received >= remaining_expected {
                break;
            }
            let rem = dl.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                break;
            }
            match done_rx.recv_timeout(rem) {
                Ok((idx, res)) => record_batch_slot(slots, idx, res, &mut received)?,
                Err(mpsc::RecvTimeoutError::Timeout | mpsc::RecvTimeoutError::Disconnected) => {
                    break;
                }
            }
        }
    } else {
        for (idx, res) in done_rx {
            record_batch_slot(slots, idx, res, &mut received)?;
        }
    }
    if output_budget.is_some_and(OutputBudget::is_exceeded) {
        return Err(BATCH_OUTPUT_LIMIT_ERR.to_owned());
    }
    let timed_out = deadline.is_some_and(|dl| Instant::now() >= dl);
    Ok(slots
        .iter_mut()
        .map(|slot| {
            slot.take().unwrap_or_else(|| {
                if timed_out {
                    batch_error("timeout exceeded".to_owned(), "ECONNABORTED")
                } else {
                    batch_error("fetch worker dropped response".to_owned(), "ERR_NETWORK")
                }
            })
        })
        .collect())
}

fn execute_fetch(req: FetchRequest) -> FetchResponse {
    let method = req.method.to_ascii_uppercase();
    if !matches!(
        method.as_str(),
        "GET" | "HEAD" | "DELETE" | "POST" | "PUT" | "PATCH"
    ) {
        return FetchResponse {
            status: 0,
            status_text: String::new(),
            headers: HashMap::new(),
            body_base64: String::new(),
            error: Some(format!("Unsupported HTTP method: {method}")),
            code: Some("ERR_BAD_REQUEST".to_owned()),
        };
    }

    let body = matches!(method.as_str(), "POST" | "PUT" | "PATCH")
        .then_some(req.body)
        .flatten();

    let batch = HttpBatchRequest {
        method,
        url: req.url,
        headers: req.headers,
        body,
        body_base64: None,
        timeout_ms: Some(req.timeout_ms.unwrap_or(2000)),
        follow_redirects: true,
    };
    let resp = execute_fetch_request(batch);
    FetchResponse {
        status: resp.status,
        status_text: resp.status_text,
        headers: resp.headers,
        body_base64: resp.body_base64,
        error: resp.error,
        code: resp.code,
    }
}
