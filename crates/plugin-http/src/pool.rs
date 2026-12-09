use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, mpsc};

use plugin_types::{HttpBatchRequest, HttpBatchResponse};
use serde::{Deserialize, Serialize};

use crate::client::{batch_error, execute_batch_request};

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
    tx: mpsc::Sender<PoolJob>,
}

impl FetchPool {
    /// # Panics
    ///
    /// Panics if the OS refuses to spawn a fetch worker thread
    #[must_use]
    pub fn new(workers: usize) -> Self {
        let (tx, rx) = mpsc::channel::<PoolJob>();
        let rx = Arc::new(Mutex::new(rx));
        for idx in 0..workers.max(1) {
            let rx = Arc::clone(&rx);
            std::thread::Builder::new()
                .name(format!("unimusic-fetch-{idx}"))
                .spawn(move || {
                    loop {
                        let job = {
                            let guard = rx.lock().expect("fetch pool lock poisoned");
                            guard.recv()
                        };
                        let Ok(job) = job else {
                            break;
                        };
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

    /// # Panics
    ///
    /// Panics only if an internal length check invariant fails
    #[must_use]
    pub fn execute_batch(
        &self,
        requests: Vec<HttpBatchRequest>,
        allowed_hosts: Option<Vec<String>>,
    ) -> Vec<HttpBatchResponse> {
        let total = requests.len();
        if total == 0 {
            return Vec::new();
        }
        if total == 1 {
            let req = requests.into_iter().next().expect("len checked");
            return vec![execute_batch_request(req, allowed_hosts.as_deref())];
        }

        let hosts_shared = allowed_hosts.map(Arc::new);
        let (done_tx, done_rx) = mpsc::channel::<(usize, HttpBatchResponse)>();
        for (idx, req) in requests.into_iter().enumerate() {
            let hosts = hosts_shared.clone();
            let tx = done_tx.clone();
            let send_res = self.tx.send(Box::new(move || {
                let resp = execute_batch_request(req, hosts.as_deref().map(Vec::as_slice));
                let _ = tx.send((idx, resp));
            }));
            if send_res.is_err() {
                let _ = done_tx.send((
                    idx,
                    batch_error("fetch pool shut down".to_owned(), "ERR_NETWORK"),
                ));
            }
        }
        drop(done_tx);

        let mut slots: Vec<Option<HttpBatchResponse>> = vec![None; total];
        for (idx, resp) in done_rx {
            if idx < total {
                slots[idx] = Some(resp);
            }
        }
        slots
            .into_iter()
            .map(|slot| {
                slot.unwrap_or_else(|| {
                    batch_error("fetch worker dropped response".to_owned(), "ERR_NETWORK")
                })
            })
            .collect()
    }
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
    let resp = execute_batch_request(batch, None);
    FetchResponse {
        status: resp.status,
        status_text: resp.status_text,
        headers: resp.headers,
        body_base64: resp.body_base64,
        error: resp.error,
        code: resp.code,
    }
}
