//! Downloads the audio of a sound post. The link is part of a file name anyone can post, so
//! Phoenix fetches it itself (public addresses only, limited size, audio containers only) and
//! hands libmpv the local file.

use linkinfo::public_net::{AllowIp, url_allowed};
use url::Url;

use crate::MediaError;

/// Largest sound file fetched.
pub const MAX_SOUND_BYTES: usize = 32 * 1024 * 1024;

/// Whether `data` starts like an audio container. Anything else (a playlist, a web page) is
/// kept away from libmpv.
fn looks_like_audio(data: &[u8]) -> bool {
    data.starts_with(b"ID3")
        || data.starts_with(b"OggS")
        || data.starts_with(b"fLaC")
        || data.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) // WebM / Matroska
        || (data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WAVE"))
        || data.get(4..8) == Some(b"ftyp") // MP4 / M4A
        || matches!(data, [0xff, b, ..] if b & 0xe0 == 0xe0) // MP3 / AAC frames
}

pub(crate) async fn fetch_sound(
    client: &reqwest::Client,
    url: &str,
    allow: AllowIp,
    max_bytes: usize,
) -> Result<Vec<u8>, MediaError> {
    let fail = |why: String| MediaError::Fetch(format!("sound link: {why}"));
    let url = Url::parse(url).map_err(|e| fail(e.to_string()))?;
    if !url_allowed(&url, allow) {
        return Err(fail("not a public web address".into()));
    }
    let mut response = client
        .get(url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| fail(e.to_string()))?;
    let too_big = || fail(format!("larger than {max_bytes} bytes"));
    if response
        .content_length()
        .is_some_and(|n| n > max_bytes as u64)
    {
        return Err(too_big());
    }
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| fail(e.to_string()))? {
        if data.len() + chunk.len() > max_bytes {
            return Err(too_big());
        }
        data.extend_from_slice(&chunk);
    }
    if !looks_like_audio(&data) {
        return Err(fail("not an audio file".into()));
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use std::net::IpAddr;

    use linkinfo::public_net::client_builder;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    /// The test server's address only; every other private address stays refused.
    fn allow_test_server(ip: IpAddr) -> bool {
        ip == IpAddr::from([127, 0, 0, 1])
    }

    async fn serve() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let path = String::from_utf8_lossy(&buf[..n]).into_owned();
                let path = path.split_whitespace().nth(1).unwrap_or("/");
                let reply = match path {
                    "/ok" => "200 OK\r\n\r\nOggS-sound".to_owned(),
                    "/list" => "200 OK\r\n\r\n#EXTM3U\nhttp://10.0.0.1/x".to_owned(),
                    // No Content-Length: only the running total can stop it.
                    "/big" => format!("200 OK\r\n\r\nOggS{}", "x".repeat(5000)),
                    "/private" => "302 Found\r\nLocation: http://10.0.0.1/x\r\n\r\n".to_owned(),
                    _ => "302 Found\r\nLocation: /ok\r\n\r\n".to_owned(),
                };
                let _ = stream
                    .write_all(format!("HTTP/1.0 {reply}").as_bytes())
                    .await;
                let _ = stream.shutdown().await;
            }
        });
        base
    }

    #[tokio::test]
    async fn fetches_audio_and_refuses_everything_else() {
        let base = serve().await;
        let client = client_builder(allow_test_server).build().unwrap();
        let get = |path: &str| {
            let (client, url) = (client.clone(), format!("{base}{path}"));
            async move { fetch_sound(&client, &url, allow_test_server, 1000).await }
        };
        assert_eq!(get("/ok").await.unwrap(), b"OggS-sound");
        assert_eq!(get("/moved").await.unwrap(), b"OggS-sound");
        for path in ["/private", "/list", "/big"] {
            assert!(get(path).await.is_err(), "{path}");
        }
        let private = fetch_sound(&client, "http://10.0.0.1/a", allow_test_server, 1000).await;
        assert!(private.unwrap_err().to_string().contains("not a public"));
    }
}
