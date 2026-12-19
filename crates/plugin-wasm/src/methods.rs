use plugin_types::{
    LyricResponse, MediaSourceResponse, SearchResponse, canonical_quality, decode_optional_lyric,
    decode_optional_media_source, normalize_import_music_item_response,
    normalize_import_playlist_response, normalize_playlist_info_response,
    normalize_search_response, normalize_top_list_detail_response, normalize_top_lists_response,
};
use serde::Serialize;

use crate::WasmPlugin;
use crate::abi::{normalize_list_field, select_candidate_qualities};

#[derive(Serialize)]
struct SearchArgs<'a> {
    query: &'a str,
    page: i64,
    #[serde(rename = "type")]
    search_type: &'a str,
}

#[derive(Serialize)]
struct MediaSourceArgs<'a> {
    #[serde(rename = "musicItem")]
    music_item: &'a serde_json::Value,
    quality: &'a str,
}

#[derive(Serialize)]
struct MusicItemArgs<'a> {
    #[serde(rename = "musicItem")]
    music_item: &'a serde_json::Value,
}

#[derive(Serialize)]
struct PagedAlbumArgs<'a> {
    #[serde(rename = "albumItem")]
    album_item: &'a serde_json::Value,
    page: i64,
}

#[derive(Serialize)]
struct ArtistWorksArgs<'a> {
    #[serde(rename = "artistItem")]
    artist_item: &'a serde_json::Value,
    page: i64,
    #[serde(rename = "type")]
    work_type: &'a str,
}

#[derive(Serialize)]
struct PagedPlaylistArgs<'a> {
    #[serde(rename = "playlistItem")]
    playlist_item: &'a serde_json::Value,
    page: i64,
}

#[derive(Serialize)]
struct PagedTopListArgs<'a> {
    #[serde(rename = "topListItem")]
    top_list_item: &'a serde_json::Value,
    page: i64,
}

#[derive(Serialize)]
struct PagedTagArgs<'a> {
    tag: &'a serde_json::Value,
    page: i64,
}

#[derive(Serialize)]
struct PagedMusicItemArgs<'a> {
    #[serde(rename = "musicItem")]
    music_item: &'a serde_json::Value,
    page: i64,
}

#[derive(Serialize)]
struct UrlLikeArgs<'a> {
    #[serde(rename = "urlLike")]
    url_like: &'a str,
}

#[derive(Serialize)]
struct EmptyArgs {}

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
        let (platform, adapt_sheet) = {
            let guard = self
                .runtime
                .read()
                .map_err(|_| "wasm runtime lock poisoned".to_owned())?;
            (guard.meta.platform.clone(), guard.adapt_playlist_to_sheet)
        };
        let effective_type = if adapt_sheet && search_type == "playlist" {
            "sheet"
        } else {
            search_type
        };
        let val = self.call_serialized(
            "search",
            &SearchArgs {
                query,
                page,
                search_type: effective_type,
            },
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
        let candidates = {
            let guard = self
                .runtime
                .read()
                .map_err(|_| "wasm runtime lock poisoned".to_owned())?;
            select_candidate_qualities(
                quality,
                &guard.meta.supported_qualities,
                guard.legacy_quality,
                music_item,
            )
        };
        let mut first_err: Option<String> = None;

        for cand in candidates {
            match self.call_serialized(
                "getMediaSource",
                &MediaSourceArgs {
                    music_item,
                    quality: &cand,
                },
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
        let val = self.call_serialized("getLyric", &MusicItemArgs { music_item })?;
        decode_optional_lyric(val)
    }

    /// # Errors
    ///
    /// Returns an error if the plugin call fails
    pub fn get_music_info(
        &self,
        music_item: &serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let platform = self.platform()?;
        let val = self.call_serialized("getMusicInfo", &MusicItemArgs { music_item })?;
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
        let platform = self.platform()?;
        let mut val = self.call_serialized("getAlbumInfo", &PagedAlbumArgs { album_item, page })?;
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
        let platform = self.platform()?;
        let mut val = self.call_serialized(
            "getArtistWorks",
            &ArtistWorksArgs {
                artist_item,
                page,
                work_type,
            },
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
        let platform = self.platform()?;
        let val = self.call_serialized(
            "getPlaylistInfo",
            &PagedPlaylistArgs {
                playlist_item,
                page,
            },
        )?;
        Ok(normalize_playlist_info_response(val, &platform))
    }

    /// # Errors
    ///
    /// Returns an error if the plugin call fails
    pub fn get_top_lists(&self) -> Result<serde_json::Value, String> {
        let platform = self.platform()?;
        let val = self.call_serialized("getTopLists", &EmptyArgs {})?;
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
        let platform = self.platform()?;
        let val = self.call_serialized(
            "getTopListDetail",
            &PagedTopListArgs {
                top_list_item,
                page,
            },
        )?;
        Ok(normalize_top_list_detail_response(val, &platform))
    }

    /// # Errors
    ///
    /// Returns an error if the plugin call fails
    pub fn get_recommend_playlist_tags(&self) -> Result<serde_json::Value, String> {
        self.call_serialized("getRecommendPlaylistTags", &EmptyArgs {})
    }

    /// # Errors
    ///
    /// Returns an error if the plugin call fails
    pub fn get_recommend_playlists_by_tag(
        &self,
        tag: &serde_json::Value,
        page: i64,
    ) -> Result<serde_json::Value, String> {
        let platform = self.platform()?;
        let mut val =
            self.call_serialized("getRecommendPlaylistsByTag", &PagedTagArgs { tag, page })?;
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
        self.call_serialized("getMusicComments", &PagedMusicItemArgs { music_item, page })
    }

    /// # Errors
    ///
    /// Returns an error if the plugin call fails
    pub fn import_music_item(&self, url_or_id: &str) -> Result<serde_json::Value, String> {
        let platform = self.platform()?;
        let val = self.call_serialized(
            "importMusicItem",
            &UrlLikeArgs {
                url_like: url_or_id,
            },
        )?;
        Ok(normalize_import_music_item_response(val, &platform))
    }

    /// # Errors
    ///
    /// Returns an error if the plugin call or playlist normalization fails
    pub fn import_playlist(&self, url_or_id: &str) -> Result<Vec<serde_json::Value>, String> {
        let platform = self.platform()?;
        let val = self.call_serialized(
            "importPlaylist",
            &UrlLikeArgs {
                url_like: url_or_id,
            },
        )?;
        normalize_import_playlist_response(val, &platform)
    }
}
