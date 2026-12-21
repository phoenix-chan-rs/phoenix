//! 4chan XT "Sauce" rule parser and URL expander (`%TURL`, `%URL`, `%IMG`, `%MD5`, `%sMD5`,
//! `%hMD5`, `%board`, `%name`, `%$0..`, `%%`, `%semi`, `boards:`, `types:`, `regexp:`).

use std::collections::HashSet;
use std::sync::OnceLock;

use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

/// 4chan XT's default Sauce list (identical to `storage::XT_DEFAULT_SAUCES` / `src/sauce_defaults.ts`).
pub const XT_DEFAULT_SAUCES: &str = r#"# Known filename formats:
https://www.pixiv.net/member_illust.php?mode=medium&illust_id=%$1;regexp:/^(\d+)_p\d+/
javascript:void(open("https://www.deviantart.com/"+%$1.replace(/_/g,"-")+"/art/"+parseInt(%$2,36)));regexp:/^\w+_by_(\w+)[_-]d([\da-z]{6})\b/
https://imgur.com/%$1;regexp:/^(?![a-zA-Z][a-z]{6})(?![A-Z]{7})(?!\d{7})([\da-zA-Z]{7})(?: \(\d+\))?\.\w+$/
https://flickr.com/photo.gne?id=%$1;regexp:/^(\d+)_[\da-f]{10}(?:_\w)*\b/
https://www.facebook.com/photo.php?fbid=%$1;regexp:/^\d+_(\d+)_\d+_[no]\b/

# Reverse image search:
https://www.google.com/searchbyimage?sbisrc=4chanx&image_url=%IMG&safe=off
https://yandex.com/images/search?rpt=imageview&url=%IMG
#//tineye.com/search?url=%IMG
#//www.bing.com/images/search?q=imgurl:%IMG&view=detailv2&iss=sbi#enterInsights
#https://lens.google.com/uploadbyurl?url=%IMG;text:lens

# Specialized reverse image search:
//iqdb.org/?url=%IMG
https://trace.moe/?auto&url=%IMG;text:wait
#//3d.iqdb.org/?url=%IMG
#//saucenao.com/search.php?url=%IMG

# "View Same" in archives:
http://eye.swfchan.com/search/?q=%name;types:swf
#https://desuarchive.org/_/search/image/%sMD5/
#https://archive.4plebs.org/_/search/image/%sMD5/
#https://boards.fireden.net/_/search/image/%sMD5/
#https://foolz.fireden.net/_/search/image/%sMD5/

# Other tools:
#http://exif.regex.info/exif.cgi?imgurl=%URL
#//imgops.com/start?url=%URL;types:gif,jpg,png
#//www.gif-explode.com/%URL;types:gif"#;

/// Parsed board scope (`boards:g,v`, `boards:sfw`, `boards:*`, `4chan.org:g`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BoardScope {
    pub boards: HashSet<String>,
    pub all: bool,
    pub sfw: bool,
    pub nsfw: bool,
}

fn is_fourchan_site(site: &str) -> bool {
    let lower = site.trim().to_ascii_lowercase();
    lower.is_empty()
        || lower == "*"
        || lower == "4chan"
        || lower == "4chan.org"
        || lower == "4channel.org"
}

/// Parses a 4chan XT `boards:` / `exclude:` comma-separated scope expression.
pub fn parse_board_scope(raw: &str) -> BoardScope {
    let mut scope = BoardScope::default();
    for raw_tok in raw.split(',') {
        let mut tok = raw_tok.trim();
        if tok.is_empty() {
            continue;
        }
        if tok.contains(':') {
            let parts: Vec<&str> = tok.split(':').collect();
            let site = parts[parts.len() - 2];
            tok = parts[parts.len() - 1].trim();
            if !is_fourchan_site(site) {
                continue;
            }
        }
        let b = tok.trim_matches('/').to_ascii_lowercase();
        if b.is_empty() {
            continue;
        }
        match b.as_str() {
            "*" => scope.all = true,
            "sfw" => scope.sfw = true,
            "nsfw" => scope.nsfw = true,
            _ => {
                scope.boards.insert(b);
            }
        }
    }
    scope
}

/// Optional lookup returning whether a board slug is worksafe (`Some(true)` = SFW).
pub type WorksafeLookup<'a> = &'a dyn Fn(&str) -> Option<bool>;

/// Returns true if `board` (lowercase) falls inside `scope`.
pub fn board_in_scope(
    scope: &BoardScope,
    board: &str,
    worksafe: Option<WorksafeLookup<'_>>,
) -> bool {
    if scope.all || scope.boards.contains(board) {
        return true;
    }
    if (scope.sfw || scope.nsfw)
        && let Some(ws_fn) = worksafe
        && let Some(ws) = ws_fn(board)
    {
        if ws && scope.sfw {
            return true;
        }
        if !ws && scope.nsfw {
            return true;
        }
    }
    false
}

/// Regex wrapper supporting leading JS-style anchored negative lookaheads (`^(?!foo)(?!bar)...`)
/// used by XT's default Imgur sauce rule without pulling in a backtracking regex engine.
#[derive(Debug, Clone)]
pub struct SauceRegex {
    main: Regex,
    forbid_prefixes: Vec<Regex>,
}

impl SauceRegex {
    fn compile(raw: &str) -> Result<Self, regex::Error> {
        let (pattern, flags) = if let Some(rest) = raw.strip_prefix('/')
            && let Some(last_slash) = rest.rfind('/')
            && rest[last_slash + 1..]
                .bytes()
                .all(|b| b.is_ascii_alphabetic())
        {
            (&rest[..last_slash], &rest[last_slash + 1..])
        } else {
            (raw, "")
        };

        let case_insensitive = flags.contains('i');
        let multi_line = flags.contains('m');
        let dot_matches_new_line = flags.contains('s');

        let build = |pat: &str| {
            RegexBuilder::new(pat)
                .case_insensitive(case_insensitive)
                .multi_line(multi_line)
                .dot_matches_new_line(dot_matches_new_line)
                .build()
        };

        // Extract leading `^(?!...)` groups if present.
        let mut forbid_prefixes = Vec::new();
        let mut main_pat = pattern.to_owned();
        if let Some(mut rest) = pattern.strip_prefix('^')
            && rest.starts_with("(?!")
        {
            let mut extracted = Vec::new();
            while let Some(after_open) = rest.strip_prefix("(?!") {
                let Some(close_idx) = find_matching_paren(after_open) else {
                    break;
                };
                extracted.push(&after_open[..close_idx]);
                rest = &after_open[close_idx + 1..];
            }
            if !extracted.is_empty() {
                for neg in extracted {
                    forbid_prefixes.push(build(&format!("^(?:{neg})"))?);
                }
                main_pat = format!("^{rest}");
            }
        }

        let main = build(&main_pat)?;
        Ok(Self {
            main,
            forbid_prefixes,
        })
    }

    fn captures<'a>(&self, text: &'a str) -> Option<regex::Captures<'a>> {
        if self.forbid_prefixes.iter().any(|re| re.is_match(text)) {
            return None;
        }
        self.main.captures(text)
    }
}

fn find_matching_paren(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut depth = 1usize;
    let mut i = 0;
    let mut in_class = false;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'[' if !in_class => {
                in_class = true;
                i += 1;
            }
            b']' if in_class => {
                in_class = false;
                i += 1;
            }
            b'(' if !in_class => {
                depth += 1;
                i += 1;
            }
            b')' if !in_class => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}

/// One parsed line from a 4chan XT Sauce configuration.
#[derive(Debug, Clone)]
pub struct SauceLink {
    pub url: String,
    pub text: String,
    pub boards: Option<BoardScope>,
    pub types: Option<Vec<String>>,
    pub regexp: Option<SauceRegex>,
}

/// Metadata for the file a sauce link is built for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SauceFile<'a> {
    pub board: &'a str,
    pub tim: u64,
    /// With leading dot (e.g. `".jpg"`).
    pub ext: &'a str,
    /// Original filename with extension.
    pub name: &'a str,
    /// Base64 MD5 from the 4chan API.
    pub md5: Option<&'a str>,
}

/// One rendered sauce anchor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SauceAnchor {
    pub href: String,
    pub text: String,
}

fn split_sauce_options(line: &str) -> Vec<&str> {
    const KEYWORDS: &[&str] = &["text", "boards", "types", "regexp", "sandbox"];
    let mut parts = Vec::new();
    let mut start = 0;
    for (idx, _) in line.match_indices(';') {
        let after = &line[idx + 1..];
        let matches_kw = KEYWORDS.iter().any(|kw| {
            after
                .strip_prefix(kw)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(':'))
        });
        if matches_kw {
            parts.push(&line[start..idx]);
            start = idx + 1;
        }
    }
    parts.push(&line[start..]);
    parts
}

/// Parses one Sauce line (`None` for comments, blank lines, `javascript:` URLs, or invalid regexps).
pub fn parse_sauce_line(raw: &str) -> Option<SauceLink> {
    static DOMAIN_LABEL_RE: OnceLock<Regex> = OnceLock::new();

    let line = raw.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }

    let parts = split_sauce_options(line);
    let url = (*parts.first()?).to_owned();
    if url.is_empty()
        || url
            .get(..11)
            .is_some_and(|p| p.eq_ignore_ascii_case("javascript:"))
    {
        return None;
    }

    let mut text: Option<String> = None;
    let mut boards: Option<BoardScope> = None;
    let mut types: Option<Vec<String>> = None;
    let mut regexp: Option<SauceRegex> = None;

    for part in &parts[1..] {
        let (key, val) = match part.split_once(':') {
            Some((k, v)) => (k, v),
            None => (*part, ""),
        };
        match key {
            "text" => {
                if !val.is_empty() {
                    text = Some(val.to_owned());
                }
            }
            "boards" => boards = Some(parse_board_scope(val)),
            "types" => {
                if !val.is_empty() {
                    types = Some(val.split(',').map(str::to_owned).collect());
                }
            }
            "regexp" => {
                regexp = Some(SauceRegex::compile(val).ok()?);
            }
            _ => {}
        }
    }

    let label = text.unwrap_or_else(|| {
        let re = DOMAIN_LABEL_RE.get_or_init(|| Regex::new(r"(\w+)\.\w+/").unwrap());
        re.captures(&url)
            .and_then(|c| c.get(1))
            .map_or_else(|| "?".to_owned(), |m| m.as_str().to_owned())
    });

    Some(SauceLink {
        url,
        text: label,
        boards,
        types,
        regexp,
    })
}

/// Parses every usable link of a multi-line Sauce list.
pub fn parse_sauces(text: &str) -> Vec<SauceLink> {
    text.lines().filter_map(parse_sauce_line).collect()
}

/// Returns non-comment, non-blank lines that could not be parsed (bad regexp or `javascript:`).
pub fn unusable_sauce_lines(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#') && parse_sauce_line(l).is_none())
        .map(str::to_owned)
        .collect()
}

/// XT `%sMD5`: URL-safe base64 without padding.
pub fn md5_url_safe(md5: &str) -> String {
    md5.chars()
        .filter_map(|c| match c {
            '+' => Some('-'),
            '/' => Some('_'),
            '=' => None,
            other => Some(other),
        })
        .collect()
}

/// XT `%hMD5`: decodes standard base64 MD5 to lowercase hex, or `None` if not valid base64.
pub fn md5_hex(md5: &str) -> Option<String> {
    let bytes = decode_base64(md5)?;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    Some(out)
}

fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if clean.is_empty() || !clean.len().is_multiple_of(4) {
        return None;
    }
    let val = |b: u8| -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity(clean.len() / 4 * 3);
    let chunks = clean.as_chunks::<4>().0;
    for (idx, chunk) in chunks.iter().enumerate() {
        let is_last = idx + 1 == chunks.len();
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] == b'=' {
            if !is_last || chunk[3] != b'=' {
                return None;
            }
            break;
        }
        let c = val(chunk[2])?;
        out.push((b << 4) | (c >> 2));
        if chunk[3] == b'=' {
            if !is_last {
                return None;
            }
            break;
        }
        let d = val(chunk[3])?;
        out.push((c << 6) | d);
    }
    Some(out)
}

/// Public URLs of a file on the image host (defaults to `i.4cdn.org`).
pub fn public_file_urls(file: &SauceFile<'_>, host: &str) -> (String, String) {
    let trimmed = host.trim();
    let without_scheme = match trimmed.find("://") {
        Some(pos) if trimmed[..pos].bytes().all(|b| b.is_ascii_alphabetic()) => &trimmed[pos + 3..],
        _ => trimmed,
    };
    let clean = without_scheme.trim_end_matches('/');
    let h = if clean.is_empty() {
        "i.4cdn.org"
    } else {
        clean
    };
    (
        format!("https://{h}/{}/{}{}", file.board, file.tim, file.ext),
        format!("https://{h}/{}/{}s.jpg", file.board, file.tim),
    )
}

fn encode_uri_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'!'
            | b'~'
            | b'*'
            | b'\''
            | b'('
            | b')' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Builds a single [`SauceAnchor`] for `file`, returning `None` if constraints do not match
/// or a required placeholder (e.g. `%MD5`) is missing.
pub fn build_sauce_link(
    link: &SauceLink,
    file: &SauceFile<'_>,
    host: &str,
    worksafe: Option<WorksafeLookup<'_>>,
) -> Option<SauceAnchor> {
    static PARAM_RE: OnceLock<Regex> = OnceLock::new();
    let param_re = PARAM_RE
        .get_or_init(|| Regex::new(r"%(T?URL|IMG|[sh]?MD5|board|name|%|semi|\$\d+)").unwrap());

    let ext = file.ext.strip_prefix('.').unwrap_or(file.ext);
    if let Some(scope) = &link.boards
        && !board_in_scope(scope, &file.board.to_ascii_lowercase(), worksafe)
    {
        return None;
    }
    if let Some(types) = &link.types
        && !types.iter().any(|t| t == ext)
    {
        return None;
    }

    let captures = if let Some(re) = &link.regexp {
        Some(re.captures(file.name)?)
    } else {
        None
    };

    let (url, thumb) = public_file_urls(file, host);
    let img = if matches!(ext, "gif" | "jpg" | "jpeg" | "png") {
        url.as_str()
    } else {
        thumb.as_str()
    };
    let md5 = file.md5.filter(|m| !m.is_empty());
    let smd5 = md5.map(md5_url_safe);
    let hmd5 = md5.and_then(md5_hex);

    let expand = |template: &str, encode: bool| -> Option<String> {
        let mut out = String::with_capacity(template.len());
        let mut last = 0;
        for m in param_re.captures_iter(template) {
            let full = m.get(0).unwrap();
            out.push_str(&template[last..full.start()]);
            last = full.end();
            let param = &m[1];
            let val: &str = if let Some(idx_str) = param.strip_prefix('$') {
                let Some(caps) = &captures else {
                    out.push_str(full.as_str());
                    continue;
                };
                let idx = idx_str.parse::<usize>().ok().unwrap_or(usize::MAX);
                caps.get(idx).map_or("", |c| c.as_str())
            } else {
                match param {
                    "URL" => &url,
                    "TURL" => &thumb,
                    "IMG" => img,
                    "MD5" => md5?,
                    "sMD5" => smd5.as_deref()?,
                    "hMD5" => hmd5.as_deref()?,
                    "board" => file.board,
                    "name" => file.name,
                    "%" => "%",
                    "semi" => ";",
                    _ => return None,
                }
            };
            if encode && param != "%" && param != "semi" {
                out.push_str(&encode_uri_component(val));
            } else {
                out.push_str(val);
            }
        }
        out.push_str(&template[last..]);
        Some(out)
    };

    let mut href = expand(&link.url, true)?;
    let text = expand(&link.text, false)?;
    if href.starts_with("//") {
        href = format!("https:{href}");
    }
    if !(href.starts_with("http://")
        || href.starts_with("https://")
        || href
            .get(..7)
            .is_some_and(|p| p.eq_ignore_ascii_case("http://"))
        || href
            .get(..8)
            .is_some_and(|p| p.eq_ignore_ascii_case("https://")))
    {
        return None;
    }
    Some(SauceAnchor { href, text })
}

/// Builds all applicable sauce links for `file`, in list order.
pub fn sauce_links_for(
    links: &[SauceLink],
    file: &SauceFile<'_>,
    host: &str,
    worksafe: Option<WorksafeLookup<'_>>,
) -> Vec<SauceAnchor> {
    links
        .iter()
        .filter_map(|l| build_sauce_link(l, file, host, worksafe))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MD5: &str = "AAECAwQFBgcICQoLDA0ODw==";

    fn jpg() -> SauceFile<'static> {
        SauceFile {
            board: "g",
            tim: 1_700_000_000_123,
            ext: ".jpg",
            name: "cat picture.jpg",
            md5: Some(MD5),
        }
    }

    #[test]
    fn sauce_parameters_are_expanded_and_encoded() {
        let link = parse_sauce_line(
            "https://example.com/?u=%URL&t=%TURL&i=%IMG&m=%MD5&s=%sMD5&h=%hMD5&b=%board&n=%name&p=%%&c=%semi",
        )
        .unwrap();
        let a = build_sauce_link(&link, &jpg(), "i.4cdn.org", None).unwrap();
        let expected = format!(
            "https://example.com/?u={}&t={}&i={}&m={}&s=AAECAwQFBgcICQoLDA0ODw&h=000102030405060708090a0b0c0d0e0f&b=g&n=cat%20picture.jpg&p=%&c=;",
            encode_uri_component("https://i.4cdn.org/g/1700000000123.jpg"),
            encode_uri_component("https://i.4cdn.org/g/1700000000123s.jpg"),
            encode_uri_component("https://i.4cdn.org/g/1700000000123.jpg"),
            encode_uri_component(MD5),
        );
        assert_eq!(a.href, expected);
        assert_eq!(a.text, "example");
    }

    #[test]
    fn sauce_img_uses_thumb_for_videos_and_respects_host() {
        let link = parse_sauce_line("//iqdb.org/?url=%IMG;text:IQDB %board").unwrap();
        let webm = SauceFile {
            ext: ".webm",
            name: "clip.webm",
            ..jpg()
        };
        let a = build_sauce_link(&link, &webm, "https://img.example.net/", None).unwrap();
        assert_eq!(
            a.href,
            format!(
                "https://iqdb.org/?url={}",
                encode_uri_component("https://img.example.net/g/1700000000123s.jpg")
            )
        );
        assert_eq!(a.text, "IQDB g");
        assert_eq!(
            public_file_urls(&jpg(), "").0,
            "https://i.4cdn.org/g/1700000000123.jpg"
        );
    }

    #[test]
    fn sauce_boards_types_regexp_and_missing_md5() {
        let f = jpg();
        assert!(
            build_sauce_link(
                &parse_sauce_line("https://a.com/%name;boards:a,jp").unwrap(),
                &f,
                "",
                None
            )
            .is_none()
        );
        assert_eq!(
            build_sauce_link(
                &parse_sauce_line("https://a.com/%name;boards:g").unwrap(),
                &f,
                "",
                None
            )
            .unwrap()
            .href,
            "https://a.com/cat%20picture.jpg"
        );
        assert!(
            build_sauce_link(
                &parse_sauce_line("https://a.com/%name;types:gif,png").unwrap(),
                &f,
                "",
                None
            )
            .is_none()
        );
        assert!(
            build_sauce_link(
                &parse_sauce_line("https://a.com/%name;types:jpg").unwrap(),
                &f,
                "",
                None
            )
            .is_some()
        );

        let pixiv = parse_sauce_line(r"https://www.pixiv.net/i=%$1;regexp:/^(\d+)_p\d+/").unwrap();
        let pfile = SauceFile {
            name: "12345_p0.png",
            ext: ".png",
            ..f
        };
        assert_eq!(
            build_sauce_link(&pixiv, &pfile, "", None).unwrap().href,
            "https://www.pixiv.net/i=12345"
        );
        assert!(build_sauce_link(&pixiv, &f, "", None).is_none());

        let no_md5 = SauceFile { md5: None, ..f };
        assert!(
            build_sauce_link(
                &parse_sauce_line("https://a.com/%sMD5").unwrap(),
                &no_md5,
                "",
                None
            )
            .is_none()
        );
        assert_eq!(md5_url_safe("a+b/c=="), "a-b_c");
        assert_eq!(md5_hex("not base64!"), None);
    }

    #[test]
    fn sauce_skips_comments_javascript_and_bad_regexps() {
        assert!(parse_sauce_line("# comment").is_none());
        assert!(parse_sauce_line("   ").is_none());
        assert!(parse_sauce_line(r#"javascript:void(open("x"))"#).is_none());
        assert!(parse_sauce_line("https://a.com/;regexp:/(/").is_none());
        assert_eq!(
            unusable_sauce_lines("https://a.com/\n#x\nhttps://b.com/;regexp:/(/"),
            vec!["https://b.com/;regexp:/(/"]
        );
    }

    #[test]
    fn xt_default_sauces_produce_expected_links_including_imgur_and_swf() {
        let links = parse_sauces(XT_DEFAULT_SAUCES);
        let out = sauce_links_for(&links, &jpg(), "i.4cdn.org", None);
        let labels: Vec<&str> = out.iter().map(|a| a.text.as_str()).collect();
        assert_eq!(labels, vec!["google", "yandex", "iqdb", "wait"]);

        let imgur_file = SauceFile {
            name: "aB3dE9x.jpg",
            ..jpg()
        };
        assert!(
            sauce_links_for(&links, &imgur_file, "", None)
                .iter()
                .any(|a| a.href == "https://imgur.com/aB3dE9x")
        );
        // Rejects ordinary 7-letter capitalized words like "Desktop.jpg" via negative lookahead.
        let word_file = SauceFile {
            name: "Desktop.jpg",
            ..jpg()
        };
        assert!(
            !sauce_links_for(&links, &word_file, "", None)
                .iter()
                .any(|a| a.href.contains("imgur.com"))
        );

        let swf_file = SauceFile {
            ext: ".swf",
            name: "game.swf",
            ..jpg()
        };
        assert!(
            sauce_links_for(&links, &swf_file, "", None)
                .iter()
                .any(|a| a.text == "swfchan")
        );
    }
}
