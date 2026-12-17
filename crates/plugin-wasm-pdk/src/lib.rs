#![feature(likely_unlikely, iter_intersperse)]

pub mod env;
mod host_abi;
pub mod http;
pub mod kv;
mod models;
#[cfg(test)]
mod tests;
pub mod url;

pub use extism_pdk;
pub use extism_pdk::{Error, FnResult, Json, LogLevel, plugin_fn};
pub use models::{
    MusicTrack, PlaylistInfoOutput, TopListDetailOutput, TopListGroup, TopListItemOutput,
};
pub use plugin_types::{
    ArtistWorksInput, DEFAULT_PRO_QUALITIES, HttpBatchRequest, HttpBatchResponse, LyricResponse,
    METHOD_PAIRS, MediaSourceInput, MediaSourceResponse, MusicItemInput, PagedItemInput,
    PluginMeta, QUALITY_LADDER, QualityMeta, RecommendByTagInput, SearchInput, SearchResponse,
    UrlLikeInput, UserVariableDef, WasmPluginInfo, candidate_qualities, canonical_quality,
    decode_optional_lyric, decode_optional_media_source, has_valid_item_id, lookup_method_pair,
    normalize_import_music_item_response, normalize_import_playlist_response,
    normalize_item_identity, normalize_media_items, normalize_playlist_info_response,
    normalize_search_response, normalize_supported_qualities, normalize_top_list_detail_response,
    normalize_top_lists_response, quality_rank, to_legacy_quality,
};
