use std::collections::HashSet;

use crate::install::{InstallBatch, InstallOrigin};
use crate::net::{
    MAX_SUBSCRIPTION_BYTES, fetch_http_bytes, fetch_http_bytes_limited, is_http_url,
    normalize_http_url,
};
use crate::registry::Core;
use crate::storage::save_subscriptions;
use crate::types::{SubscriptionRecord, SubscriptionSyncOutcome};

pub(crate) fn parse_subscription_urls(bytes: &[u8]) -> Option<Vec<String>> {
    let val: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let arr = match &val {
        serde_json::Value::Object(map) => map.get("plugins")?.as_array()?,
        serde_json::Value::Array(arr) => {
            if !arr.is_empty() && !arr.iter().any(|item| item.get("url").is_some()) {
                return None;
            }
            arr
        }
        _ => return None,
    };
    let urls = arr
        .iter()
        .filter_map(|item| item.get("url").and_then(|v| v.as_str()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    Some(urls)
}

fn fetch_subscription_plugin_urls(sub_url: &str) -> Result<Vec<String>, String> {
    let bytes = fetch_http_bytes_limited(sub_url, true, MAX_SUBSCRIPTION_BYTES)?;
    let Some(urls) = parse_subscription_urls(&bytes) else {
        return Err("无效的订阅 JSON（缺少 plugins 数组）".to_owned());
    };
    if urls.is_empty() {
        return Err("订阅清单中没有可用的插件地址".to_owned());
    }
    Ok(urls)
}

impl Core {
    pub(crate) fn list_subscriptions(&self) -> Vec<SubscriptionRecord> {
        self.subscriptions
            .lock()
            .expect("core subscriptions lock poisoned")
            .clone()
    }

    fn mutate_and_save_subscriptions(
        &self,
        f: impl FnOnce(&mut Vec<SubscriptionRecord>) -> bool,
    ) -> Result<Vec<SubscriptionRecord>, String> {
        let _subs_guard = self
            .subs_lock
            .lock()
            .expect("core subscriptions write lock poisoned");
        let (snapshot, changed) = {
            let mut guard = self
                .subscriptions
                .lock()
                .expect("core subscriptions lock poisoned");
            let changed = f(&mut guard);
            let snapshot = guard.clone();
            drop(guard);
            (snapshot, changed)
        };
        if changed {
            save_subscriptions(&self.plugins_dir, &snapshot)?;
        }
        Ok(snapshot)
    }

    fn upsert_subscription(
        &self,
        name: &str,
        url: &str,
    ) -> Result<Vec<SubscriptionRecord>, String> {
        let clean_name = name.trim().to_owned();
        self.mutate_and_save_subscriptions(|guard| {
            if let Some(existing) = guard.iter_mut().find(|s| s.url == url) {
                if !clean_name.is_empty() && existing.name != clean_name {
                    existing.name = clean_name;
                    return true;
                }
                false
            } else {
                guard.push(SubscriptionRecord {
                    name: clean_name,
                    url: url.to_owned(),
                });
                true
            }
        })
    }

    fn install_subscription_urls(
        &self,
        urls: Vec<String>,
        subscription_url: &str,
        batch: &mut InstallBatch,
        errors: &mut Vec<String>,
    ) {
        let origin = InstallOrigin::Subscription {
            sub_url: subscription_url.to_owned(),
        };
        let mut seen_urls = HashSet::with_capacity(urls.len());
        for url in urls {
            // Remote subscription manifests must only reference HTTP(S) plugin URLs, never local files
            if !is_http_url(&url) {
                errors.push(format!(
                    "{url}: unsupported non-HTTP plugin URL in subscription"
                ));
                continue;
            }
            let item_src = normalize_http_url(&url);
            if !seen_urls.insert(item_src.clone()) {
                continue;
            }
            if let Err(err) = fetch_http_bytes(&item_src, true)
                .and_then(|b| batch.stage_bytes(self, &b, &item_src, origin.clone()))
            {
                errors.push(format!("{url}: {err}"));
            }
        }
    }

    pub(crate) fn add_subscription(
        &self,
        name: &str,
        raw_url: &str,
    ) -> Result<SubscriptionSyncOutcome, String> {
        let trimmed = raw_url.trim();
        if !is_http_url(trimmed) {
            return Err("请输入以 http:// 或 https:// 开头的订阅 JSON 链接".to_owned());
        }
        let sub_url = normalize_http_url(trimmed);
        let urls = fetch_subscription_plugin_urls(&sub_url)?;
        self.upsert_subscription(name, &sub_url)?;
        let mut batch = InstallBatch::default();
        let mut errors = Vec::new();
        self.install_subscription_urls(urls, &sub_url, &mut batch, &mut errors);
        if let Err(err) = self.commit_install_batch(batch, &mut errors) {
            errors.push(err);
        }
        if !errors.is_empty() {
            return Err(errors.join("\n"));
        }
        Ok(SubscriptionSyncOutcome {
            subscriptions: self.list_subscriptions(),
            plugins: self.list_items(),
        })
    }

    pub(crate) fn remove_subscription(
        &self,
        raw_url: &str,
    ) -> Result<Vec<SubscriptionRecord>, String> {
        let trimmed = raw_url.trim();
        let target = if is_http_url(trimmed) {
            normalize_http_url(trimmed)
        } else {
            trimmed.to_owned()
        };
        let subscriptions = self.mutate_and_save_subscriptions(|subs| {
            let before = subs.len();
            subs.retain(|s| s.url != target && s.url != trimmed);
            subs.len() != before
        })?;
        self.mutate_and_save_entries(|state| {
            let mut entries_changed = false;
            for entry in &mut state.items {
                if entry
                    .record
                    .subscription_url
                    .as_deref()
                    .is_some_and(|u| u == target || u == trimmed)
                {
                    entry.record.subscription_url = None;
                    entries_changed = true;
                }
            }
            Ok(((), entries_changed))
        })?;
        Ok(subscriptions)
    }

    pub(crate) fn sync_subscriptions(
        &self,
        raw_url: &str,
    ) -> Result<SubscriptionSyncOutcome, String> {
        let target = raw_url.trim();
        let sub_urls: Vec<String> = if target.is_empty() || target == "*" {
            self.list_subscriptions()
                .into_iter()
                .map(|s| s.url)
                .collect()
        } else {
            if !is_http_url(target) {
                return Err("请输入有效的 http:// 或 https:// 订阅地址".to_owned());
            }
            vec![normalize_http_url(target)]
        };
        if sub_urls.is_empty() {
            return Err("当前没有可同步的订阅源".to_owned());
        }
        let mut batch = InstallBatch::default();
        let mut errors = Vec::new();
        for sub_url in sub_urls {
            match fetch_subscription_plugin_urls(&sub_url) {
                Ok(urls) => {
                    self.install_subscription_urls(urls, &sub_url, &mut batch, &mut errors);
                }
                Err(err) => errors.push(format!("{sub_url}: {err}")),
            }
        }
        if let Err(err) = self.commit_install_batch(batch, &mut errors) {
            errors.push(err);
        }
        if !errors.is_empty() {
            return Err(errors.join("\n"));
        }
        Ok(SubscriptionSyncOutcome {
            subscriptions: self.list_subscriptions(),
            plugins: self.list_items(),
        })
    }
}
