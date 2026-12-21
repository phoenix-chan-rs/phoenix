//! Filter engine and settings importer compatible with 4chan X / 4chan XT syntax.
//!
//! 4chan X filters are lines such as
//! `/regex/i;boards:g,a;highlight:custom-class;top:yes`, grouped by the
//! post field they match (`general`, `name`, `tripcode`, `comment`, `MD5`, and so on).
//! This crate parses those filter lines, evaluates posts against compiled rules,
//! and imports 4chan X, 4chan XT, and Phoenix JSON settings exports.

mod import;
mod rules;
pub mod xt;

pub use import::{
    ConfKeyReport, ImportError, ImportedReadPosition, ImportedSettings, ImportedWatchedThread,
    SkippedKey, XT_EXPORT_VERSION, XtExportInput, build_4chan_xt_export, is_valid_board_slug,
    parse_4chan_x_json, parse_boardnav,
};
pub use rules::{
    FilterAction, FilterEngine, FilterRule, OpScope, PostFields, count_active_rules,
    parse_filter_rules,
};
pub use xt::{EvalOptions, XtFilterEngine, XtMatch, XtPost, XtRule, parse_xt_rule};

/// Post fields 4chan X can filter on, using the names its settings use.
pub const FILTER_FIELDS: &[&str] = &[
    "postID",
    "name",
    "uniqueID",
    "tripcode",
    "capcode",
    "pass",
    "email",
    "subject",
    "comment",
    "flag",
    "filename",
    "dimensions",
    "filesize",
    "MD5",
];

/// All accepted 4chan X filter fields, including `"general"` plus [`FILTER_FIELDS`].
pub const ALL_FILTER_FIELDS: &[&str] = &[
    "general",
    "postID",
    "name",
    "uniqueID",
    "tripcode",
    "capcode",
    "pass",
    "email",
    "subject",
    "comment",
    "flag",
    "filename",
    "dimensions",
    "filesize",
    "MD5",
];

/// Whether `field` is an accepted 4chan X filter field (including `"general"`).
pub fn is_filter_field(field: &str) -> bool {
    ALL_FILTER_FIELDS.contains(&field)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    #[test]
    fn knows_4chan_x_fields() {
        assert_eq!(FILTER_FIELDS.len(), 14);
        assert_eq!(ALL_FILTER_FIELDS.len(), 15);
        assert_eq!(ALL_FILTER_FIELDS[0], "general");
        assert_eq!(&ALL_FILTER_FIELDS[1..], FILTER_FIELDS);

        assert!(is_filter_field("general"));
        assert!(is_filter_field("comment"));
        assert!(is_filter_field("MD5"));
        assert!(!is_filter_field("nonsense"));
    }

    #[test]
    fn parses_real_4chan_x_export() {
        let json = r##"{
            "version": "1.14.23.3",
            "date": 1710000000000,
            "Conf": {
                "boardnav": "[ toggle-all ]\na-replace\ng-replace\n/v/-title\n[ a / g / vg / diy-index / lit-catalog ]\n[ external-text(\"4chan\", \"https://www.4chan.org/\") ]\n[ current-title ]",
                "Interval": 15,
                "Image Hover": true,
                "Quote Inline": false,
                "Index Sort": "lastreply",
                "Custom CSS": true,
                "usercss": "body { font-size: 14px; }",
                "general": "# Default comment\n/crypto/i;boards:g,biz;stub:no\n",
                "comment": "/spam\\s+link/i\n# ignored line\n\n/good thread/i;highlight:pinned;top:yes",
                "MD5": "abc123==\n",
                "name": "",
                "watchedThreads": {
                    "boards": {
                        "g": {
                            "98765432": {
                                "excerpt": "/g/ - Daily Programming Thread",
                                "isDead": false,
                                "unread": 3,
                                "last": 98765500
                            }
                        }
                    },
                    "lastChecked": 1710000000000
                }
            }
        }"##;

        let imported = parse_4chan_x_json(json).expect("valid 4chan X export");
        assert_eq!(imported.source_format, "4chan-x");
        assert_eq!(imported.source_version.as_deref(), Some("1.14.23.3"));
        assert_eq!(
            imported.favorite_boards,
            Some(vec![
                "a".into(),
                "g".into(),
                "v".into(),
                "vg".into(),
                "diy".into(),
                "lit".into(),
            ])
        );
        assert_eq!(imported.auto_update_secs, Some(15));
        assert_eq!(imported.image_hover, Some(true));
        assert_eq!(imported.inline_quotes, Some(false));
        assert_eq!(imported.catalog_sort.as_deref(), Some("bump"));
        assert_eq!(imported.enable_custom_css, Some(true));
        assert_eq!(
            imported.custom_css.as_deref(),
            Some("body { font-size: 14px; }")
        );
        assert_eq!(imported.filters.len(), 3);
        assert!(imported.filters.contains_key("general"));
        assert!(imported.filters.contains_key("comment"));
        assert!(imported.filters.contains_key("MD5"));
        assert!(!imported.filters.contains_key("name"));
        assert_eq!(imported.filter_rules_count, 4);

        assert_eq!(
            imported.watched_threads,
            vec![ImportedWatchedThread {
                board: "g".into(),
                thread_no: 98_765_432,
                excerpt: "/g/ - Daily Programming Thread".into(),
                dead: false,
                last_seen_no: 98_765_500,
                unread: 3,
                ..ImportedWatchedThread::default()
            }]
        );
        assert!(imported.warnings.is_empty());
    }

    #[test]
    fn parses_real_4chan_xt_export_with_site_nested_watched_threads() {
        let json = r#"{
            "version": "2.15.4.0",
            "date": 1730000000000,
            "Conf": {
                "boardnav": "[ g / a / fit-text(\"Fitness & Health\") / mu-full / 4chan.org/k-replace ]",
                "Interval": "2",
                "Catalog Hover Expand": false,
                "Quote Inline": true,
                "Index Sort": "creation",
                "Theme": "Yotsuba B",
                "Custom CSS": false,
                "usercss": "",
                "subject": "/^\\/dpt\\//i;boards:g;top:yes;highlight:dpt",
                "watchedThreads": {
                    "4chan.org": {
                        "boards": {
                            "g": {
                                "100200": {
                                    "excerpt": "Linux General",
                                    "isDead": false,
                                    "last": 100299
                                }
                            },
                            "a": {
                                "555666": {
                                    "excerpt": "Seasonal Thread",
                                    "isDead": true,
                                    "last": "555700"
                                }
                            }
                        },
                        "lastChecked": 1730000000000
                    }
                }
            }
        }"#;

        let imported = parse_4chan_x_json(json).expect("valid 4chan XT export");
        assert_eq!(imported.source_format, "4chan-xt");
        assert_eq!(imported.source_version.as_deref(), Some("2.15.4.0"));
        assert_eq!(
            imported.favorite_boards,
            Some(vec![
                "g".into(),
                "a".into(),
                "fit".into(),
                "mu".into(),
                "k".into(),
            ])
        );
        assert_eq!(imported.auto_update_secs, Some(5)); // clamped from 2 -> 5
        // "Catalog Hover Expand" is a catalog feature, not Phoenix's image hover.
        assert_eq!(imported.image_hover, None);
        assert_eq!(imported.inline_quotes, Some(true));
        assert_eq!(imported.catalog_sort.as_deref(), Some("newest"));
        assert_eq!(imported.theme.as_deref(), Some("yotsuba-b"));
        assert_eq!(imported.enable_custom_css, Some(false));
        assert_eq!(imported.custom_css, None);
        assert_eq!(imported.filter_rules_count, 1);
        assert_eq!(imported.watched_threads.len(), 2);
        assert!(imported.watched_threads.contains(&ImportedWatchedThread {
            board: "g".into(),
            thread_no: 100_200,
            excerpt: "Linux General".into(),
            dead: false,
            last_seen_no: 100_299,
            ..ImportedWatchedThread::default()
        }));
        assert!(imported.watched_threads.contains(&ImportedWatchedThread {
            board: "a".into(),
            thread_no: 555_666,
            excerpt: "Seasonal Thread".into(),
            dead: true,
            last_seen_no: 555_700,
            ..ImportedWatchedThread::default()
        }));
    }

    #[test]
    fn parses_raw_conf_and_direct_watched_threads_fallback() {
        let json = r#"{
            "boardnav": "g / diy / 3 / s4s",
            "Interval": 999,
            "Style": "TOMORROW",
            "Index Sort": "images",
            "Watched Threads": {
                "diy": {
                    "424242": {
                        "excerpt": "Woodworking thread",
                        "dead": false,
                        "last": 424300
                    }
                }
            },
            "filename": "/\\.gif$/i;boards:g"
        }"#;

        let imported = parse_4chan_x_json(json).expect("raw conf should parse");
        assert_eq!(imported.source_format, "4chan-x");
        assert_eq!(imported.source_version, None);
        assert_eq!(
            imported.favorite_boards,
            Some(vec!["g".into(), "diy".into(), "3".into(), "s4s".into()])
        );
        assert_eq!(imported.auto_update_secs, Some(300)); // clamped from 999 -> 300
        assert_eq!(imported.theme.as_deref(), Some("tomorrow"));
        assert_eq!(imported.catalog_sort.as_deref(), Some("images"));
        assert_eq!(imported.filter_rules_count, 1);
        assert_eq!(imported.watched_threads.len(), 1);
        assert_eq!(imported.watched_threads[0].board, "diy");
        assert_eq!(imported.watched_threads[0].thread_no, 424_242);
    }

    #[test]
    fn parses_boardnav_edge_cases() {
        let nav = r#"
            [ toggle-all ]
            [ current-title ]
            [ external-text("4chan / Home", "https://www.4chan.org/g/catalog") ]
            [ external("Archive", "https://archived.moe") ]
            g-replace
            /g/-title
            a-replace-title
            v-index
            vg-catalog
            fit-text("Fit / Health (Daily)")
            mu-full
            4chan.org/diy-index
            boards.4channel.org/lit
            [ p / k / g / a / 3 / s4s ]
            not-a-valid-modifier
            waytoolongboardslugname12345
        "#;

        let boards = parse_boardnav(nav);
        assert_eq!(
            boards,
            vec![
                "g", "a", "v", "vg", "fit", "mu", "diy", "lit", "p", "k", "3", "s4s"
            ]
        );
    }

    #[test]
    fn parses_4chan_xt_colon_boardnav_syntax() {
        // 4chan XT's default plus its documented example, with `-text:"..."` arguments.
        let nav = "[ toggle-all ]\n[current-index-text:\"Index\"\ncurrent-catalog-text:\"Catalog\"]\n\
                   [external-text:\"FAQ\",\"https://www.4chan.org/faq\"]\n\
                   [current-title] [g-title / a-title / jp-title] [x / wsg / h] \
                   [t-text:\"Piracy - Torrents\"] [v-index-text:\"Video Games Index\"] \
                   [co-mode:\"infinite scrolling\"-sort:\"creation date rev\"] [tv-nt / b-expired]";
        assert_eq!(
            parse_boardnav(nav),
            vec!["g", "a", "jp", "x", "wsg", "h", "t", "v", "co", "tv", "b"]
        );
        // XT's default lists no boards.
        assert!(
            parse_boardnav(
                "[ toggle-all ]\n[current-index-text:\"Index\"\ncurrent-catalog-text:\"Catalog\"\ncurrent-expired-text:\"Expired\"\ncurrent-archive-text:\"Archive\"]\n[external-text:\"FAQ\",\"https://www.4chan.org/faq\"]"
            )
            .is_empty()
        );
    }

    #[test]
    fn parses_phoenix_export_roundtrip() {
        let json = r##"{
            "phoenix_version": "0.1.0",
            "exported_at": 1730000123,
            "settings": {
                "theme": "yotsuba",
                "favorite_boards": ["g", "diy", "mu"],
                "auto_update_secs": 45,
                "image_hover": true,
                "inline_quotes": true,
                "catalog_sort": "replies",
                "show_nsfw_boards": true,
                "use_media_proxy": true,
                "enable_custom_css": true,
                "custom_css": ".post { border-radius: 6px; }"
            },
            "filters": {
                "general": "/noise/i;boards:g",
                "comment": "# header\n/foo/i\n/bar/i;highlight:nice",
                "bogusField": "/ignored/i"
            },
            "watched_threads": [
                {
                    "board": "g",
                    "thread_no": 123456,
                    "subject": "Rust General",
                    "teaser": "Discuss Rust",
                    "last_seen_no": 123499,
                    "dead": false
                }
            ]
        }"##;

        let imported = parse_4chan_x_json(json).expect("phoenix bundle should parse");
        assert_eq!(imported.source_format, "phoenix");
        assert_eq!(imported.source_version.as_deref(), Some("0.1.0"));
        assert_eq!(imported.theme.as_deref(), Some("yotsuba"));
        assert_eq!(
            imported.favorite_boards,
            Some(vec!["g".into(), "diy".into(), "mu".into()])
        );
        assert_eq!(imported.auto_update_secs, Some(45));
        assert_eq!(imported.image_hover, Some(true));
        assert_eq!(imported.inline_quotes, Some(true));
        assert_eq!(imported.catalog_sort.as_deref(), Some("replies"));
        assert_eq!(imported.show_nsfw_boards, Some(true));
        assert_eq!(imported.use_media_proxy, Some(true));
        assert_eq!(imported.enable_custom_css, Some(true));
        assert_eq!(
            imported.custom_css.as_deref(),
            Some(".post { border-radius: 6px; }")
        );
        assert_eq!(imported.filters.len(), 2);
        assert_eq!(imported.filter_rules_count, 3);
        assert_eq!(imported.warnings.len(), 1);
        assert_eq!(
            imported.watched_threads,
            vec![ImportedWatchedThread {
                board: "g".into(),
                thread_no: 123_456,
                excerpt: "Rust General".into(),
                dead: false,
                last_seen_no: 123_499,
                ..ImportedWatchedThread::default()
            }]
        );
    }

    #[test]
    fn parses_filter_rules_and_evaluates_engine() {
        let text = "\
# Comment line
   
/pattern/i;boards:g,a;exclude:b;op:only;stub:no;highlight:myclass;top:yes
/https?:\\/\\/spam\\.example/i;boards:g;stub:no
/reply-only/i;op:no
";
        let rules = parse_filter_rules("comment", text);
        assert_eq!(rules.len(), 3);

        let r0 = &rules[0];
        assert_eq!(r0.field, "comment");
        assert_eq!(r0.pattern, "pattern");
        assert_eq!(r0.flags, "i");
        assert_eq!(r0.boards, vec!["g", "a"]);
        assert_eq!(r0.exclude, vec!["b"]);
        assert_eq!(r0.op, OpScope::Only);
        assert_eq!(r0.stub, Some(false));
        assert_eq!(r0.highlight.as_deref(), Some("myclass"));
        assert!(r0.top);
        assert!(!r0.hide);
        assert!(r0.is_valid_regex());

        let r1 = &rules[1];
        assert_eq!(r1.pattern, r"https?://spam\.example");
        assert!(r1.hide);
        assert_eq!(r1.stub, Some(false));
        assert!(!r1.show_stub());

        let r2 = &rules[2];
        assert_eq!(r2.op, OpScope::No);
        assert!(r2.hide);
        assert!(r2.show_stub());

        let mut map = BTreeMap::new();
        map.insert("comment".to_string(), text.to_string());
        map.insert("general".to_string(), "/rust/i;boards:g;highlight".into());
        assert_eq!(count_active_rules(&map), 4);

        let engine = FilterEngine::from_map(&map);
        assert_eq!(engine.len(), 4);

        let op_action = engine.evaluate(&PostFields {
            board: "g",
            is_op: true,
            subject: Some("Learning Rust"),
            comment: Some("Matching PATTERN here"),
            ..PostFields::default()
        });
        assert!(!op_action.hide);
        assert!(op_action.top);
        assert!(op_action.highlight.is_some());
        assert_eq!(op_action.matched_rules, 2);

        let spam_action = engine.evaluate(&PostFields {
            board: "g",
            is_op: false,
            comment: Some("check https://spam.example now"),
            ..PostFields::default()
        });
        assert!(spam_action.hide);
        assert!(!spam_action.stub);
    }

    #[test]
    fn rejects_invalid_or_unrecognized_json() {
        assert!(matches!(
            parse_4chan_x_json("   "),
            Err(ImportError::EmptyInput)
        ));
        assert!(matches!(
            parse_4chan_x_json("{not valid json"),
            Err(ImportError::InvalidJson(_))
        ));
        assert!(matches!(
            parse_4chan_x_json("[1, 2, 3]"),
            Err(ImportError::ExpectedObject)
        ));
        assert!(matches!(
            parse_4chan_x_json(r#"{"unrelated": 42}"#),
            Err(ImportError::UnrecognizedFormat)
        ));
    }

    #[test]
    fn warns_on_unsupported_theme_and_sort_without_failing() {
        let json = r#"{
            "Conf": {
                "Theme": "Photon",
                "Index Sort": "mystery",
                "Interval": "abc"
            }
        }"#;
        let imported = parse_4chan_x_json(json).expect("should succeed with warnings");
        assert_eq!(imported.theme, None);
        assert_eq!(imported.catalog_sort, None);
        assert_eq!(imported.auto_update_secs, None);
        assert_eq!(imported.warnings.len(), 3);
    }
}
