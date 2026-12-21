//! Country and board flag images (`s.4cdn.org/image/country/us.gif`), fetched once through
//! chan-api's static-asset path, decoded off the UI thread and kept for the session (there are
//! only a few hundred flags, ~700 bytes of pixels each).

use std::collections::HashMap;
use std::sync::Arc;

use gpui::RenderImage;

/// State of one flag URL.
#[derive(Clone)]
pub enum FlagState<T> {
    Loading,
    Ready(T),
    Failed,
}

/// Session cache of flag images by URL.
pub struct FlagStore<T> {
    flags: HashMap<String, FlagState<T>>,
}

impl<T> Default for FlagStore<T> {
    fn default() -> Self {
        Self {
            flags: HashMap::new(),
        }
    }
}

impl<T: Clone> FlagStore<T> {
    /// The image if loaded; `start` is true when the caller should begin loading it (the URL
    /// is then marked as loading).
    pub fn get_or_start(&mut self, url: &str) -> (Option<T>, bool) {
        match self.flags.get(url) {
            Some(FlagState::Ready(img)) => (Some(img.clone()), false),
            Some(FlagState::Loading | FlagState::Failed) => (None, false),
            None => {
                self.flags.insert(url.to_owned(), FlagState::Loading);
                (None, true)
            }
        }
    }

    pub fn finish(&mut self, url: &str, result: Option<T>) {
        let state = match result {
            Some(img) => FlagState::Ready(img),
            None => FlagState::Failed,
        };
        self.flags.insert(url.to_owned(), state);
    }

    pub fn len(&self) -> usize {
        self.flags.len()
    }

    pub fn is_empty(&self) -> bool {
        self.flags.is_empty()
    }
}

/// Fetches and decodes one flag (run on the background runtime).
pub async fn load_flag(
    chan: chan_api::ChanClient,
    url: String,
) -> Result<Arc<RenderImage>, String> {
    let (bytes, _) = chan.fetch_media(&url).await.map_err(|e| e.to_string())?;
    tokio::task::spawn_blocking(move || {
        let media =
            media_engine::decode_image_bytes(&bytes, Some((32, 32))).map_err(|e| e.to_string())?;
        let mut rgba = crate::thumbs::first_frame(&media).ok_or("empty flag image")?;
        crate::thumbs::rgba_to_bgra(&mut rgba);
        Ok(Arc::new(RenderImage::new(vec![image::Frame::new(rgba)])))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_each_flag_once() {
        let mut s: FlagStore<u8> = FlagStore::default();
        assert_eq!(s.get_or_start("a"), (None, true));
        assert_eq!(s.get_or_start("a"), (None, false), "already loading");
        s.finish("a", Some(7));
        assert_eq!(s.get_or_start("a"), (Some(7), false));
        s.finish("b", None);
        assert_eq!(
            s.get_or_start("b"),
            (None, false),
            "failures are not retried"
        );
        assert_eq!(s.len(), 2);
    }
}
