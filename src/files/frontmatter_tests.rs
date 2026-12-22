use super::*;

#[test]
fn roundtrip_preserves_control_chars() {
    // Trailing \r/\t and embedded \n must survive serialize→parse;
    // they force quoting + escaping.
    let mut fm = Frontmatter::new();
    fm.insert("cr", FmValue::String("a\0b\r".to_string()));
    fm.insert("nl", FmValue::String("line1\nline2".to_string()));
    fm.insert("tab", FmValue::String("x\ty".to_string()));

    let s = serialize(&fm);
    let fm2 = parse(&s).expect("serialized output must reparse");
    assert_eq!(fm2.entries, fm.entries, "serialize→parse diverged:\n{s}");
}

#[test]
fn serialize_is_idempotent() {
    let mut fm = Frontmatter::new();
    fm.insert("f", FmValue::Float(1.0));
    fm.insert("s", FmValue::String("true".to_string()));
    fm.insert(
        "arr",
        FmValue::Array(vec!["a,b".to_string(), "c".to_string()]),
    );

    let s1 = serialize(&fm);
    let s2 = serialize(&parse(&s1).unwrap());
    assert_eq!(s1, s2);
}

#[test]
fn whole_float_serializes_with_decimal_point() {
    // `1.0` must not serialize as `1` — that would reparse as Int.
    let mut fm = Frontmatter::new();
    fm.insert("v", FmValue::Float(1.0));
    let s = serialize(&fm);
    assert!(s.contains("1.0"), "got {s:?}");
    match &parse(&s).unwrap().entries[0].1 {
        FmValue::Float(f) => assert_eq!(*f, 1.0),
        other => panic!("expected Float, got {other:?}"),
    }
}

/// A value containing control chars beyond \n\r\t must not be emitted
/// raw: YAML forbids them even inside double-quoted scalars, so real
/// parsers (PyYAML, ruamel) reject the file — the canonical format
/// becomes unreadable to anything but our own parser. Teeth: before
/// the fix the raw byte was emitted inside the quotes.
#[test]
fn control_chars_are_hex_escaped_and_roundtrip() {
    let mut fm = Frontmatter::new();
    let nasty = "vertical\u{b}tab\u{c}feed\u{1f}unit\u{7f}del";
    fm.insert("title", FmValue::String(nasty.to_string()));
    let s = serialize(&fm);
    assert!(
        !s.chars().any(|c| c.is_control() && c != '\n'),
        "raw control char leaked into serialized output: {s:?}"
    );
    assert!(s.contains("\\x0b"), "expected hex escape: {s:?}");

    let fm2 = parse(&s).expect("serialized output must reparse");
    assert_eq!(
        fm2.get("title"),
        Some(&FmValue::String(nasty.to_string())),
        "control chars must round-trip byte-exact"
    );
}

/// YAML 1.1 boolean words read back as booleans in real parsers when
/// emitted unquoted — `status: yes` becomes True in PyYAML, not the
/// string "yes". Teeth: needs_quotes previously covered only
/// true/false/null/~.
#[test]
fn yaml_boolean_words_are_always_quoted() {
    for word in [
        "yes", "no", "on", "off", "Yes", "NO", "On", "oFF", "TRUE", "False", "y", "n",
    ] {
        let mut fm = Frontmatter::new();
        fm.insert("v", FmValue::String(word.to_string()));
        let s = serialize(&fm);
        assert!(
            s.contains(&format!("\"{word}\"")),
            "{word} must be quoted in output: {s:?}"
        );
        let fm2 = parse(&s).expect("reparse");
        assert_eq!(
            fm2.get("v"),
            Some(&FmValue::String(word.to_string())),
            "{word} must round-trip as a string"
        );
    }
}

/// Emission shapes PyYAML scan-errors or type-corrupts on: empty
/// strings (parse as null), leading '-' (block-sequence indicator),
/// leading '%' (directive indicator). All three must emit quoted.
#[test]
fn serialize_quotes_yaml_hostile_shapes() {
    for (input, needle) in [
        ("", "title: \"\""),
        ("- watch out", "title: \"- watch out\""),
        ("-", "title: \"-\""),
        ("%bad", "title: \"%bad\""),
    ] {
        let mut fm = Frontmatter::default();
        fm.insert("title", FmValue::String(input.to_string()));
        let out = serialize(&fm);
        assert!(
            out.contains(needle),
            "input {input:?} must emit {needle:?}, got: {out}"
        );
        // And the round-trip preserves the exact string.
        let parsed = parse(&out).unwrap();
        let back = parsed.get("title").and_then(|v| match v {
            FmValue::String(s) => Some(s.clone()),
            _ => None,
        });
        assert_eq!(back.as_deref(), Some(input), "round-trip for {input:?}");
    }
}

#[test]
fn single_quoted_scalars_decode_doubling_not_backslash() {
    // YAML single-quote style has exactly one escape: '' means a
    // literal quote. Backslash is NOT special there — it's a literal
    // backslash. Treating it like double-quote style corrupts both.
    for (input, expected) in [
        ("note: 'it''s fine'", "it's fine"),
        ("note: 'back\\slash'", "back\\slash"),
        ("note: 'plain'", "plain"),
    ] {
        let fm = parse(input).expect("single-quoted scalar must parse");
        let val = fm.entries.iter().find(|(k, _)| k == "note").map(|(_, v)| v);
        assert_eq!(
            val,
            Some(&FmValue::String(expected.to_string())),
            "input {input:?} misparsed"
        );
    }
}

#[test]
fn double_quoted_scalars_keep_backslash_escapes() {
    let fm = parse("note: \"tab\\there\"").expect("double-quoted must parse");
    let val = fm.entries.iter().find(|(k, _)| k == "note").map(|(_, v)| v);
    assert_eq!(val, Some(&FmValue::String("tab\there".to_string())));
}

#[test]
fn hostile_keys_round_trip() {
    // Keys carrying colons, leading dashes, or quotes corrupt the
    // entry stream when emitted bare — the emitter must quote them
    // and the parser must find the real separator colon.
    let mut fm = Frontmatter::new();
    fm.insert("weird: key", FmValue::String("v1".to_string()));
    fm.insert("-dash", FmValue::Int(3));
    fm.insert("plain", FmValue::String("v2".to_string()));

    let s = serialize(&fm);
    let fm2 = parse(&s).expect("hostile keys must reparse");
    assert_eq!(fm2.entries, fm.entries, "key round-trip diverged:\n{s}");
}

#[test]
fn plain_keys_stay_bare() {
    let mut fm = Frontmatter::new();
    fm.insert("status", FmValue::String("active".to_string()));
    let s = serialize(&fm);
    assert!(s.contains("status: active"), "plain key got quoted: {s}");
}
