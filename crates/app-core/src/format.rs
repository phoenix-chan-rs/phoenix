//! 4chan XT post-info formatting: Time Formatting (`%m/%d/%y(%a)%H:%M:%S`),
//! Relative Post Dates, 4chan file sizes, XT `fileInfo` template, and filename truncation.

use serde::{Deserialize, Serialize};

/// XT's default `time` format, matching 4chan's default date line.
pub const DEFAULT_TIME_FORMAT: &str = "%m/%d/%y(%a)%H:%M:%S";

/// XT's default `fileInfo` format.
pub const DEFAULT_FILE_INFO_FORMAT: &str = "%l %d (%p%s, %r%g)";

const DAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// Decomposed calendar date and wall-clock time for [`format_xt_time`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DateTimeParts {
    pub year: i32,
    /// 1..=12
    pub month: u8,
    /// 1..=31
    pub day: u8,
    /// 0 = Sunday .. 6 = Saturday
    pub weekday: u8,
    /// 0..=23
    pub hour: u8,
    /// 0..=59
    pub minute: u8,
    /// 0..=59
    pub second: u8,
}

impl DateTimeParts {
    /// Converts a Unix timestamp in seconds (with optional UTC offset in seconds) to calendar parts.
    ///
    /// Uses Howard Hinnant's civil-from-days algorithm (exact across the proleptic Gregorian calendar).
    pub fn from_unix_with_offset(unix_sec: i64, tz_offset_secs: i64) -> Self {
        let adjusted = unix_sec.saturating_add(tz_offset_secs);
        let days = adjusted.div_euclid(86_400);
        let sod = adjusted.rem_euclid(86_400) as u32;

        let hour = (sod / 3600) as u8;
        let minute = ((sod % 3600) / 60) as u8;
        let second = (sod % 60) as u8;

        // 1970-01-01 was Thursday (weekday 4).
        let weekday = (days + 4).rem_euclid(7) as u8;

        let z = days + 719_468;
        let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
        let doe = (z - era * 146_097) as u64; // [0, 146096]
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365; // [0, 399]
        let y = (yoe as i64) + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
        let mp = (5 * doy + 2) / 153; // [0, 11]
        let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
        let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
        let year = (y + i64::from(m <= 2)) as i32;

        Self {
            year,
            month: m as u8,
            day: d as u8,
            weekday,
            hour,
            minute,
            second,
        }
    }

    /// Converts a Unix timestamp in seconds to UTC calendar parts.
    pub fn from_unix_utc(unix_sec: i64) -> Self {
        Self::from_unix_with_offset(unix_sec, 0)
    }
}

/// Formats calendar parts with XT's Time Formatting tokens:
/// `%a %A %b %B %d %e %H %I %k %l %m %M %p %P %S %y %Y %%`. Unknown tokens are kept verbatim.
pub fn format_xt_time(dt: &DateTimeParts, format: &str) -> String {
    let fmt = if format.is_empty() {
        DEFAULT_TIME_FORMAT
    } else {
        format
    };
    let day_name = DAYS[(dt.weekday as usize).min(6)];
    let month_name = MONTHS[(dt.month.saturating_sub(1) as usize).min(11)];
    let h12 = match dt.hour % 12 {
        0 => 12,
        n => n,
    };

    let mut out = String::with_capacity(fmt.len() + 16);
    let mut chars = fmt.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '%'
            && let Some(&tok) = chars.peek()
            && (tok.is_ascii_alphabetic() || tok == '%')
        {
            chars.next();
            match tok {
                'a' => out.push_str(&day_name[..3]),
                'A' => out.push_str(day_name),
                'b' => out.push_str(&month_name[..3]),
                'B' => out.push_str(month_name),
                'd' => out.push_str(&format!("{:02}", dt.day)),
                'e' => out.push_str(&dt.day.to_string()),
                'H' => out.push_str(&format!("{:02}", dt.hour)),
                'I' => out.push_str(&format!("{h12:02}")),
                'k' => out.push_str(&dt.hour.to_string()),
                'l' => out.push_str(&h12.to_string()),
                'm' => out.push_str(&format!("{:02}", dt.month)),
                'M' => out.push_str(&format!("{:02}", dt.minute)),
                'p' => out.push_str(if dt.hour < 12 { "AM" } else { "PM" }),
                'P' => out.push_str(if dt.hour < 12 { "am" } else { "pm" }),
                'S' => out.push_str(&format!("{:02}", dt.second)),
                'y' => out.push_str(&format!("{:02}", dt.year.rem_euclid(100))),
                'Y' => out.push_str(&dt.year.to_string()),
                '%' => out.push('%'),
                other => {
                    out.push('%');
                    out.push(other);
                }
            }
            continue;
        }
        out.push(ch);
    }
    out
}

const SECOND_MS: f64 = 1000.0;
const MINUTE_MS: f64 = 60.0 * SECOND_MS;
const HOUR_MS: f64 = 60.0 * MINUTE_MS;
const DAY_MS: f64 = 24.0 * HOUR_MS;
const MONTH_MS: f64 = 30.0 * DAY_MS;
const YEAR_MS: f64 = 365.0 * DAY_MS;

/// XT Relative Post Dates text: `"29 minutes ago"`, `"1 hour ago"`, `"just now"`.
pub fn format_relative_date(unix_sec: i64, now_ms: i64) -> String {
    let diff = (now_ms as f64) - (unix_sec as f64) * 1000.0;
    let future = diff < 0.0;
    let abs = diff.abs();
    let units = [
        (YEAR_MS, "year"),
        (MONTH_MS, "month"),
        (DAY_MS, "day"),
        (HOUR_MS, "hour"),
        (MINUTE_MS, "minute"),
        (SECOND_MS, "second"),
    ];
    for (ms, unit) in units {
        let n = abs / ms;
        if n >= 1.0 {
            let rounded = n.round() as u64;
            let suffix = if rounded == 1 { "" } else { "s" };
            return if future {
                format!("{rounded} {unit}{suffix} from now")
            } else {
                format!("{rounded} {unit}{suffix} ago")
            };
        }
    }
    "just now".to_owned()
}

/// Primary text + hover tooltip for a post's timestamp.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostDateDisplay {
    pub text: String,
    pub title: String,
}

/// Computes primary date text and hover tooltip (swapped depending on `relative_dates`).
pub fn post_date_text(
    unix_sec: i64,
    tz_offset_secs: i64,
    relative_dates: bool,
    time_format: &str,
    now_ms: i64,
) -> PostDateDisplay {
    let dt = DateTimeParts::from_unix_with_offset(unix_sec, tz_offset_secs);
    let absolute = format_xt_time(&dt, time_format);
    let relative = format_relative_date(unix_sec, now_ms);
    if relative_dates {
        PostDateDisplay {
            text: relative,
            title: absolute,
        }
    } else {
        PostDateDisplay {
            text: absolute,
            title: relative,
        }
    }
}

/// 4chan's file size text: `"812 B"`, `"12 KB"`, `"1.50 MB"`.
pub fn format_chan_file_size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    if bytes < 1024 * 1024 {
        let kb = ((bytes as f64) / 1024.0).round() as u64;
        return format!("{kb} KB");
    }
    format!("{:.2} MB", (bytes as f64) / (1024.0 * 1024.0))
}

/// Input metadata for [`format_file_info`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileInfoInput<'a> {
    /// Original filename without extension.
    pub filename: &'a str,
    /// Extension with leading dot (e.g. `".png"`).
    pub ext: &'a str,
    pub tim: u64,
    pub fsize: Option<u64>,
    pub w: Option<u32>,
    pub h: Option<u32>,
    pub spoiler: bool,
}

/// A single rendered part of XT's `fileInfo` header line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FileInfoPart {
    Text { text: String },
    Link { text: String, title: String },
    Download,
}

/// XT shortens long filenames (> 30 chars) to the first 25 chars plus `"(...)"` + ext.
pub fn truncate_filename(name: &str, ext: &str) -> String {
    if name.chars().count() > 30 {
        let prefix: String = name.chars().take(25).collect();
        format!("{prefix}(...){ext}")
    } else {
        format!("{name}{ext}")
    }
}

/// Splits XT's `fileInfo` format into text, link, and download parts.
pub fn format_file_info(format: &str, f: &FileInfoInput<'_>) -> Vec<FileInfoPart> {
    let fmt = if format.is_empty() {
        DEFAULT_FILE_INFO_FORMAT
    } else {
        format
    };
    let full = format!("{}{}", f.filename, f.ext);
    let short = truncate_filename(f.filename, f.ext);
    let chan_name = format!("{}{}", f.tim, f.ext);
    let size = f.fsize.unwrap_or(0);
    let mut parts: Vec<FileInfoPart> = Vec::new();

    let push_text = |parts: &mut Vec<FileInfoPart>, text: &str| {
        if text.is_empty() {
            return;
        }
        if let Some(FileInfoPart::Text { text: prev }) = parts.last_mut() {
            prev.push_str(text);
        } else {
            parts.push(FileInfoPart::Text {
                text: text.to_owned(),
            });
        }
    };

    let bytes = fmt.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut seg_start = 0;

    while i < len {
        if bytes[i] == b'%' && i + 1 < len {
            let tok = bytes[i + 1];
            let recognized = matches!(
                tok,
                b'l' | b'L'
                    | b'T'
                    | b'n'
                    | b'N'
                    | b't'
                    | b'd'
                    | b'p'
                    | b'B'
                    | b'K'
                    | b'M'
                    | b's'
                    | b'r'
                    | b'g'
                    | b'%'
            );
            if recognized {
                push_text(&mut parts, &fmt[seg_start..i]);
                match tok {
                    b'l' => parts.push(FileInfoPart::Link {
                        text: short.clone(),
                        title: full.clone(),
                    }),
                    b'L' => parts.push(FileInfoPart::Link {
                        text: full.clone(),
                        title: full.clone(),
                    }),
                    b'T' => parts.push(FileInfoPart::Link {
                        text: chan_name.clone(),
                        title: full.clone(),
                    }),
                    b'n' => push_text(&mut parts, &short),
                    b'N' => push_text(&mut parts, &full),
                    b't' => push_text(&mut parts, &chan_name),
                    b'd' => parts.push(FileInfoPart::Download),
                    b'p' => {
                        if f.spoiler {
                            push_text(&mut parts, "Spoiler, ");
                        }
                    }
                    b'B' => push_text(&mut parts, &format!("{size} Bytes")),
                    b'K' => {
                        let kb = ((size as f64) / 1024.0).round() as u64;
                        push_text(&mut parts, &format!("{kb} KB"));
                    }
                    b'M' => {
                        let mb = ((size as f64 / 1_048_576.0) * 100.0).round() / 100.0;
                        // Format like JS `Math.round(...) / 100` (strips trailing zeroes)
                        let s = if (mb - mb.round()).abs() < 1e-9 {
                            format!("{} MB", mb.round() as i64)
                        } else {
                            let formatted = format!("{mb:.2}");
                            format!("{} MB", formatted.trim_end_matches('0'))
                        };
                        push_text(&mut parts, &s);
                    }
                    b's' => push_text(&mut parts, &format_chan_file_size(size)),
                    b'r' => {
                        if f.ext.eq_ignore_ascii_case(".pdf") {
                            push_text(&mut parts, "PDF");
                        } else {
                            let w = f.w.map_or_else(|| "?".to_owned(), |v| v.to_string());
                            let h = f.h.map_or_else(|| "?".to_owned(), |v| v.to_string());
                            push_text(&mut parts, &format!("{w}x{h}"));
                        }
                    }
                    b'g' => {}
                    b'%' => push_text(&mut parts, "%"),
                    _ => {}
                }
                i += 2;
                seg_start = i;
                continue;
            }
        }
        i += 1;
    }
    push_text(&mut parts, &fmt[seg_start..]);
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_dt() -> DateTimeParts {
        // Thursday 17 December 2026, 21:05:09
        DateTimeParts {
            year: 2026,
            month: 12,
            day: 17,
            weekday: 4,
            hour: 21,
            minute: 5,
            second: 9,
        }
    }

    #[test]
    fn xt_time_format_matches_4chan_default_and_tokens() {
        let dt = sample_dt();
        assert_eq!(
            format_xt_time(&dt, "%m/%d/%y(%a)%H:%M:%S"),
            "12/17/26(Thu)21:05:09"
        );
        assert_eq!(format_xt_time(&dt, ""), "12/17/26(Thu)21:05:09");
        assert_eq!(
            format_xt_time(&dt, "%A %B %e %Y"),
            "Thursday December 17 2026"
        );
        assert_eq!(
            format_xt_time(&dt, "%b %d %I:%M %p / %l%P / %k"),
            "Dec 17 09:05 PM / 9pm / 21"
        );
        assert_eq!(format_xt_time(&dt, "100%% %q"), "100% %q");

        // Verify civil-from-days matches Thursday 2026-12-17 21:05:09 UTC
        let unix = 1_797_541_509;
        assert_eq!(DateTimeParts::from_unix_utc(unix), dt);
    }

    #[test]
    fn relative_post_dates_and_swap() {
        let now_sec = 1_797_508_800i64; // 2026-12-17 12:00:00 UTC
        let now_ms = now_sec * 1000;
        assert_eq!(format_relative_date(now_sec, now_ms), "just now");
        assert_eq!(format_relative_date(now_sec - 1, now_ms), "1 second ago");
        assert_eq!(
            format_relative_date(now_sec - 29 * 60, now_ms),
            "29 minutes ago"
        );
        assert_eq!(format_relative_date(now_sec - 3600, now_ms), "1 hour ago");
        assert_eq!(
            format_relative_date(now_sec - 3 * 86_400, now_ms),
            "3 days ago"
        );
        assert_eq!(
            format_relative_date(now_sec + 120, now_ms),
            "2 minutes from now"
        );

        let sec = now_sec - 60;
        let rel = post_date_text(sec, 0, true, "%H:%M", now_ms);
        assert_eq!(rel.text, "1 minute ago");
        assert_eq!(rel.title, "11:59");
        let abs = post_date_text(sec, 0, false, "%H:%M", now_ms);
        assert_eq!(abs.text, "11:59");
        assert_eq!(abs.title, "1 minute ago");
    }

    #[test]
    fn file_sizes_info_format_and_truncation() {
        assert_eq!(format_chan_file_size(812), "812 B");
        assert_eq!(format_chan_file_size(12 * 1024 + 300), "12 KB");
        assert_eq!(format_chan_file_size(1_572_864), "1.50 MB");

        let f = FileInfoInput {
            filename: "gtggg",
            ext: ".png",
            tim: 1_700_000_000_123,
            fsize: Some(12 * 1024),
            w: Some(696),
            h: Some(61),
            spoiler: false,
        };
        assert_eq!(
            format_file_info("%l %d (%p%s, %r%g)", &f),
            vec![
                FileInfoPart::Link {
                    text: "gtggg.png".into(),
                    title: "gtggg.png".into(),
                },
                FileInfoPart::Text { text: " ".into() },
                FileInfoPart::Download,
                FileInfoPart::Text {
                    text: " (12 KB, 696x61)".into(),
                },
            ]
        );
        let spoiler_f = FileInfoInput { spoiler: true, ..f };
        assert_eq!(
            format_file_info("%N %t %p%B", &spoiler_f),
            vec![FileInfoPart::Text {
                text: "gtggg.png 1700000000123.png Spoiler, 12288 Bytes".into(),
            }]
        );
        let pdf_f = FileInfoInput { ext: ".pdf", ..f };
        assert_eq!(
            format_file_info("%r", &pdf_f),
            vec![FileInfoPart::Text { text: "PDF".into() }]
        );

        assert_eq!(
            truncate_filename(&"a".repeat(31), ".jpg"),
            format!("{}(...).jpg", "a".repeat(25))
        );
        assert_eq!(
            truncate_filename(&"a".repeat(30), ".jpg"),
            format!("{}.jpg", "a".repeat(30))
        );
    }
}
