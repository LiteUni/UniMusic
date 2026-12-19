use std::fs;
use std::path::Path;
use std::sync::Arc;

use crate::net::{
    MAX_AUDIO_STREAM_BYTES, copy_audio_stream_to_file, is_cacheable_media_url, is_http_url,
    is_non_audio_content_type, open_media_stream,
};
use crate::registry::Core;
use crate::runtime::LoadedPlugin;
use crate::storage::{
    atomic_write_bytes, create_unique_temp_file, ensure_no_symlink, sanitize_track_stem,
};
use crate::types::{
    DownloadOutcome, FlattenedSearchResult, TopListGroupDto, TrackItem,
    flatten_top_list_item_owned, flatten_track_owned, take_string, track_cache_id_cow,
    track_filename_stem_raw,
};

fn take_array_field(
    obj: &mut serde_json::Map<String, serde_json::Value>,
    keys: &[&str],
) -> Vec<serde_json::Value> {
    for &key in keys {
        if let Some(serde_json::Value::Array(arr)) = obj.remove(key) {
            return arr;
        }
    }
    Vec::new()
}

impl Core {
    pub(crate) fn top_lists(&self, platform: &str) -> Result<Vec<TopListGroupDto>, String> {
        let plugin = self.get_loaded(platform)?;
        let raw = plugin.get_top_lists()?;
        let serde_json::Value::Array(groups) = raw else {
            return Ok(Vec::new());
        };
        Ok(groups
            .into_iter()
            .map(|group| {
                let serde_json::Value::Object(mut obj) = group else {
                    return TopListGroupDto {
                        title: String::new(),
                        data: Vec::new(),
                    };
                };
                let title = take_string(&mut obj, "title");
                let items = take_array_field(&mut obj, &["data"])
                    .into_iter()
                    .map(|item| flatten_top_list_item_owned(item, platform))
                    .collect();
                TopListGroupDto { title, data: items }
            })
            .collect())
    }

    pub(crate) fn top_list_detail(
        &self,
        platform: &str,
        raw_item: &str,
        page: i64,
    ) -> Result<FlattenedSearchResult, String> {
        let item: serde_json::Value =
            serde_json::from_str(raw_item).map_err(|e| format!("invalid top list JSON: {e}"))?;
        let plugin = self.get_loaded(platform)?;
        let val = plugin.get_top_list_detail(&item, page)?;
        let serde_json::Value::Object(mut obj) = val else {
            return Ok(FlattenedSearchResult {
                platform: platform.to_owned(),
                is_end: true,
                data: Vec::new(),
            });
        };
        let is_end = obj
            .get("isEnd")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true);
        let raw_list = take_array_field(&mut obj, &["musicList", "data"]);
        Ok(FlattenedSearchResult {
            platform: platform.to_owned(),
            is_end,
            data: raw_list
                .into_iter()
                .map(|track| flatten_track_owned(track, platform))
                .collect(),
        })
    }

    pub(crate) fn import_playlist(
        &self,
        platform: &str,
        url_or_id: &str,
    ) -> Result<Vec<TrackItem>, String> {
        let target = platform.trim();
        let trimmed = url_or_id.trim();
        if trimmed.is_empty() {
            return Err("请输入歌单链接或歌单 ID".to_owned());
        }
        let candidates: Vec<(String, Arc<LoadedPlugin>)> = if target.is_empty() || target == "*" {
            self.enabled_plugins_with_method("importPlaylist")
        } else {
            vec![(target.to_owned(), self.get_loaded(target)?)]
        };
        if candidates.is_empty() {
            return Err("当前没有支持导入外部歌单的已启用音源".to_owned());
        }
        let mut last_err: Option<String> = None;
        for (name, plugin) in candidates {
            match plugin.import_playlist(trimmed) {
                Ok(items) if !items.is_empty() => {
                    return Ok(items
                        .into_iter()
                        .map(|item| flatten_track_owned(item, &name))
                        .collect());
                }
                Ok(_) => {}
                Err(err) => last_err = Some(err),
            }
        }
        Err(last_err.unwrap_or_else(|| "未能从该链接或 ID 解析出歌单曲目".to_owned()))
    }

    pub(crate) fn download_track(
        &self,
        platform: &str,
        raw_item: &str,
        quality: &str,
        dest_dir: &str,
    ) -> Result<DownloadOutcome, String> {
        let trimmed_dir = dest_dir.trim();
        if trimmed_dir.is_empty() {
            return Err("下载目录不能为空".to_owned());
        }
        let item: serde_json::Value =
            serde_json::from_str(raw_item).map_err(|e| format!("invalid raw item JSON: {e}"))?;
        let stem_raw = track_filename_stem_raw(&item);
        let stem = sanitize_track_stem(&stem_raw);
        let dir = Path::new(trimmed_dir);
        let track_id = track_cache_id_cow(&item);

        if !track_id.is_empty()
            && let Some(cached) = self.cache.peek_file(platform, track_id.as_ref(), quality)
        {
            fs::create_dir_all(dir).map_err(|e| format!("create download dir: {e}"))?;
            let final_path = dir.join(format!("{stem}.{}", cached.ext));
            ensure_no_symlink(&final_path)?;
            let (part_path, mut part_file) =
                create_unique_temp_file(dir, &format!("{stem}.{}", cached.ext))?;
            let copy_res = fs::File::open(&cached.path).and_then(|mut src| {
                std::io::copy(&mut src, &mut part_file)?;
                std::io::Write::flush(&mut part_file)
            });
            drop(part_file);
            if let Err(err) = copy_res {
                let _ = fs::remove_file(&part_path);
                return Err(format!("copy cached audio: {err}"));
            }
            commit_part_download(&part_path, &final_path)?;
            if let Ok(plugin) = self.get_loaded(platform) {
                save_downloaded_lyric(&plugin, &item, dir, &stem);
            }
            return Ok(DownloadOutcome {
                path: final_path.to_string_lossy().into_owned(),
                quality: cached.actual_quality,
            });
        }

        let plugin = self.get_loaded(platform)?;
        let media = plugin
            .get_media_source(&item, quality)?
            .ok_or_else(|| "无法获取该歌曲的下载链接".to_owned())?;
        let trimmed_url = media.url.trim();
        if trimmed_url.starts_with('/') || trimmed_url.starts_with("file://") {
            return Err("本地文件无需下载".to_owned());
        }
        if !is_http_url(trimmed_url) {
            return Err("无效的下载链接协议".to_owned());
        }
        fs::create_dir_all(dir).map_err(|e| format!("create download dir: {e}"))?;

        let mut stream = open_media_stream(&media)?;
        if is_non_audio_content_type(stream.content_type.as_deref()) {
            return Err("目标地址返回的不是音频流".to_owned());
        }
        let final_path = dir.join(format!("{stem}.{}", stream.ext));
        ensure_no_symlink(&final_path)?;
        let (part_path, mut part_file) =
            create_unique_temp_file(dir, &format!("{stem}.{}", stream.ext))?;

        let copy_res = copy_audio_stream_to_file(
            stream.response.body_mut().as_reader(),
            &mut part_file,
            MAX_AUDIO_STREAM_BYTES,
            || false,
        );
        drop(part_file);
        if let Err(err) = copy_res {
            let _ = fs::remove_file(&part_path);
            return Err(err);
        }
        commit_part_download(&part_path, &final_path)?;

        if !track_id.is_empty() && is_cacheable_media_url(&media.url) {
            self.cache.enqueue_ingest(
                platform,
                track_id.as_ref(),
                quality,
                media.quality.clone(),
                stream.ext,
                final_path.clone(),
            );
        }
        save_downloaded_lyric(&plugin, &item, dir, &stem);

        Ok(DownloadOutcome {
            path: final_path.to_string_lossy().into_owned(),
            quality: media.quality,
        })
    }
}

fn commit_part_download(part_path: &Path, final_path: &Path) -> Result<(), String> {
    if let Err(err) = fs::rename(part_path, final_path) {
        let _ = fs::remove_file(part_path);
        return Err(format!("save downloaded file: {err}"));
    }
    Ok(())
}

fn save_downloaded_lyric(plugin: &LoadedPlugin, item: &serde_json::Value, dir: &Path, stem: &str) {
    if let Ok(Some(lyric)) = plugin.get_lyric(item)
        && let Some(raw_lrc) = lyric.raw_lrc
        && !raw_lrc.trim().is_empty()
    {
        let _ = atomic_write_bytes(&dir.join(format!("{stem}.lrc")), raw_lrc.as_bytes());
    }
}
