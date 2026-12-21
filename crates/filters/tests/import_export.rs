//! Import / export tests against synthetic 4chan XT and 4chan X (ccd0) export files.
//!
//! The fixtures mirror the structure of real exports (`{"version", "date", "Conf"}`, ~90 Conf
//! keys of every kind, a key pair that differs only by case) with made-up values.

use std::collections::BTreeSet;

use filters::{
    FilterEngine, ImportError, ImportedWatchedThread, PostFields, XtExportInput,
    build_4chan_xt_export, parse_4chan_x_json, parse_filter_rules,
};
use serde_json::Value;

const XT_FIXTURE: &str = include_str!("fixtures/4chan-xt-export.json");
const CCD0_FIXTURE: &str = include_str!("fixtures/4chan-x-ccd0-export.json");

fn conf_of(doc: &Value) -> &serde_json::Map<String, Value> {
    doc["Conf"].as_object().expect("Conf object")
}

#[test]
fn imports_4chan_xt_export() {
    let imported = parse_4chan_x_json(XT_FIXTURE).expect("XT export imports");
    assert_eq!(imported.source_format, "4chan-xt");
    assert_eq!(imported.source_version.as_deref(), Some("2.24.3"));

    // Filters: every active (non-#) line, per field.
    assert_eq!(imported.filter_rules_count, 15);
    let per_field: Vec<(&str, usize)> = imported
        .filters_by_field
        .iter()
        .map(|(k, v)| (k.as_str(), *v))
        .collect();
    assert_eq!(
        per_field,
        vec![
            ("MD5", 3),
            ("comment", 4),
            ("filename", 2),
            ("flag", 1),
            ("name", 2),
            ("subject", 1),
            ("tripcode", 1),
            ("uniqueID", 1),
        ]
    );
    assert!(!imported.filters.contains_key("postID")); // only commented-out defaults

    // Toggles, interval (stored as a string by XT) and user CSS.
    assert_eq!(imported.image_hover, Some(false));
    assert_eq!(imported.inline_quotes, Some(false));
    assert_eq!(imported.auto_update_secs, Some(10));
    assert_eq!(imported.enable_custom_css, Some(true));
    assert!(
        imported
            .custom_css
            .as_deref()
            .unwrap()
            .contains(".postContainer")
    );
    // XT has no theme setting; per-board "Index Sort" object is kept, not applied.
    assert_eq!(imported.theme, None);
    assert_eq!(imported.catalog_sort, None);
    // Default boardnav lists no boards: Phoenix favorites are kept, with a note.
    assert_eq!(imported.favorite_boards, None);
    assert_eq!(imported.warnings.len(), 1);
    assert!(imported.warnings[0].contains("boardnav"));

    // Watched threads, with lastReadPosts raising the last read post.
    assert_eq!(imported.watched_threads.len(), 3);
    let show = imported
        .watched_threads
        .iter()
        .find(|t| t.thread_no == 2_000_001)
        .unwrap();
    assert_eq!(
        show,
        &ImportedWatchedThread {
            board: "tv".into(),
            thread_no: 2_000_001,
            excerpt: "/tv/ - Sample show general".into(),
            dead: false,
            archived: false,
            last_seen_no: 2_000_050,
            total_replies: 310,
            unread: 4,
        }
    );
    let old = imported
        .watched_threads
        .iter()
        .find(|t| t.thread_no == 2_000_100)
        .unwrap();
    assert!(old.dead && old.archived);
    assert_eq!(imported.read_positions.len(), 3);

    // Every Conf key is accounted for.
    let report = &imported.key_report;
    assert_eq!(report.total, 87);
    assert_eq!(report.applied.len(), 15);
    assert!(report.skipped.is_empty());
    assert_eq!(report.stored_only.len(), 72);
    assert!(report.stored_only.iter().any(|k| k == "Open QR"));
    assert!(report.stored_only.iter().any(|k| k == "hiddenThreads"));
    assert!(report.stored_only.iter().any(|k| k == "boardnav"));

    // The whole Conf is preserved, including keys that differ only by case.
    let preserved = imported.preserved.as_ref().expect("preserved document");
    let conf = conf_of(preserved);
    assert_eq!(conf.len(), 87);
    assert_eq!(conf["Fit width"], Value::Bool(true));
    assert_eq!(conf["Fit Width"], Value::Bool(false));
    assert_eq!(preserved["version"], "2.24.3");
}

#[test]
fn md5_filters_with_slashes_match_exactly() {
    let imported = parse_4chan_x_json(XT_FIXTURE).unwrap();
    let rules = parse_filter_rules("MD5", &imported.filters["MD5"]);
    assert_eq!(rules.len(), 3);
    assert_eq!(rules[2].boards, vec!["b"]);

    let engine = FilterEngine::from_map(&imported.filters);
    let hit = engine.evaluate(&PostFields {
        board: "g",
        md5: Some("abc/DEF+ghi/JKLmnoPQ12=="),
        ..PostFields::default()
    });
    assert!(hit.hide);
    // String filters are exact: a substring or a different board does not match.
    let partial = engine.evaluate(&PostFields {
        board: "g",
        md5: Some("abc"),
        ..PostFields::default()
    });
    assert!(!partial.hide);
    let other_board = engine.evaluate(&PostFields {
        board: "g",
        md5: Some("zz+/zz/zz+/zz/zz+/zz12=="),
        ..PostFields::default()
    });
    assert!(!other_board.hide);
}

#[test]
fn imports_original_4chan_x_export() {
    let imported = parse_4chan_x_json(CCD0_FIXTURE).expect("4chan X export imports");
    assert_eq!(imported.source_format, "4chan-x");
    assert_eq!(imported.source_version.as_deref(), Some("1.14.21.2"));
    assert_eq!(
        imported.favorite_boards,
        Some(vec!["g".into(), "a".into(), "diy".into(), "lit".into()])
    );
    assert_eq!(imported.catalog_sort.as_deref(), Some("bump"));
    assert_eq!(imported.auto_update_secs, Some(30));
    assert_eq!(imported.inline_quotes, Some(true));
    assert_eq!(imported.filter_rules_count, 3);
    assert_eq!(imported.watched_threads.len(), 1);
    assert_eq!(imported.watched_threads[0].unread, 2);
    assert!(imported.warnings.is_empty());
}

#[test]
fn imports_old_export_with_quoted_version_and_encoded_values() {
    let json = r#"{"version": "\"1.11.0\"", "date": 1, "Conf": {
        "Interval": "\"15\"", "comment": "\"/sample/i\\n/other/\""
    }}"#;
    let imported = parse_4chan_x_json(json).expect("old export imports");
    assert_eq!(imported.source_version.as_deref(), Some("1.11.0"));
    assert_eq!(imported.auto_update_secs, Some(15));
    assert_eq!(imported.filter_rules_count, 2);
}

#[test]
fn rejects_malformed_input_with_plain_messages() {
    let truncated = &XT_FIXTURE[..XT_FIXTURE.len() / 2];
    let err = parse_4chan_x_json(truncated).unwrap_err();
    assert!(matches!(err, ImportError::InvalidJson(_)));
    assert!(err.to_string().contains("not valid JSON"));

    let err = parse_4chan_x_json(r#"{"hello": "world"}"#).unwrap_err();
    assert!(matches!(err, ImportError::UnrecognizedFormat));
    assert!(
        err.to_string()
            .contains("not a 4chan X / 4chan XT settings export")
    );

    assert!(matches!(
        parse_4chan_x_json("[]"),
        Err(ImportError::ExpectedObject)
    ));
    assert!(matches!(
        parse_4chan_x_json("\u{feff}  "),
        Err(ImportError::EmptyInput)
    ));
    // A UTF-8 byte order mark in front of a valid export is fine.
    assert!(parse_4chan_x_json(&format!("\u{feff}{XT_FIXTURE}")).is_ok());
}

#[test]
fn xt_export_round_trips() {
    let first = parse_4chan_x_json(XT_FIXTURE).unwrap();
    let favorites = vec!["g".to_string(), "tv".to_string()];
    let exported = build_4chan_xt_export(&XtExportInput {
        preserved: first.preserved.as_ref(),
        favorite_boards: &favorites,
        auto_update_secs: first.auto_update_secs.unwrap(),
        image_hover: first.image_hover.unwrap(),
        inline_quotes: first.inline_quotes.unwrap(),
        enable_custom_css: first.enable_custom_css.unwrap(),
        custom_css: first.custom_css.as_deref().unwrap(),
        filters: &first.filters,
        watched_threads: &first.watched_threads,
        date_ms: 1_800_000_000_000,
    });

    let original: Value = serde_json::from_str(XT_FIXTURE).unwrap();
    let orig_conf = conf_of(&original);
    let out_conf = conf_of(&exported);
    let orig_keys: BTreeSet<&String> = orig_conf.keys().collect();
    let out_keys: BTreeSet<&String> = out_conf.keys().collect();
    assert_eq!(orig_keys, out_keys, "no Conf key lost or added");
    for key in [
        "Open QR",
        "hiddenThreads",
        "Fit width",
        "Fit Width",
        "boardnav",
        "Index Sort",
    ] {
        assert_eq!(orig_conf[key], out_conf[key], "{key} kept verbatim");
    }
    assert_eq!(out_conf["Interval"], "10"); // XT's string type is kept
    assert_eq!(exported["version"], "2.24.3");

    // Watched thread entries keep XT-only fields (page, modified, quotingYou).
    let entry = &out_conf["watchedThreads"]["4chan.org"]["boards"]["tv"]["2000001"];
    assert_eq!(entry["page"], 3);
    assert_eq!(entry["last"], 2_000_050);

    let second = parse_4chan_x_json(&serde_json::to_string(&exported).unwrap()).unwrap();
    assert_eq!(second.filters, first.filters);
    assert_eq!(second.filter_rules_count, first.filter_rules_count);
    assert_eq!(second.watched_threads.len(), first.watched_threads.len());
    assert_eq!(second.custom_css, first.custom_css);
    assert_eq!(second.key_report.total, first.key_report.total);
}

#[test]
fn xt_export_without_previous_import_is_importable() {
    let filters = [("comment".to_string(), "/x/i".to_string())]
        .into_iter()
        .collect();
    let boards = vec!["g".to_string(), "diy".to_string()];
    let exported = build_4chan_xt_export(&XtExportInput {
        preserved: None,
        favorite_boards: &boards,
        auto_update_secs: 30,
        image_hover: true,
        inline_quotes: true,
        enable_custom_css: false,
        custom_css: "",
        filters: &filters,
        watched_threads: &[],
        date_ms: 1,
    });
    let back = parse_4chan_x_json(&exported.to_string()).unwrap();
    assert_eq!(back.source_format, "4chan-xt");
    assert_eq!(back.favorite_boards, Some(boards));
    assert_eq!(back.filter_rules_count, 1);
}
