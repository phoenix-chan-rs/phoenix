//! Pure media metadata & interaction helpers ported from `src/media_extras.ts`:
//! WebM EBML Title parser, `[sound=URL]` sound-post tag extraction, mouse-wheel volume,
//! and gallery stretch-to-fit math.

use std::sync::OnceLock;

use url::Url;

/// Extracts the `Title` element (`0x7BA9` / VINT `0x3BA9`) from a WebM's EBML `Segment -> Info`
/// section using the leading bytes of the file. Returns `None` if no title is present.
pub fn parse_webm_title(data: &[u8]) -> Option<String> {
    let mut i = 0usize;

    let read_vint = |idx: &mut usize| -> Option<u64> {
        let first = *data.get(*idx)?;
        *idx += 1;
        let mut n = u64::from(first);
        let mut len = 0u32;
        while len < 8 && n < (0x80 >> len) {
            len += 1;
        }
        if len >= 8 {
            return None;
        }
        n ^= 0x80 >> len;
        for _ in 0..len {
            let b = *data.get(*idx)?;
            *idx += 1;
            n = (n << 8) | u64::from(b);
        }
        Some(n)
    };

    while i < data.len() {
        let element = read_vint(&mut i)?;
        let size = read_vint(&mut i)?;
        if element == 0x3ba9 {
            let size_usize = usize::try_from(size).ok()?;
            let end = i.saturating_add(size_usize).min(data.len());
            return Some(String::from_utf8_lossy(&data[i..end]).into_owned());
        } else if element != 0x853_8067 && element != 0x549_a966 {
            // Not Segment or Info: skip the element's payload.
            let size_usize = usize::try_from(size).ok()?;
            i = i.checked_add(size_usize)?;
        }
    }
    None
}

/// Extracts the third-party audio URL from a `[sound=URL]` tag in a 4chan filename.
/// Percent-decodes the value, adds `https://` when scheme-less, and accepts only `http`/`https`.
pub fn parse_sound_post_url(filename: &str) -> Option<String> {
    let lower = filename.to_ascii_lowercase();
    let start_tag = lower.find("[sound=")?;
    let val_start = start_tag + "[sound=".len();
    let rel_end = filename[val_start..].find(']')?;
    let raw = &filename[val_start..val_start + rel_end];

    let decoded = percent_decode_utf8(raw)?.trim().to_owned();
    if decoded.is_empty() {
        return None;
    }

    let candidate = if decoded.starts_with("http") {
        decoded
    } else {
        format!("https://{decoded}")
    };

    let url = Url::parse(&candidate).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    url.host_str().filter(|h| !h.is_empty())?;
    Some(url.into())
}

fn percent_decode_utf8(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_nibble(bytes[i + 1])?;
            let lo = hex_nibble(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// XT `Volume.wheel`: computes the new volume (`0.0..=1.0`) after a mouse-wheel step (`delta_y < 0` is louder).
pub fn wheel_volume(volume: f64, delta_y: f64) -> f64 {
    let mut v = volume + 0.1;
    if delta_y < 0.0 {
        v *= 1.1;
    } else if delta_y > 0.0 {
        v /= 1.1;
    }
    (v - 0.1).clamp(0.0, 1.0)
}

/// XT gallery "Stretch to Fit": computes `(min_w, min_h)` so the media fills the frame preserving aspect ratio.
pub fn stretch_min_size(
    w: f64,
    h: f64,
    frame_w: f64,
    frame_h: f64,
    rotated: bool,
) -> Option<(f64, f64)> {
    if !(w > 0.0 && h > 0.0 && frame_w > 0.0 && frame_h > 0.0) {
        return None;
    }
    let (cw, ch) = if rotated {
        (frame_h, frame_w)
    } else {
        (frame_w, frame_h)
    };
    let min_h = ch.min((h / w) * cw);
    Some(((w / h) * min_h, min_h))
}

/// Builds minimal synthetic WebM EBML bytes containing a `Title` element (useful for tests).
pub fn mock_webm_bytes(title: &str) -> Vec<u8> {
    fn encode_size(len: usize) -> Vec<u8> {
        assert!(len < 0x3fff);
        if len < 0x7f {
            vec![(0x80 | len) as u8]
        } else {
            vec![(0x40 | (len >> 8)) as u8, (len & 0xff) as u8]
        }
    }
    let _ = OnceLock::<()>::new();
    let title_bytes = title.as_bytes();
    let mut title_el = vec![0x7b, 0xa9];
    title_el.extend(encode_size(title_bytes.len()));
    title_el.extend_from_slice(title_bytes);

    let mut info_el = vec![0x15, 0x49, 0xa9, 0x66];
    info_el.extend(encode_size(title_el.len()));
    info_el.extend(title_el);

    let mut seg_el = vec![0x18, 0x53, 0x80, 0x67];
    seg_el.extend(encode_size(info_el.len()));
    seg_el.extend(info_el);

    let mut out = vec![0x1a, 0x45, 0xdf, 0xa3, 0x80];
    out.extend(seg_el);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sound_post_url_parsing_matches_media_extras() {
        assert_eq!(
            parse_sound_post_url("cat[sound=files.catbox.moe%2Fabc123.mp3]").as_deref(),
            Some("https://files.catbox.moe/abc123.mp3")
        );
        assert_eq!(
            parse_sound_post_url("x [SOUND=https%3A%2F%2Fa.pomf.cat%2Fx.ogg] y").as_deref(),
            Some("https://a.pomf.cat/x.ogg")
        );
        assert_eq!(
            parse_sound_post_url("[sound=http://example.com/a.mp3]").as_deref(),
            Some("http://example.com/a.mp3")
        );
        assert_eq!(parse_sound_post_url("plain name"), None);
        assert_eq!(parse_sound_post_url("[sound=%E0%A4%A]"), None);
        assert_eq!(parse_sound_post_url("[sound=]"), None);
    }

    #[test]
    fn webm_title_parsing_matches_media_extras() {
        assert_eq!(
            parse_webm_title(&mock_webm_bytes("Hello")).as_deref(),
            Some("Hello")
        );
        assert_eq!(
            parse_webm_title(&mock_webm_bytes("Grüße — ok")).as_deref(),
            Some("Grüße — ok")
        );
        assert_eq!(parse_webm_title(&[0x1a, 0x45, 0xdf, 0xa3, 0x80]), None);
        assert_eq!(parse_webm_title(&[]), None);

        let mut skip = vec![0xec, 0x83, 1, 2, 3];
        skip.extend(mock_webm_bytes("After void"));
        assert_eq!(parse_webm_title(&skip).as_deref(), Some("After void"));
    }

    #[test]
    fn wheel_volume_and_stretch_min_size_match_media_extras() {
        assert!(wheel_volume(0.5, -1.0) > 0.5);
        assert!(wheel_volume(0.5, 1.0) < 0.5);
        assert_eq!(wheel_volume(1.0, -1.0), 1.0);
        assert_eq!(wheel_volume(0.0, 1.0), 0.0);

        assert_eq!(
            stretch_min_size(100.0, 50.0, 1000.0, 800.0, false),
            Some((1000.0, 500.0))
        );
        assert_eq!(
            stretch_min_size(100.0, 200.0, 1000.0, 800.0, false),
            Some((400.0, 800.0))
        );
        assert_eq!(stretch_min_size(0.0, 50.0, 1000.0, 800.0, false), None);
    }
}
