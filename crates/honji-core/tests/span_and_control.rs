use honji_core::control::{
    ControlTimeline, DirectiveKind, RuleDisableState, extract_html_block_directives,
    parse_html_comment_directive, parse_obsidian_comment_directive,
};
use honji_core::model::ByteSpan;
use honji_core::span::{LineIndex, Utf16Range};

#[test]
fn line_index_standard_fixture() {
    let text = "\u{FEFF}A𠀀😀\r\n𠀀改ざん";
    let idx = LineIndex::new(text);

    // `改ざん` starts after `\uFEFF` (3) + `A` (1) + `𠀀` (4) + `😀` (4) + `\r\n` (2) + `𠀀` (4) = 18.
    let start = text.find("改ざん").unwrap();
    let end = start + "改ざん".len();
    assert_eq!((start, end), (18, 27));

    assert_eq!(idx.char_pos(start), (2, 2));
    assert_eq!(idx.utf16_pos(start), (1, 2));
    assert_eq!(idx.utf16_pos(end), (1, 5));
    assert_eq!(
        idx.utf16_range(ByteSpan::new(start, end)),
        Utf16Range {
            start_offset: 10,
            end_offset: 13,
            start_line: 1,
            start_column: 2,
            end_line: 1,
            end_column: 5,
        }
    );

    let utf16: Vec<u16> = text.encode_utf16().collect();
    assert_eq!(String::from_utf16(&utf16[10..13]).unwrap(), "改ざん");

    assert_eq!(idx.utf16_offset_to_byte(10), Some(18));
    assert_eq!(idx.utf16_offset_to_byte(13), Some(27));
    // Surrogate interior offsets return None.
    assert_eq!(idx.utf16_offset_to_byte(9), None);
    assert_eq!(idx.utf16_offset_to_byte(14), None);

    assert_eq!(idx.utf16_pos_to_byte(1, 2), 18);
    assert_eq!(idx.utf16_pos_to_byte(1, 5), 27);
    // Inside surrogate pair snaps to character start.
    assert_eq!(idx.utf16_pos_to_byte(1, 1), 14);
    // Out-of-bounds line clamps to EOF.
    assert_eq!(idx.utf16_pos_to_byte(99, 0), text.len());
}

#[test]
fn line_index_handles_all_newline_styles_and_long_lines() {
    let text = "a\r\nb\nc\rd\n";
    let idx = LineIndex::new(text);
    assert_eq!(idx.line_count(), 5);
    assert_eq!(idx.char_pos(0), (1, 1));
    assert_eq!(idx.char_pos(3), (2, 1));
    assert_eq!(idx.char_pos(5), (3, 1));
    assert_eq!(idx.char_pos(7), (4, 1));
    assert_eq!(idx.char_pos(9), (5, 1));

    let empty = LineIndex::new("");
    assert_eq!(empty.line_count(), 1);
    assert_eq!(empty.char_pos(0), (1, 1));
    assert_eq!(empty.utf16_offset_to_byte(0), Some(0));
    assert_eq!(empty.utf16_offset_to_byte(1), None);

    // 50KB single line with non-BMP chars at start and end.
    let mut long_line = String::from("𠀀");
    long_line.push_str(&"あ".repeat(16_000));
    long_line.push('😀');
    let long_idx = LineIndex::new(&long_line);
    let emoji_byte = long_line.len() - '😀'.len_utf8();
    let (line, col) = long_idx.utf16_pos(emoji_byte);
    assert_eq!(line, 0);
    assert_eq!(col, 2 + 16_000);
    assert_eq!(long_idx.utf16_pos_to_byte(0, col), emoji_byte);
    assert_eq!(long_idx.utf16_offset_to_byte(col), Some(emoji_byte));
}

#[test]
fn control_directives_and_timeline() {
    assert!(parse_html_comment_directive("<!-- honji-disable", ByteSpan::new(0, 18)).is_none());
    assert!(
        parse_html_comment_directive("<!-- honji-disable-foo -->", ByteSpan::new(0, 26)).is_none()
    );

    let d1 = parse_html_comment_directive(
        "<!-- honji-disable-next-line kison, henshu -->",
        ByteSpan::new(0, 46),
    )
    .unwrap();
    assert_eq!(d1.kind, DirectiveKind::DisableNextLine);
    assert_eq!(d1.rules, vec!["kison", "henshu"]);

    let d2 = parse_obsidian_comment_directive("%% honji-disable %%", ByteSpan::new(0, 19)).unwrap();
    assert_eq!(d2.kind, DirectiveKind::Disable);
    assert!(d2.rules.is_empty());

    // Attribute containing fake comment must not fire.
    let mut dirs = Vec::new();
    let html = r#"<div title="<!-- honji-disable -->">text</div><!-- honji-disable kison -->"#;
    extract_html_block_directives(html, 0, &mut dirs);
    assert_eq!(dirs.len(), 1);
    assert_eq!(dirs[0].rules, vec!["kison"]);

    // Timeline with nesting and next-line across empty line.
    let doc = "<!-- honji-disable -->\na\n<!-- honji-disable -->\nb\n<!-- honji-enable -->\nc\n<!-- honji-enable -->\n<!-- honji-enable -->\nd\n<!-- honji-disable-next-line kison -->\n\ne\n";
    let line_idx = LineIndex::new(doc);
    let mut timeline_dirs = Vec::new();
    let mut pos = 0usize;
    while let Some(rel) = doc[pos..].find("<!--") {
        let s = pos + rel;
        let e = s + doc[s..].find("-->").unwrap() + 3;
        if let Some(d) = parse_html_comment_directive(&doc[s..e], ByteSpan::new(s, e)) {
            timeline_dirs.push(d);
        }
        pos = e;
    }
    let tl = ControlTimeline::build(doc.len(), timeline_dirs, &line_idx);

    let state_at = |needle: &str| {
        let off = doc.find(needle).unwrap();
        tl.segments()
            .iter()
            .find(|seg| seg.span.start <= off && off < seg.span.end)
            .unwrap()
            .state
            .clone()
    };

    assert_eq!(state_at("\na\n"), RuleDisableState::All);
    assert_eq!(state_at("\nb\n"), RuleDisableState::All);
    // Still depth 1 after first enable.
    assert_eq!(state_at("\nc\n"), RuleDisableState::All);
    // Depth 0 after second enable (extra enable does not underflow).
    assert_eq!(state_at("\nd\n"), RuleDisableState::None);
    // disable-next-line hit empty line after comment, so `e` is NOT disabled.
    assert_eq!(state_at("\ne\n"), RuleDisableState::None);
}

#[test]
fn line_index_clamps_crlf_interior_columns_to_line_content_end() {
    let idx = LineIndex::new("a\r\nb");
    // Byte 2 is between `\r` and `\n`; absolute UTF-16 offset 2 is valid,
    // while line/column clamps to line 0's content end (col 1) and round-trips.
    assert_eq!(idx.utf16_offset_to_byte(2), Some(2));
    assert_eq!(idx.utf16_pos(2), (0, 1));
    assert_eq!(idx.char_pos(2), (1, 2));
    assert_eq!(idx.utf16_pos_to_byte(0, 1), 1);
    assert_eq!(idx.utf16_pos_to_byte(0, 2), 1);

    let range = idx.utf16_range(ByteSpan::new(2, 4));
    assert_eq!(range.start_offset, 2);
    assert_eq!(range.end_offset, 4);
    assert_eq!((range.start_line, range.start_column), (0, 1));
    assert_eq!((range.end_line, range.end_column), (1, 1));
}

#[test]
fn html_block_directives_ignore_script_style_pre_textarea_and_ruby_rt() {
    let mut dirs = Vec::new();
    let html = concat!(
        "<script><!-- honji-enable --></script>",
        "<style><!-- honji-enable --></style>",
        "<textarea><!-- honji-enable --></textarea>",
        "<ruby>漢<rt><!-- honji-enable --></ruby>",
        "<!-- honji-disable kaizan -->",
    );
    extract_html_block_directives(html, 0, &mut dirs);
    assert_eq!(dirs.len(), 1);
    assert_eq!(dirs[0].kind, DirectiveKind::Disable);
    assert_eq!(dirs[0].rules, vec!["kaizan"]);
}

#[test]
fn utf16_fixture_spans_match_line_index() {
    let manifest_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let fixture_path = manifest_dir
        .join("../../fixtures/conformance/utf16_surrogate_crlf_bom.json");
    let raw = std::fs::read_to_string(fixture_path).expect("read utf16 conformance fixture");
    let fixture: serde_json::Value = serde_json::from_str(&raw).unwrap();

    for case in fixture["cases"].as_array().unwrap() {
        let Some(input) = case["input"].as_str() else {
            continue;
        };
        let idx = LineIndex::new(input);
        for diag in case["expected_diagnostics"].as_array().unwrap() {
            let b_start = diag["span"]["start"].as_u64().unwrap() as usize;
            let b_end = diag["span"]["end"].as_u64().unwrap() as usize;
            let u_start = diag["utf16_span"]["start"].as_u64().unwrap() as usize;
            let u_end = diag["utf16_span"]["end"].as_u64().unwrap() as usize;
            let range = idx.utf16_range(ByteSpan::new(b_start, b_end));
            assert_eq!(
                (range.start_offset, range.end_offset),
                (u_start, u_end),
                "case {}",
                case["id"]
            );
            assert_eq!(idx.utf16_offset_to_byte(u_start), Some(b_start));
            assert_eq!(idx.utf16_offset_to_byte(u_end), Some(b_end));
        }
    }
}
