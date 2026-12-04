use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd};

use crate::control::{
    ControlDirective, ControlTimeline, HtmlSkipTag, RuleDisableState,
    extract_html_block_directives, parse_html_comment_directive, parse_obsidian_comment_directive,
    update_html_skip_stack,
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
    extract_editable_spans_inner(text, config, options, Some(line_index))
}

/// Internal variant that builds `LineIndex` lazily only when inline directives are present.
#[must_use]
pub(crate) fn extract_editable_spans_lazy(
    text: &str,
    config: &Config,
    options: &CheckOptions,
) -> Vec<EditableSpan> {
    extract_editable_spans_inner(text, config, options, None)
}

fn extract_editable_spans_inner(
    text: &str,
    config: &Config,
    options: &CheckOptions,
    line_index: Option<&LineIndex>,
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
        let mut directives = Vec::new();
        let mut directive_excludes = Vec::new();
        scan_plain_directives(text, start, &excludes, &mut directives, &mut directive_excludes);
        if !directive_excludes.is_empty() {
            excludes.extend(directive_excludes);
            sort_and_merge_spans(&mut excludes);
        }
        let subtracted = subtract_exclusions(&raw, &excludes);
        return finish_with_directives(text, subtracted, directives, line_index);
    }

    extract_markdown_spans(text, config, options, line_index)
}

fn extract_markdown_spans(
    text: &str,
    config: &Config,
    options: &CheckOptions,
    line_index: Option<&LineIndex>,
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
    let mut html_directives: Vec<ControlDirective> = Vec::new();
    let mut user_excludes: Vec<ByteSpan> = normalize_exclude_ranges(text, &options.exclude_ranges);
    sort_and_merge_spans(&mut user_excludes);
    let mut excludes: Vec<ByteSpan> = user_excludes.clone();
    let mut inline_html_skip_stack: Vec<HtmlSkipTag> = Vec::new();

    for (event, range) in Parser::new_ext(body, md_opts).into_offset_iter() {
        let abs_start = body_start + range.start;
        let abs_end = body_start + range.end;
        let abs_span = ByteSpan::new(abs_start, abs_end);

        match event {
            Event::Start(tag) => {
                let frame = match tag {
                    Tag::CodeBlock(_) => FrameKind::CodeBlock,
                    Tag::HtmlBlock => FrameKind::HtmlBlock { start: abs_start },
                    Tag::MetadataBlock(_) => FrameKind::MetadataBlock,
                    Tag::Heading { .. } => FrameKind::Heading,
                    Tag::BlockQuote(_) => FrameKind::BlockQuote { just_started: true },
                    Tag::Link { link_type, .. } => FrameKind::Link {
                        allowed: is_link_label_allowed(link_type, false),
                    },
                    Tag::Image { link_type, .. } => FrameKind::Link {
                        allowed: is_link_label_allowed(link_type, true),
                    },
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
                    && !is_directive_stack_excluded(&stack, config.quote_policy)
                {
                    extract_html_block_directives(&text[start..abs_end], start, &mut html_directives);
                }
                if is_block_end(tag_end) {
                    inline_html_skip_stack.clear();
                }
            }
            Event::Code(_) | Event::InlineMath(_) | Event::DisplayMath(_) | Event::Html(_) => {}
            Event::InlineHtml(html) => {
                let trimmed = html.trim_start();
                if trimmed.starts_with("<!--") {
                    if inline_html_skip_stack.is_empty()
                        && !is_directive_stack_excluded(&stack, config.quote_policy)
                        && let Some(dir) = parse_html_comment_directive(html.as_ref(), abs_span)
                    {
                        html_directives.push(dir);
                    }
                } else {
                    update_html_skip_stack(html.as_ref(), &mut inline_html_skip_stack);
                }
            }
            Event::Text(cow) => {
                let mut excluded_by_stack = !inline_html_skip_stack.is_empty();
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

                raw_spans.push(RawSpan {
                    span: ByteSpan::new(effective_start, abs_end),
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

    raw_spans.sort_by_key(|r| (r.span.start, r.span.end));

    // Coalesce contiguous text runs before scanning bare URLs and Obsidian inline syntax
    // so parser splits (e.g., parentheses or entities inside URLs) do not break detection.
    if matches!(
        options.flavor,
        MarkdownFlavor::Gfm | MarkdownFlavor::Obsidian
    ) {
        let mut idx = 0usize;
        while idx < raw_spans.len() {
            let group_start = raw_spans[idx].span.start;
            let mut group_end = raw_spans[idx].span.end;
            idx += 1;
            while idx < raw_spans.len() && raw_spans[idx].span.start == group_end {
                group_end = raw_spans[idx].span.end;
                idx += 1;
            }
            let slice = &text[group_start..group_end];
            scan_bare_urls(slice, group_start, &mut excludes);
            if options.flavor == MarkdownFlavor::Obsidian {
                scan_obsidian_inline(slice, group_start, &mut excludes);
            }
        }
    }

    html_directives.retain(|d| !spans_overlap(&user_excludes, d.span.start, d.span.end));
    sort_and_merge_spans(&mut excludes);

    let mut directives = html_directives;
    if options.flavor == MarkdownFlavor::Obsidian {
        let pre_obsidian = subtract_exclusions(&raw_spans, &excludes);
        let mut contiguous_editable: Vec<ByteSpan> =
            pre_obsidian.iter().map(|r| r.span).collect();
        sort_and_merge_spans(&mut contiguous_editable);

        let mut obsidian_directives = Vec::new();
        let mut obsidian_comments = Vec::new();
        scan_obsidian_comments(
            text,
            &contiguous_editable,
            &mut obsidian_directives,
            &mut obsidian_comments,
        );

        if !obsidian_comments.is_empty() {
            sort_and_merge_spans(&mut obsidian_comments);
            directives.retain(|d| !spans_overlap(&obsidian_comments, d.span.start, d.span.end));
            excludes.extend(obsidian_comments);
            sort_and_merge_spans(&mut excludes);
        }
        directives.extend(obsidian_directives);
    }

    let filtered = subtract_exclusions(&raw_spans, &excludes);
    finish_with_directives(text, filtered, directives, line_index)
}

fn finish_with_directives(
    text: &str,
    spans: Vec<RawSpan>,
    directives: Vec<ControlDirective>,
    line_index: Option<&LineIndex>,
) -> Vec<EditableSpan> {
    if directives.is_empty() {
        return spans
            .into_iter()
            .map(|r| EditableSpan {
                span: r.span,
                allow_autofix: r.allow_autofix,
                disabled: RuleDisableState::None,
            })
            .collect();
    }
    let owned_index;
    let idx = match line_index {
        Some(li) => li,
        None => {
            owned_index = LineIndex::new(text);
            &owned_index
        }
    };
    let timeline = ControlTimeline::build(text.len(), directives, idx);
    apply_control_timeline(&spans, &timeline)
}

fn is_directive_stack_excluded(stack: &[FrameKind], quote_policy: QuotePolicy) -> bool {
    stack.iter().any(|frame| match frame {
        FrameKind::CodeBlock
        | FrameKind::HtmlBlock { .. }
        | FrameKind::MetadataBlock
        | FrameKind::Link { .. } => true,
        FrameKind::BlockQuote { .. } => quote_policy == QuotePolicy::Skip,
        FrameKind::Heading | FrameKind::Other => false,
    })
}

fn scan_plain_directives(
    text: &str,
    start: usize,
    excludes: &[ByteSpan],
    directives: &mut Vec<ControlDirective>,
    directive_excludes: &mut Vec<ByteSpan>,
) {
    let mut i = start;
    let mut ex_idx = 0usize;
    while i < text.len() {
        while ex_idx < excludes.len() && excludes[ex_idx].end <= i {
            ex_idx += 1;
        }
        if ex_idx < excludes.len() && excludes[ex_idx].start <= i {
            i = excludes[ex_idx].end;
            continue;
        }
        if text[i..].starts_with("<!--") {
            let Some(rel_end) = text[i + 4..].find("-->") else {
                break;
            };
            let end = i + 4 + rel_end + 3;
            let span = ByteSpan::new(i, end);
            if !spans_overlap(excludes, i, end)
                && let Some(dir) = parse_html_comment_directive(&text[i..end], span)
            {
                directives.push(dir);
                directive_excludes.push(span);
            }
            i = end;
        } else {
            let ch = text[i..].chars().next().expect("valid UTF-8");
            i += ch.len_utf8();
        }
    }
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
        let Some(rel) = slice[i..].find("http") else {
            break;
        };
        let url_start = i + rel;
        let scheme_len = if slice[url_start..].starts_with("https://") {
            8
        } else if slice[url_start..].starts_with("http://") {
            7
        } else {
            i = url_start + 4;
            continue;
        };
        let preceded_by_alnum = slice[..url_start]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii_alphanumeric());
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
    editable_spans: &[ByteSpan],
    directives: &mut Vec<ControlDirective>,
    obsidian_comments: &mut Vec<ByteSpan>,
) {
    let mut open_start: Option<usize> = None;
    for span in editable_spans {
        let mut cur = span.start;
        while cur < span.end {
            let Some(rel) = text[cur..span.end].find("%%") else {
                break;
            };
            let pos = cur + rel;
            if is_escaped_by_backslash(text, pos) {
                cur = pos + 1;
                continue;
            }
            if let Some(start) = open_start.take() {
                let end = pos + 2;
                let comment_span = ByteSpan::new(start, end);
                if let Some(dir) = parse_obsidian_comment_directive(&text[start..end], comment_span) {
                    directives.push(dir);
                }
                obsidian_comments.push(comment_span);
            } else {
                open_start = Some(pos);
            }
            cur = pos + 2;
        }
    }
}

fn is_escaped_by_backslash(text: &str, pos: usize) -> bool {
    let before = &text.as_bytes()[..pos];
    let mut backslashes = 0usize;
    for &b in before.iter().rev() {
        if b == b'\\' {
            backslashes += 1;
        } else {
            break;
        }
    }
    backslashes % 2 == 1
}

fn spans_overlap(sorted_disjoint: &[ByteSpan], start: usize, end: usize) -> bool {
    if sorted_disjoint.is_empty() {
        return false;
    }
    let idx = sorted_disjoint.partition_point(|s| s.end <= start);
    idx < sorted_disjoint.len() && sorted_disjoint[idx].start < end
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
