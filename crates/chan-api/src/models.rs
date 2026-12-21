//! Typed Serde models matching the official 4chan JSON API (`snake_case`).

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// Top-level payload of `https://a.4cdn.org/boards.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct BoardsResponse {
    #[serde(default)]
    pub boards: Vec<BoardInfo>,
}

/// Per-board posting cooldowns (in seconds) from `boards.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct BoardCooldowns {
    #[serde(default)]
    pub threads: u32,
    #[serde(default)]
    pub replies: u32,
    #[serde(default)]
    pub images: u32,
}

/// Metadata for a single board from `boards.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct BoardInfo {
    pub board: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub ws_board: u8,
    #[serde(default)]
    pub per_page: u32,
    #[serde(default)]
    pub pages: u32,
    #[serde(default)]
    pub max_filesize: u64,
    #[serde(default)]
    pub max_webm_filesize: u64,
    #[serde(default)]
    pub max_comment_chars: u32,
    #[serde(default)]
    pub bump_limit: u32,
    #[serde(default)]
    pub image_limit: u32,
    #[serde(default)]
    pub meta_description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_archived: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spoilers: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_spoilers: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country_flags: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub board_flags: Option<HashMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forced_anon: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub require_subject: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_only: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_ids: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_webm_duration: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_image_width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_image_height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sjis_tags: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub math_tags: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cooldowns: Option<BoardCooldowns>,
}

/// A single post or catalog thread OP from the 4chan JSON API.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Post {
    pub no: u64,
    #[serde(default)]
    pub resto: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sticky: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub now: Option<String>,
    #[serde(default)]
    pub time: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trip: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capcode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since4pass: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub board_flag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flag_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub com: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tim: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ext: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fsize: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub md5: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub w: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub h: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tn_w: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tn_h: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filedeleted: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spoiler: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_spoiler: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replies: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub images: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bumplimit: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imagelimit: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub semantic_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_on: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unique_ips: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_modified: Option<u64>,
    /// Catalog OP reply previews; ignored on deserialization because no view uses them
    /// and parsing nested replies dominates catalog JSON decode time.
    #[serde(default, skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub last_replies: Option<Vec<Post>>,
}

/// One page in `/{board}/catalog.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CatalogPage {
    #[serde(default)]
    pub page: u32,
    #[serde(default)]
    pub threads: Vec<Post>,
}

/// Top-level payload of `/{board}/thread/{no}.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ThreadResponse {
    #[serde(default)]
    pub posts: Vec<Post>,
}

/// Wrapper returned by cached API fetch methods with cache/revalidation metadata.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FetchResult<T> {
    pub data: T,
    pub not_modified: bool,
    pub last_modified: Option<String>,
    pub fetched_at: u64,
}
