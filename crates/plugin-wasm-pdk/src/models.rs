use std::collections::HashMap;

use plugin_types::QualityMeta;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicTrack {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub artist: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub album: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub artwork: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<i64>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub qualities: HashMap<String, QualityMeta>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl MusicTrack {
    #[must_use]
    pub fn new(id: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            ..Default::default()
        }
    }

    #[must_use]
    pub fn artist(mut self, artist: impl Into<String>) -> Self {
        self.artist = artist.into();
        self
    }

    #[must_use]
    pub fn album(mut self, album: impl Into<String>) -> Self {
        self.album = album.into();
        self
    }

    #[must_use]
    pub fn artwork(mut self, artwork: impl Into<String>) -> Self {
        self.artwork = artwork.into();
        self
    }

    #[must_use]
    pub const fn duration(mut self, seconds: i64) -> Self {
        self.duration = Some(seconds);
        self
    }

    #[must_use]
    pub fn quality(mut self, tier: impl Into<String>, meta: QualityMeta) -> Self {
        self.qualities.insert(tier.into(), meta);
        self
    }

    #[must_use]
    pub fn extra(mut self, key: impl Into<String>, value: serde_json::Value) -> Self {
        self.extra.insert(key.into(), value);
        self
    }

    /// # Panics
    ///
    /// Panics if `MusicTrack` contains a non-JSON-serializable extra field
    #[must_use]
    pub fn into_value(self) -> serde_json::Value {
        serde_json::to_value(self).expect("serialize MusicTrack")
    }
}

impl From<MusicTrack> for serde_json::Value {
    fn from(track: MusicTrack) -> Self {
        track.into_value()
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TopListItemOutput {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cover_img: String,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TopListGroup {
    pub title: String,
    pub data: Vec<serde_json::Value>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TopListDetailOutput {
    pub is_end: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_list_item: Option<serde_json::Value>,
    pub music_list: Vec<serde_json::Value>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistInfoOutput {
    pub is_end: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playlist_item: Option<serde_json::Value>,
    pub music_list: Vec<serde_json::Value>,
}
