#![forbid(unsafe_code)]

mod models;
mod normalize;
mod quality;

pub use models::{
    ArtistWorksInput, HttpBatchRequest, HttpBatchResponse, LyricResponse, MediaSourceInput,
    MediaSourceResponse, MusicItemInput, PagedItemInput, PluginMeta, QualityMeta,
    RecommendByTagInput, SearchInput, SearchResponse, UrlLikeInput, UserVariableDef,
    WasmPluginInfo,
};
pub use normalize::{
    decode_optional_lyric, decode_optional_media_source, has_valid_item_id,
    normalize_import_music_item_response, normalize_import_playlist_response,
    normalize_item_identity, normalize_media_items, normalize_playlist_info_response,
    normalize_search_response, normalize_top_list_detail_response, normalize_top_lists_response,
};
pub use quality::{
    DEFAULT_PRO_QUALITIES, QUALITY_LADDER, candidate_qualities, canonical_quality,
    normalize_supported_qualities, quality_rank, to_legacy_quality,
};

pub const METHOD_PAIRS: &[(&str, &str)] = &[
    ("search", "search"),
    ("getMediaSource", "get_media_source"),
    ("getMusicInfo", "get_music_info"),
    ("getLyric", "get_lyric"),
    ("getAlbumInfo", "get_album_info"),
    ("getArtistWorks", "get_artist_works"),
    ("getPlaylistInfo", "get_playlist_info"),
    ("getTopLists", "get_top_lists"),
    ("getTopListDetail", "get_top_list_detail"),
    ("getRecommendPlaylistTags", "get_recommend_playlist_tags"),
    (
        "getRecommendPlaylistsByTag",
        "get_recommend_playlists_by_tag",
    ),
    ("getMusicComments", "get_music_comments"),
    ("importMusicItem", "import_music_item"),
    ("importPlaylist", "import_playlist"),
];

#[must_use]
pub fn lookup_method_pair(name: &str) -> Option<(&'static str, &'static str)> {
    METHOD_PAIRS
        .iter()
        .copied()
        .find(|&(mf_name, wasm_name)| mf_name == name || wasm_name == name)
}
