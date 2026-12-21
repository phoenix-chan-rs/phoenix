//! Cached link metadata services for 4chan XT's Linkification: link titles, gist text, and X posts.
//!
//! Each answer is cached in SQLite `kv_cache` so a title is fetched once, and nothing
//! is fetched while Linkify (or the option that needs the request) is off.

use std::sync::Arc;

use linkinfo::{GistFile, LinkInfoError, TitleOutcome, Tweet};
use serde::Serialize;
use serde::de::DeserializeOwned;
use storage::{AppSettings, Store};

use crate::AppCore;

const DAY: i64 = 24 * 60 * 60;
/// Titles change rarely; a missing one (deleted or private video) is retried sooner.
const TITLE_TTL: i64 = 30 * DAY;
const TITLE_ERROR_TTL: i64 = DAY;
const GIST_TTL: i64 = DAY;
const TWEET_TTL: i64 = 6 * 60 * 60;

/// Cache key in SQLite `kv_cache` for a link title entry.
pub fn title_cache_key(service: &str, uid: &str) -> String {
    format!("link:title:{service}:{uid}")
}

/// Returns a cached value if it is younger than `ttl(value)` seconds.
pub fn fresh_cached<T: DeserializeOwned>(
    entry: Option<(String, i64)>,
    now: i64,
    ttl: impl Fn(&T) -> i64,
) -> Option<T> {
    let (json, at) = entry?;
    let value: T = serde_json::from_str(&json).ok()?;
    (now - at < ttl(&value)).then_some(value)
}

async fn blocking<T, F>(store: &Arc<Store>, f: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce(&Store) -> Result<T, storage::StorageError> + Send + 'static,
{
    let store = Arc::clone(store);
    tokio::task::spawn_blocking(move || f(&store))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

async fn cached<T: DeserializeOwned + Send + 'static>(
    store: &Arc<Store>,
    key: &str,
    ttl: impl Fn(&T) -> i64,
) -> Option<T> {
    let k = key.to_owned();
    let entry = blocking(store, move |s| s.get_cached_json(&k)).await.ok()?;
    fresh_cached(entry, storage::now_unix_secs(), ttl)
}

async fn save<T: Serialize>(store: &Arc<Store>, key: &str, value: &T) {
    if let Ok(json) = serde_json::to_string(value) {
        let k = key.to_owned();
        let _ = blocking(store, move |s| {
            s.save_cached_json(&k, &json, storage::now_unix_secs())
        })
        .await;
    }
}

async fn settings(store: &Arc<Store>) -> Result<AppSettings, String> {
    blocking(store, |s| s.get_settings()).await
}

fn err(e: LinkInfoError) -> String {
    e.to_string()
}

impl AppCore {
    /// Title of a link to a supported service (XT `Link Title`), from cache or API.
    pub async fn link_title(&self, service: &str, uid: &str) -> Result<TitleOutcome, String> {
        let s = settings(&self.store).await?;
        if !s.linkify || !(s.link_title || s.link_title_catalog) {
            return Err("Link Title is off".into());
        }
        let key = title_cache_key(service, uid);
        let ttl = |t: &TitleOutcome| {
            if t.title.is_some() {
                TITLE_TTL
            } else {
                TITLE_ERROR_TTL
            }
        };
        if let Some(hit) = cached(&self.store, &key, ttl).await {
            return Ok(hit);
        }
        let outcome = self.links.title(service, uid).await.map_err(err)?;
        save(&self.store, &key, &outcome).await;
        Ok(outcome)
    }

    /// First file of a GitHub gist, for its embed.
    pub async fn embed_gist(&self, uid: &str) -> Result<GistFile, String> {
        let s = settings(&self.store).await?;
        if !s.linkify || !s.embedding {
            return Err("Embedding is off".into());
        }
        let key = format!("link:gist:{uid}");
        if let Some(hit) = cached(&self.store, &key, |_: &GistFile| GIST_TTL).await {
            return Ok(hit);
        }
        let gist = self.links.gist(uid).await.map_err(err)?;
        save(&self.store, &key, &gist).await;
        Ok(gist)
    }

    /// An X post through FxTwitter (`fxtUrl`, `fxtLang` from settings), for its embed.
    /// `translate` is false for posts of a reply chain, as in XT.
    pub async fn embed_tweet(&self, path: &str, translate: bool) -> Result<Tweet, String> {
        let s = settings(&self.store).await?;
        if !s.linkify || !s.embedding {
            return Err("Embedding is off".into());
        }
        let lang = if translate {
            s.fxt_lang.clone()
        } else {
            String::new()
        };
        let key = format!("link:tweet:{}:{path}:{lang}", s.fxt_url);
        if let Some(hit) = cached(&self.store, &key, |_: &Tweet| TWEET_TTL).await {
            return Ok(hit);
        }
        let tweet = self
            .links
            .tweet(&s.fxt_url, path, &lang)
            .await
            .map_err(err)?;
        save(&self.store, &key, &tweet).await;
        Ok(tweet)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_entries_expire() {
        let ok = TitleOutcome {
            title: Some("t".into()),
            status: 200,
        };
        let json = serde_json::to_string(&ok).unwrap();
        let ttl = |t: &TitleOutcome| if t.title.is_some() { 100 } else { 10 };
        assert_eq!(
            fresh_cached(Some((json.clone(), 1000)), 1050, ttl),
            Some(ok.clone())
        );
        assert_eq!(
            fresh_cached::<TitleOutcome>(Some((json, 1000)), 1100, ttl),
            None
        );
        let miss = serde_json::to_string(&TitleOutcome {
            title: None,
            status: 404,
        })
        .unwrap();
        assert_eq!(
            fresh_cached::<TitleOutcome>(Some((miss, 1000)), 1020, ttl),
            None
        );
        assert_eq!(fresh_cached::<TitleOutcome>(None, 0, ttl), None);
        assert_eq!(title_cache_key("YouTube", "x"), "link:title:YouTube:x");
    }
}
