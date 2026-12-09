use std::collections::HashSet;

use crate::net::{fetch_http_bytes, is_http_url, normalize_http_url, read_source_bytes};
use crate::registry::Core;
use crate::storage::{save_manifest, save_subscriptions};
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
    let bytes = fetch_http_bytes(sub_url, true)?;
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

    fn upsert_subscription(
        &self,
        name: &str,
        url: &str,
    ) -> Result<Vec<SubscriptionRecord>, String> {
        let mut guard = self
            .subscriptions
            .lock()
            .expect("core subscriptions lock poisoned");
        let clean_name = name.trim().to_owned();
        if let Some(existing) = guard.iter_mut().find(|s| s.url == url) {
            if !clean_name.is_empty() && existing.name != clean_name {
                existing.name = clean_name;
                save_subscriptions(&self.plugins_dir, &guard)?;
            }
        } else {
            guard.push(SubscriptionRecord {
                name: clean_name,
                url: url.to_owned(),
            });
            save_subscriptions(&self.plugins_dir, &guard)?;
        }
        Ok(guard.clone())
    }

    fn install_subscription_urls(
        &self,
        urls: Vec<String>,
        subscription_url: Option<&str>,
        installed: &mut HashSet<String>,
        errors: &mut Vec<String>,
    ) {
        for url in urls {
            let item_src = if is_http_url(&url) {
                normalize_http_url(&url)
            } else {
                url.clone()
            };
            match read_source_bytes(&url).and_then(|b| {
                self.install_bytes_with_sub(&b, &item_src, subscription_url.map(str::to_owned))
            }) {
                Ok(platform) => {
                    installed.insert(platform);
                }
                Err(err) => errors.push(format!("{url}: {err}")),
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
        let mut installed = HashSet::new();
        let mut errors = Vec::new();
        self.install_subscription_urls(urls, Some(&sub_url), &mut installed, &mut errors);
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
        let subscriptions = {
            let mut subs = self
                .subscriptions
                .lock()
                .expect("core subscriptions lock poisoned");
            let before = subs.len();
            subs.retain(|s| s.url != target && s.url != trimmed);
            if subs.len() != before {
                save_subscriptions(&self.plugins_dir, &subs)?;
            }
            subs.clone()
        };
        let mut entries = self.entries.lock().expect("core entries lock poisoned");
        let mut entries_changed = false;
        for entry in entries.iter_mut() {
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
        if entries_changed {
            save_manifest(&self.plugins_dir, &entries)?;
        }
        drop(entries);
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
        let mut installed = HashSet::new();
        let mut errors = Vec::new();
        for sub_url in sub_urls {
            match fetch_subscription_plugin_urls(&sub_url) {
                Ok(urls) => {
                    self.install_subscription_urls(
                        urls,
                        Some(&sub_url),
                        &mut installed,
                        &mut errors,
                    );
                }
                Err(err) => errors.push(format!("{sub_url}: {err}")),
            }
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
