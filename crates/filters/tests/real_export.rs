//! Optional check against a real 4chan X / XT export on the developer's machine.
//! Set `PHOENIX_REAL_EXPORT=<path>` to run it; otherwise it is a no-op.

#[test]
fn real_export_imports_when_provided() {
    let Ok(path) = std::env::var("PHOENIX_REAL_EXPORT") else {
        return;
    };
    let raw = std::fs::read_to_string(&path).expect("read export file");
    let imported = filters::parse_4chan_x_json(&raw).expect("real export should import");
    let r = &imported.key_report;
    eprintln!(
        "conf_keys={} applied={} stored_only={} skipped={} per_field={:?} read_positions={}",
        r.total,
        r.applied.len(),
        r.stored_only.len(),
        r.skipped.len(),
        imported.filters_by_field,
        imported.read_positions.len(),
    );
    assert_eq!(
        r.total,
        r.applied.len() + r.stored_only.len() + r.skipped.len()
    );
    eprintln!(
        "format={} version={:?} theme={:?} boards={:?} filters_fields={} rules={} watched={} applied={} warnings={:?}",
        imported.source_format,
        imported.source_version,
        imported.theme,
        imported.favorite_boards.as_ref().map(Vec::len),
        imported.filters.len(),
        imported.filter_rules_count,
        imported.watched_threads.len(),
        imported.applied_keys.len(),
        imported.warnings,
    );

    // Native XT engine: how many rules need the fancy-regex fallback, and which lines still fail.
    let engine = filters::XtFilterEngine::new(&imported.filters);
    let mut candidate_lines = 0;
    let mut failed = Vec::new();
    for (field, raw) in &imported.filters {
        for line in raw.lines() {
            let t = line.trim();
            if t.is_empty() || t.starts_with('#') || !t.contains('/') {
                continue;
            }
            candidate_lines += 1;
            if filters::parse_xt_rule(field, line).is_none() {
                failed.push(format!("{field}: {t}"));
            }
        }
    }
    eprintln!(
        "xt_engine rules={} fallback_regex={} candidate_lines={} still_failing={}",
        engine.rule_count(),
        engine.fallback_rule_count(),
        candidate_lines,
        failed.len(),
    );
    for f in &failed {
        eprintln!("  failing: {f}");
    }
}

/// Optional check of stored filters (`{"field": "rules", ...}` JSON, e.g. dumped from the DB).
/// Set `PHOENIX_FILTERS_JSON=<path>` to run it; otherwise it is a no-op.
#[test]
fn stored_filters_compile_in_the_native_engine_when_provided() {
    let Ok(path) = std::env::var("PHOENIX_FILTERS_JSON") else {
        return;
    };
    let raw = std::fs::read_to_string(&path).expect("read filters json");
    let map: std::collections::BTreeMap<String, String> =
        serde_json::from_str(&raw).expect("field -> rules map");
    let engine = filters::XtFilterEngine::new(&map);
    let failing: Vec<String> = map
        .iter()
        .flat_map(|(field, rules)| rules.lines().map(move |l| (field, l.trim())))
        .filter(|(_, l)| !l.is_empty() && !l.starts_with('#') && l.contains('/'))
        .filter(|(f, l)| filters::parse_xt_rule(f, l).is_none())
        .map(|(f, l)| format!("{f}: {l}"))
        .collect();
    eprintln!(
        "stored rules={} fallback_regex={} still_failing={}",
        engine.rule_count(),
        engine.fallback_rule_count(),
        failing.len()
    );
    for f in &failing {
        eprintln!("  failing: {f}");
    }
}
