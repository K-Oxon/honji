use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd};

use crate::control::{
    ControlDirective, ControlTimeline, RuleDisableState, extract_html_block_directives,
    parse_html_comment_directive, parse_obsidian_comment_directive,
};
use crate::model::{ByteSpan, CheckOptions, Config, FormatMode, MarkdownFlavor, QuotePolicy};
use crate::span::LineIndex;

/// Contiguous, editable region of the original input text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditableSpan {
    pub span: ByteSpan,
    pub allow_autofix: bool,
    pub disabled: RuleDisableState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FrameKind {
    CodeBlock,
    HtmlBlock { start: usize },
    MetadataBlock,
    Heading,
    BlockQuote { just_started: bool },
    Link { allowed: bool },
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RawSpan {
    span: ByteSpan,
    allow_autofix: bool,
}

/// Extracts ordered, non-overlapping `EditableSpan` intervals from `text`
/// according to `config`, `options`, and inline control comments.
#[must_use]
pub fn extract_editable_spans(
    text: &str,
    config: &Config,
    options: &CheckOptions,
    line_index: &LineIndex,
) -> Vec<EditableSpan> {
    if text.is_empty() {
        return Vec::new();
    }

    if options.format == FormatMode::Plain {
        let start = if text.starts_with('\u{FEFF}') { 3 } else { 0 };
        if start >= text.len() {
            return Vec::new();
        }
        let raw = vec![RawSpan {
            span: ByteSpan::new(start, text.len()),
            allow_autofix: true,
        }];
        let mut excludes = normalize_exclude_ranges(text, &options.exclude_ranges);
        sort_and_merge_spans(&mut excludes);
        let subtracted = subtract_exclusions(&raw, &excludes);
        return subtracted
            .into_iter()
            .map(|r| EditableSpan {
                span: r.span,
                allow_autofix: r.allow_autofix,
                disabled: RuleDisableState::None,
            })
            .collect();
    }

    extract_markdown_spans(text, config, options, line_index)
}

fn extract_markdown_spans(
    text: &str,
    config: &Config,
    options: &CheckOptions,
    line_index: &LineIndex,
) -> Vec<EditableSpan> {
    let bom_offset = if text.starts_with('\u{FEFF}') { 3 } else { 0 };
    if bom_offset >= text.len() {
        return Vec::new();
    }

    let frontmatter_len = detect_closed_frontmatter(&text[bom_offset..]);
    let body_start = bom_offset + frontmatter_len;
    if body_start >= text.len() {
        return Vec::new();
    }

    let body = &text[body_start..];
    let mut md_opts = Options::ENABLE_MATH
        | Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS;
    if matches!(
        options.flavor,
        MarkdownFlavor::Gfm | MarkdownFlavor::Obsidian
    ) {
        md_opts.insert(Options::ENABLE_GFM);
    }
    if options.flavor == MarkdownFlavor::Obsidian {
        md_opts.insert(Options::ENABLE_WIKILINKS);
    }

    let heading_autofix = options
        .allow_heading_autofix
        .or(config.heading_autofix)
        .unwrap_or(options.flavor != MarkdownFlavor::Obsidian);

    let mut stack: Vec<FrameKind> = Vec::new();
    let mut raw_spans: Vec<RawSpan> = Vec::new();
    let mut directives: Vec<ControlDirective> = Vec::new();
    let mut excludes: Vec<ByteSpan> = normalize_exclude_ranges(text, &options.exclude_ranges);
    let mut obsidian_protected: Vec<ByteSpan> = Vec::new();
    let mut inline_html_skip_depth = 0usize;

    for (event, range) in Parser::new_ext(body, md_opts).into_offset_iter() {
        let abs_start = body_start + range.start;
        let abs_end = body_start + range.end;
        let abs_span = ByteSpan::new(abs_start, abs_end);

        match event {
            Event::Start(tag) => {
                let frame = match tag {
                    Tag::CodeBlock(_) => {
                        obsidian_protected.push(abs_span);
                        FrameKind::CodeBlock
                    }
                    Tag::HtmlBlock => {
                        obsidian_protected.push(abs_span);
                        FrameKind::HtmlBlock { start: abs_start }
                    }
                    Tag::MetadataBlock(_) => {
                        obsidian_protected.push(abs_span);
                        FrameKind::MetadataBlock
                    }
                    Tag::Heading { .. } => FrameKind::Heading,
                    Tag::BlockQuote(_) => FrameKind::BlockQuote { just_started: true },
                    Tag::Link { link_type, .. } => {
                        let allowed = is_link_label_allowed(link_type, false);
                        if !allowed {
                            obsidian_protected.push(abs_span);
                        }
                        FrameKind::Link { allowed }
                    }
                    Tag::Image { link_type, .. } => {
                        let allowed = is_link_label_allowed(link_type, true);
                        if !allowed {
                            obsidian_protected.push(abs_span);
                        }
                        FrameKind::Link { allowed }
                    }
                    _ => FrameKind::Other,
                };
                stack.push(frame);
            }
            Event::End(tag_end) => {
                if let Some(frame) = stack.pop()
                    && let FrameKind::HtmlBlock { start } = frame
                    && abs_end > start
                    && text.is_char_boundary(start)
                    && text.is_char_boundary(abs_end)
                {
                    extract_html_block_directives(&text[start..abs_end], start, &mut directives);
                }
                if is_block_end(tag_end) {
                    inline_html_skip_depth = 0;
                }
            }
            Event::Code(_) | Event::InlineMath(_) | Event::DisplayMath(_) => {
                obsidian_protected.push(abs_span);
            }
            Event::Html(_) => {
                // Processed as a full HtmlBlock slice on Event::End(TagEnd::HtmlBlock).
            }
            Event::InlineHtml(html) => {
                obsidian_protected.push(abs_span);
                let trimmed = html.trim_start();
                if trimmed.starts_with("<!--") {
                    if let Some(dir) = parse_html_comment_directive(html.as_ref(), abs_span) {
                        directives.push(dir);
                    }
                } else {
                    update_inline_html_skip_depth(html.as_ref(), &mut inline_html_skip_depth);
                }
            }
            Event::Text(cow) => {
                let mut excluded_by_stack = inline_html_skip_depth > 0;
                let mut allow_autofix = true;
                let mut callout_prefix_end: Option<usize> = None;

                for frame in stack.iter_mut() {
                    match frame {
                        FrameKind::CodeBlock
                        | FrameKind::HtmlBlock { .. }
                        | FrameKind::MetadataBlock => {
                            excluded_by_stack = true;
                        }
                        FrameKind::Link { allowed } => {
                            if !*allowed {
                                excluded_by_stack = true;
                            }
                        }
                        FrameKind::BlockQuote { just_started } => {
                            match config.quote_policy {
                                QuotePolicy::Skip => excluded_by_stack = true,
                                QuotePolicy::Suggest => allow_autofix = false,
                                QuotePolicy::Check => {}
                            }
                            if *just_started {
                                *just_started = false;
                                if options.flavor == MarkdownFlavor::Obsidian
                                    && !excluded_by_stack
                                    && text.is_char_boundary(abs_start)
                                    && text.is_char_boundary(abs_end)
                                    && let Some(prefix_len) =
                                        detect_obsidian_callout_prefix(&text[abs_start..abs_end])
                                {
                                    callout_prefix_end = Some(abs_start + prefix_len);
                                }
                            }
                        }
                        FrameKind::Heading => {
                            if !heading_autofix {
                                allow_autofix = false;
                            }
                        }
                        FrameKind::Other => {}
                    }
                }

                if excluded_by_stack
                    || abs_start >= abs_end
                    || !text.is_char_boundary(abs_start)
                    || !text.is_char_boundary(abs_end)
                {
                    continue;
                }

                let effective_start = callout_prefix_end.unwrap_or(abs_start);
                if effective_start >= abs_end {
                    continue;
                }

                let raw_slice = &text[abs_start..abs_end];
                if cow.as_ref() != raw_slice {
                    // Entity expansion or backslash unescaping causes 1:N byte drift.
                    allow_autofix = false;
                }

                let span = ByteSpan::new(effective_start, abs_end);
                if matches!(
                    options.flavor,
                    MarkdownFlavor::Gfm | MarkdownFlavor::Obsidian
                ) {
                    scan_bare_urls(&text[span.start..span.end], span.start, &mut excludes);
                }
                if options.flavor == MarkdownFlavor::Obsidian {
                    scan_obsidian_inline(&text[span.start..span.end], span.start, &mut excludes);
                }
                raw_spans.push(RawSpan {
                    span,
                    allow_autofix,
                });
            }
            Event::SoftBreak
            | Event::HardBreak
            | Event::Rule
            | Event::TaskListMarker(_)
            | Event::FootnoteReference(_) => {}
        }
    }

    if options.flavor == MarkdownFlavor::Obsidian {
        sort_and_merge_spans(&mut obsidian_protected);
        scan_obsidian_comments(
            text,
            body_start,
            &obsidian_protected,
            &mut directives,
            &mut excludes,
        );
    }

    sort_and_merge_spans(&mut excludes);
    raw_spans.sort_by_key(|r| (r.span.start, r.span.end));
    let filtered = subtract_exclusions(&raw_spans, &excludes);
    let timeline = ControlTimeline::build(text.len(), directives, line_index);
    apply_control_timeline(&filtered, &timeline)
}

fn is_link_label_allowed(link_type: LinkType, is_image: bool) -> bool {
    match link_type {
        LinkType::Inline | LinkType::Reference | LinkType::ReferenceUnknown => true,
        LinkType::Collapsed
        | LinkType::CollapsedUnknown
        | LinkType::Shortcut
        | LinkType::ShortcutUnknown
        | LinkType::Autolink
        | LinkType::Email => false,
        LinkType::WikiLink { has_pothole } => !is_image && has_pothole,
    }
}

const fn is_block_end(tag_end: TagEnd) -> bool {
    matches!(
        tag_end,
        TagEnd::Paragraph
            | TagEnd::Heading(_)
            | TagEnd::BlockQuote(_)
            | TagEnd::CodeBlock
            | TagEnd::HtmlBlock
            | TagEnd::Item
            | TagEnd::FootnoteDefinition
            | TagEnd::TableCell
            | TagEnd::DefinitionListTitle
            | TagEnd::DefinitionListDefinition
    )
}

fn update_inline_html_skip_depth(html: &str, depth: &mut usize) {
    let trimmed = html.trim();
    if !trimmed.starts_with('<') || !trimmed.ends_with('>') {
        return;
    }
    let inner = trimmed[1..trimmed.len() - 1].trim();
    if inner.is_empty() || inner.ends_with('/') {
        return;
    }
    let (is_close, rest) = if let Some(r) = inner.strip_prefix('/') {
        (true, r.trim_start())
    } else {
        (false, inner)
    };
    let tag_name: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase();
    if matches!(tag_name.as_str(), "rt" | "rp" | "script" | "style") {
        if is_close {
            *depth = depth.saturating_sub(1);
        } else {
            *depth += 1;
        }
    }
}

/// Detects closed YAML (`---` ... `---` / `...`) or TOML (`+++` ... `+++`)
/// frontmatter at the start of `src`. Unclosed delimiters are ignored so the
/// rest of the document stays intact.
fn detect_closed_frontmatter(src: &str) -> usize {
    let Some((first_line, first_end)) = next_line_slice(src, 0) else {
        return 0;
    };
    let open = first_line.trim_end_matches([' ', '\t']);
    let is_yaml = open == "---";
    let is_toml = open == "+++";
    if !is_yaml && !is_toml {
        return 0;
    }

    let mut pos = first_end;
    while pos < src.len() {
        let Some((line, next_pos)) = next_line_slice(src, pos) else {
            break;
        };
        let trimmed = line.trim_end_matches([' ', '\t']);
        if (is_yaml && (trimmed == "---" || trimmed == "...")) || (is_toml && trimmed == "+++") {
            return next_pos;
        }
        pos = next_pos;
    }

    0
}

fn next_line_slice(src: &str, start: usize) -> Option<(&str, usize)> {
    if start >= src.len() {
        return None;
    }
    let bytes = src.as_bytes();
    let mut i = start;
    while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
        i += 1;
    }
    let content = &src[start..i];
    if i < bytes.len() {
        if bytes[i] == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
            i += 2;
        } else {
            i += 1;
        }
    }
    Some((content, i))
}

fn detect_obsidian_callout_prefix(slice: &str) -> Option<usize> {
    let trimmed_start = slice.len() - slice.trim_start_matches([' ', '\t']).len();
    let rest = &slice[trimmed_start..];
    if !rest.starts_with("[!") {
        return None;
    }
    let close_rel = rest[2..].find(']')?;
    let kind = &rest[2..2 + close_rel];
    if kind.is_empty()
        || !kind
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return None;
    }
    let mut end = trimmed_start + 2 + close_rel + 1;
    if let Some(after) = slice[end..].chars().next()
        && (after == '+' || after == '-')
    {
        end += 1;
    }
    Some(end)
}

fn scan_bare_urls(slice: &str, base_offset: usize, out: &mut Vec<ByteSpan>) {
    let mut i = 0usize;
    while i < slice.len() {
        let rest = &slice[i..];
        let rel = match (rest.find("https://"), rest.find("http://")) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => break,
        };
        let url_start = i + rel;
        let preceded_by_alnum = slice[..url_start]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii_alphanumeric());
        let scheme_len = if slice[url_start..].starts_with("https://") {
            8
        } else {
            7
        };
        if preceded_by_alnum {
            i = url_start + scheme_len;
            continue;
        }

        let mut paren_depth = 0usize;
        let mut bracket_depth = 0usize;
        let mut url_end = url_start + scheme_len;
        for (rel_idx, ch) in slice[url_end..].char_indices() {
            if is_url_terminator(ch) {
                break;
            }
            match ch {
                '(' => paren_depth += 1,
                ')' => {
                    if paren_depth == 0 {
                        break;
                    }
                    paren_depth -= 1;
                }
                '[' => bracket_depth += 1,
                ']' => {
                    if bracket_depth == 0 {
                        break;
                    }
                    bracket_depth -= 1;
                }
                _ => {}
            }
            url_end = url_start + scheme_len + rel_idx + ch.len_utf8();
        }

        while url_end > url_start + scheme_len {
            let last = slice[url_start..url_end].chars().next_back().unwrap();
            if matches!(last, '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '"') {
                url_end -= last.len_utf8();
            } else {
                break;
            }
        }

        if url_end > url_start + scheme_len {
            out.push(ByteSpan::new(base_offset + url_start, base_offset + url_end));
        }
        i = url_end.max(url_start + scheme_len);
    }
}

fn is_url_terminator(ch: char) -> bool {
    ch.is_whitespace()
        || ch.is_control()
        || matches!(
            ch,
            '<' | '>'
                | '"'
                | '\''
                | '`'
                | '\\'
                | '^'
                | '{'
                | '}'
                | '|'
                | '、'
                | '。'
                | '，'
                | '．'
                | '・'
                | '「'
                | '」'
                | '『'
                | '』'
                | '【'
                | '】'
                | '〔'
                | '〕'
                | '〈'
                | '〉'
                | '《'
                | '》'
                | '（'
                | '）'
                | '［'
                | '］'
                | '｛'
                | '｝'
                | '！'
                | '？'
                | '：'
                | '；'
                | '〜'
                | '…'
                | '—'
        )
}

fn scan_obsidian_inline(slice: &str, base_offset: usize, out: &mut Vec<ByteSpan>) {
    // 1. Obsidian tags: `#tag/sub`
    let mut i = 0usize;
    while i < slice.len() {
        let Some(rel) = slice[i..].find('#') else {
            break;
        };
        let hash_pos = i + rel;
        let prev_ok = slice[..hash_pos]
            .chars()
            .next_back()
            .is_none_or(|c| c.is_whitespace());
        if prev_ok {
            let mut end = hash_pos + 1;
            let mut has_non_digit = false;
            for (rel_idx, ch) in slice[end..].char_indices() {
                if is_obsidian_tag_char(ch) {
                    if !ch.is_ascii_digit() {
                        has_non_digit = true;
                    }
                    end = hash_pos + 1 + rel_idx + ch.len_utf8();
                } else {
                    break;
                }
            }
            if end > hash_pos + 1 && has_non_digit {
                out.push(ByteSpan::new(base_offset + hash_pos, base_offset + end));
            }
            i = end.max(hash_pos + 1);
        } else {
            i = hash_pos + 1;
        }
    }

    // 2. Obsidian block IDs: `^block-id` at end of line/span
    let trimmed_end = slice.trim_end_matches([' ', '\t', '\r', '\n']);
    if let Some(caret_pos) = trimmed_end.rfind('^') {
        let prev_ok = trimmed_end[..caret_pos]
            .chars()
            .next_back()
            .is_some_and(char::is_whitespace);
        let id = &trimmed_end[caret_pos + 1..];
        if prev_ok
            && !id.is_empty()
            && id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            out.push(ByteSpan::new(
                base_offset + caret_pos,
                base_offset + trimmed_end.len(),
            ));
        }
    }
}

fn is_obsidian_tag_char(ch: char) -> bool {
    if ch.is_whitespace() || ch.is_control() || is_url_terminator(ch) {
        return false;
    }
    ch.is_alphanumeric() || matches!(ch, '_' | '-' | '/')
}

fn scan_obsidian_comments(
    text: &str,
    body_start: usize,
    protected: &[ByteSpan],
    directives: &mut Vec<ControlDirective>,
    excludes: &mut Vec<ByteSpan>,
) {
    let mut i = body_start;
    let mut prot_idx = 0usize;
    while i < text.len() {
        while prot_idx < protected.len() && protected[prot_idx].end <= i {
            prot_idx += 1;
        }
        if prot_idx < protected.len() && protected[prot_idx].start <= i {
            i = protected[prot_idx].end;
            continue;
        }

        if text[i..].starts_with("%%") {
            let mut search = i + 2;
            let mut found_end = None;
            let mut p = prot_idx;
            while search < text.len() {
                while p < protected.len() && protected[p].end <= search {
                    p += 1;
                }
                if p < protected.len() && protected[p].start <= search {
                    search = protected[p].end;
                    continue;
                }
                if text[search..].starts_with("%%") {
                    found_end = Some(search + 2);
                    break;
                }
                let ch = text[search..].chars().next().expect("valid UTF-8");
                search += ch.len_utf8();
            }

            let Some(end) = found_end else {
                // Unclosed `%%`: ignore so partial edits remain linted.
                break;
            };
            let span = ByteSpan::new(i, end);
            if let Some(dir) = parse_obsidian_comment_directive(&text[i..end], span) {
                directives.push(dir);
            }
            excludes.push(span);
            i = end;
        } else {
            let ch = text[i..].chars().next().expect("valid UTF-8");
            i += ch.len_utf8();
        }
    }
}

fn normalize_exclude_ranges(text: &str, ranges: &[ByteSpan]) -> Vec<ByteSpan> {
    ranges
        .iter()
        .filter_map(|r| {
            let mut start = r.start.min(text.len());
            let mut end = r.end.min(text.len());
            while start > 0 && !text.is_char_boundary(start) {
                start -= 1;
            }
            while end < text.len() && !text.is_char_boundary(end) {
                end += 1;
            }
            (start < end).then_some(ByteSpan::new(start, end))
        })
        .collect()
}

fn sort_and_merge_spans(spans: &mut Vec<ByteSpan>) {
    if spans.is_empty() {
        return;
    }
    spans.sort_by_key(|s| (s.start, s.end));
    let mut write = 0usize;
    for i in 1..spans.len() {
        if spans[i].start <= spans[write].end {
            spans[write].end = spans[write].end.max(spans[i].end);
        } else {
            write += 1;
            spans[write] = spans[i];
        }
    }
    spans.truncate(write + 1);
}

fn subtract_exclusions(spans: &[RawSpan], excludes: &[ByteSpan]) -> Vec<RawSpan> {
    if spans.is_empty() || excludes.is_empty() {
        return spans.to_vec();
    }
    let mut out = Vec::with_capacity(spans.len());
    let mut ex_idx = 0usize;
    for item in spans {
        let mut cur = item.span.start;
        let end = item.span.end;
        while ex_idx < excludes.len() && excludes[ex_idx].end <= cur {
            ex_idx += 1;
        }
        let mut j = ex_idx;
        while j < excludes.len() && excludes[j].start < end {
            if excludes[j].start > cur {
                out.push(RawSpan {
                    span: ByteSpan::new(cur, excludes[j].start),
                    allow_autofix: item.allow_autofix,
                });
            }
            cur = cur.max(excludes[j].end);
            if cur >= end {
                break;
            }
            j += 1;
        }
        if cur < end {
            out.push(RawSpan {
                span: ByteSpan::new(cur, end),
                allow_autofix: item.allow_autofix,
            });
        }
    }
    out
}

fn apply_control_timeline(spans: &[RawSpan], timeline: &ControlTimeline) -> Vec<EditableSpan> {
    let segments = timeline.segments();
    if spans.is_empty() || segments.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<EditableSpan> = Vec::with_capacity(spans.len());
    let mut seg_idx = 0usize;
    for raw in spans {
        while seg_idx < segments.len() && segments[seg_idx].span.end <= raw.span.start {
            seg_idx += 1;
        }
        let mut j = seg_idx;
        while j < segments.len() && segments[j].span.start < raw.span.end {
            let start = raw.span.start.max(segments[j].span.start);
            let end = raw.span.end.min(segments[j].span.end);
            if start < end {
                let state = &segments[j].state;
                if let Some(last) = out.last_mut()
                    && last.span.end == start
                    && last.allow_autofix == raw.allow_autofix
                    && &last.disabled == state
                {
                    last.span.end = end;
                } else {
                    out.push(EditableSpan {
                        span: ByteSpan::new(start, end),
                        allow_autofix: raw.allow_autofix,
                        disabled: state.clone(),
                    });
                }
            }
            if segments[j].span.end >= raw.span.end {
                break;
            }
            j += 1;
        }
    }
    out
}
