use plugin_types::{
    LyricResponse, MediaSourceResponse, SearchResponse, candidate_qualities, canonical_quality,
    decode_optional_lyric, decode_optional_media_source, normalize_import_music_item_response,
    normalize_import_playlist_response, normalize_playlist_info_response,
    normalize_search_response, normalize_top_list_detail_response, normalize_top_lists_response,
};

use crate::WasmPlugin;
use crate::abi::normalize_list_field;

impl WasmPlugin {
    /// # Errors
    ///
    /// Returns an error if the plugin call or search response normalization fails
    pub fn search(
        &self,
        query: &str,
        page: i64,
        search_type: &str,
    ) -> Result<SearchResponse, String> {
        let platform = self.meta().platform;
        let val = self.call_raw(
            "search",
            serde_json::json!({ "query": query, "page": page, "type": search_type }),
        )?;
        normalize_search_response(val, &platform)
    }

    /// # Errors
    ///
    /// Returns an error if all candidate quality attempts fail or return invalid payloads
    pub fn get_media_source(
        &self,
        music_item: &serde_json::Value,
        quality: &str,
    ) -> Result<Option<MediaSourceResponse>, String> {
        let (supported, legacy_quality) = {
            let guard = self
                .runtime
                .read()
                .map_err(|_| "wasm runtime lock poisoned".to_owned())?;
            (guard.meta.supported_qualities.clone(), guard.legacy_quality)
        };
        let candidates = candidate_qualities(quality, &supported, legacy_quality, music_item);
        let mut first_err: Option<String> = None;

        for cand in candidates {
            match self.call_raw(
                "getMediaSource",
                serde_json::json!({ "musicItem": music_item, "quality": cand }),
            ) {
                Ok(val) => {
                    if let Some(mut source) = decode_optional_media_source(val)?
                        && !source.url.trim().is_empty()
                    {
                        let resolved = source
                            .quality
                            .as_deref()
                            .map(str::trim)
                            .filter(|q| !q.is_empty())
                            .unwrap_or(&cand);
                        source.quality = Some(canonical_quality(resolved).to_owned());
                        return Ok(Some(source));
                    }
                }
                Err(err) => {
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                }
            }
        }

        first_err.map_or(Ok(None), Err)
    }

    /// # Errors
    ///
    /// Returns an error if the plugin call or lyric response decoding fails
    pub fn get_lyric(
        &self,
        music_item: &serde_json::Value,
    ) -> Result<Option<LyricResponse>, String> {
        let val = self.call_raw("getLyric", serde_json::json!({ "musicItem": music_item }))?;
        decode_optional_lyric(val)
    }

    /// # Errors
    ///
    /// Returns an error if the plugin call fails
    pub fn get_music_info(
        &self,
        music_item: &serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let platform = self.meta().platform;
        let val = self.call_raw(
            "getMusicInfo",
            serde_json::json!({ "musicItem": music_item }),
        )?;
        Ok(normalize_import_music_item_response(val, &platform))
    }

    /// # Errors
    ///
    /// Returns an error if the plugin call fails
    pub fn get_album_info(
        &self,
        album_item: &serde_json::Value,
        page: i64,
    ) -> Result<serde_json::Value, String> {
        let platform = self.meta().platform;
        let mut val = self.call_raw(
            "getAlbumInfo",
            serde_json::json!({ "albumItem": album_item, "page": page }),
        )?;
        normalize_list_field(&mut val, "musicList", &platform);
        Ok(val)
    }

    /// # Errors
    ///
    /// Returns an error if the plugin call fails
    pub fn get_artist_works(
        &self,
        artist_item: &serde_json::Value,
        page: i64,
        work_type: &str,
    ) -> Result<serde_json::Value, String> {
        let platform = self.meta().platform;
        let mut val = self.call_raw(
            "getArtistWorks",
            serde_json::json!({ "artistItem": artist_item, "page": page, "type": work_type }),
        )?;
        normalize_list_field(&mut val, "data", &platform);
        Ok(val)
    }

    /// # Errors
    ///
    /// Returns an error if the plugin call fails
    pub fn get_playlist_info(
        &self,
        playlist_item: &serde_json::Value,
        page: i64,
    ) -> Result<serde_json::Value, String> {
        let platform = self.meta().platform;
        let val = self.call_raw(
            "getPlaylistInfo",
            serde_json::json!({ "playlistItem": playlist_item, "page": page }),
        )?;
        Ok(normalize_playlist_info_response(val, &platform))
    }

    /// # Errors
    ///
    /// Returns an error if the plugin call fails
    pub fn get_top_lists(&self) -> Result<serde_json::Value, String> {
        let platform = self.meta().platform;
        let val = self.call_raw("getTopLists", serde_json::json!({}))?;
        Ok(normalize_top_lists_response(val, &platform))
    }

    /// # Errors
    ///
    /// Returns an error if the plugin call fails
    pub fn get_top_list_detail(
        &self,
        top_list_item: &serde_json::Value,
        page: i64,
    ) -> Result<serde_json::Value, String> {
        let platform = self.meta().platform;
        let val = self.call_raw(
            "getTopListDetail",
            serde_json::json!({ "topListItem": top_list_item, "page": page }),
        )?;
        Ok(normalize_top_list_detail_response(val, &platform))
    }

    /// # Errors
    ///
    /// Returns an error if the plugin call fails
    pub fn get_recommend_playlist_tags(&self) -> Result<serde_json::Value, String> {
        self.call_raw("getRecommendPlaylistTags", serde_json::json!({}))
    }

    /// # Errors
    ///
    /// Returns an error if the plugin call fails
    pub fn get_recommend_playlists_by_tag(
        &self,
        tag: &serde_json::Value,
        page: i64,
    ) -> Result<serde_json::Value, String> {
        let platform = self.meta().platform;
        let mut val = self.call_raw(
            "getRecommendPlaylistsByTag",
            serde_json::json!({ "tag": tag, "page": page }),
        )?;
        normalize_list_field(&mut val, "data", &platform);
        Ok(val)
    }

    /// # Errors
    ///
    /// Returns an error if the plugin call fails
    pub fn get_music_comments(
        &self,
        music_item: &serde_json::Value,
        page: i64,
    ) -> Result<serde_json::Value, String> {
        self.call_raw(
            "getMusicComments",
            serde_json::json!({ "musicItem": music_item, "page": page }),
        )
    }

    /// # Errors
    ///
    /// Returns an error if the plugin call fails
    pub fn import_music_item(&self, url_or_id: &str) -> Result<serde_json::Value, String> {
        let platform = self.meta().platform;
        let val = self.call_raw(
            "importMusicItem",
            serde_json::json!({ "urlLike": url_or_id }),
        )?;
        Ok(normalize_import_music_item_response(val, &platform))
    }

    /// # Errors
    ///
    /// Returns an error if the plugin call or playlist normalization fails
    pub fn import_playlist(&self, url_or_id: &str) -> Result<Vec<serde_json::Value>, String> {
        let platform = self.meta().platform;
        let val = self.call_raw(
            "importPlaylist",
            serde_json::json!({ "urlLike": url_or_id }),
        )?;
        normalize_import_playlist_response(val, &platform)
    }
}
