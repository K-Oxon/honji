use std::collections::{BTreeMap, BTreeSet};

use crate::model::ByteSpan;
use crate::span::LineIndex;

/// Rule suppression state attached to an editable span.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum RuleDisableState {
    /// No rules are disabled by inline control comments.
    #[default]
    None,
    /// All rules are disabled.
    All,
    /// Only the listed rule identifiers are disabled.
    Rules(BTreeSet<String>),
}

impl RuleDisableState {
    /// Returns `true` if `rule_id` is suppressed under this state.
    #[must_use]
    pub fn is_disabled(&self, rule_id: &str) -> bool {
        match self {
            Self::None => false,
            Self::All => true,
            Self::Rules(set) => set.contains(rule_id),
        }
    }

    /// Combines two disable states (union of suppressed rules).
    #[must_use]
    pub fn merge(&self, other: &Self) -> Self {
        match (self, other) {
            (Self::All, _) | (_, Self::All) => Self::All,
            (Self::None, x) | (x, Self::None) => x.clone(),
            (Self::Rules(a), Self::Rules(b)) => {
                let mut merged = a.clone();
                merged.extend(b.iter().cloned());
                Self::Rules(merged)
            }
        }
    }
}

/// Kind of inline control comment directive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectiveKind {
    Disable,
    Enable,
    DisableNextLine,
}

/// A parsed and closed control comment directive in the source document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlDirective {
    pub span: ByteSpan,
    pub kind: DirectiveKind,
    /// Empty means all rules.
    pub rules: Vec<String>,
}

/// Parses an HTML comment token (`<!-- ... -->`) into a control directive if valid.
///
/// Unclosed comments return `None`.
#[must_use]
pub fn parse_html_comment_directive(comment: &str, span: ByteSpan) -> Option<ControlDirective> {
    let trimmed = comment.trim();
    if !trimmed.starts_with("<!--") || !trimmed.ends_with("-->") || trimmed.len() < 7 {
        return None;
    }
    let body = &trimmed[4..trimmed.len() - 3];
    parse_directive_body(body, span)
}

/// Parses an Obsidian comment token (`%% ... %%`) into a control directive if valid.
///
/// Unclosed comments return `None`.
#[must_use]
pub fn parse_obsidian_comment_directive(comment: &str, span: ByteSpan) -> Option<ControlDirective> {
    let trimmed = comment.trim();
    if !trimmed.starts_with("%%") || !trimmed.ends_with("%%") || trimmed.len() < 4 {
        return None;
    }
    let body = &trimmed[2..trimmed.len() - 2];
    parse_directive_body(body, span)
}

fn parse_directive_body(body: &str, span: ByteSpan) -> Option<ControlDirective> {
    let trimmed = body.trim();
    let (kind, kw_len) = if let Some(rest) = trimmed.strip_prefix("honji-disable-next-line") {
        if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
            return None;
        }
        (DirectiveKind::DisableNextLine, "honji-disable-next-line".len())
    } else if let Some(rest) = trimmed.strip_prefix("honji-disable") {
        if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
            return None;
        }
        (DirectiveKind::Disable, "honji-disable".len())
    } else {
        let rest = trimmed.strip_prefix("honji-enable")?;
        if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
            return None;
        }
        (DirectiveKind::Enable, "honji-enable".len())
    };

    let rules = trimmed[kw_len..]
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();

    Some(ControlDirective { span, kind, rules })
}

/// Raw-text or ruby annotation elements whose inner content and comments are skipped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HtmlSkipTag {
    Script,
    Style,
    Rt,
    Rp,
}

/// Updates `stack` according to an HTML open or close tag token.
///
/// Enforces HTML5 raw-text isolation for `<script>` / `<style>` and implicit
/// end-tag closure of `<rt>` / `<rp>` by subsequent `<rt>`, `<rp>`, or `</ruby>`.
pub(crate) fn update_html_skip_stack(html: &str, stack: &mut Vec<HtmlSkipTag>) {
    let trimmed = html.trim();
    if !trimmed.starts_with('<') || !trimmed.ends_with('>') {
        return;
    }
    let inner = trimmed[1..trimmed.len() - 1].trim();
    if inner.is_empty() || inner.starts_with('!') || inner.starts_with('?') {
        return;
    }
    let is_self_closing = inner.ends_with('/');
    let (is_close, rest) = if let Some(r) = inner.strip_prefix('/') {
        (true, r.trim_start())
    } else {
        (false, inner)
    };
    if !is_close && is_self_closing {
        return;
    }
    let tag_name: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase();

    match stack.last().copied() {
        Some(HtmlSkipTag::Script) => {
            if is_close && tag_name == "script" {
                stack.pop();
            }
            return;
        }
        Some(HtmlSkipTag::Style) => {
            if is_close && tag_name == "style" {
                stack.pop();
            }
            return;
        }
        _ => {}
    }

    if is_close {
        match tag_name.as_str() {
            "rt" => {
                if let Some(pos) = stack.iter().rposition(|&t| t == HtmlSkipTag::Rt) {
                    stack.truncate(pos);
                }
            }
            "rp" => {
                if let Some(pos) = stack.iter().rposition(|&t| t == HtmlSkipTag::Rp) {
                    stack.truncate(pos);
                }
            }
            "ruby" | "rtc" => {
                while matches!(stack.last(), Some(HtmlSkipTag::Rt | HtmlSkipTag::Rp)) {
                    stack.pop();
                }
            }
            _ => {}
        }
    } else {
        match tag_name.as_str() {
            "script" => stack.push(HtmlSkipTag::Script),
            "style" => stack.push(HtmlSkipTag::Style),
            "rt" => {
                if matches!(stack.last(), Some(HtmlSkipTag::Rt | HtmlSkipTag::Rp)) {
                    stack.pop();
                }
                stack.push(HtmlSkipTag::Rt);
            }
            "rp" => {
                if matches!(stack.last(), Some(HtmlSkipTag::Rt | HtmlSkipTag::Rp)) {
                    stack.pop();
                }
                stack.push(HtmlSkipTag::Rp);
            }
            _ => {}
        }
    }
}

/// Scans an HTML block slice for closed `<!-- ... -->` control directives,
/// ignoring HTML tags/attributes, `<rt>`/`<rp>`, and raw `<script>`/`<style>`/`<pre>`/`<textarea>` elements.
pub fn extract_html_block_directives(
    src: &str,
    base_offset: usize,
    out: &mut Vec<ControlDirective>,
) {
    let bytes = src.as_bytes();
    let mut i = 0usize;
    let mut skip_stack: Vec<HtmlSkipTag> = Vec::new();
    while i < bytes.len() {
        if src[i..].starts_with("<!--") {
            let Some(rel_end) = src[i + 4..].find("-->") else {
                // Unclosed comment: do not fire directive.
                break;
            };
            let end = i + 4 + rel_end + 3;
            if skip_stack.is_empty() {
                let span = ByteSpan::new(base_offset + i, base_offset + end);
                if let Some(dir) = parse_html_comment_directive(&src[i..end], span) {
                    out.push(dir);
                }
            }
            i = end;
        } else if bytes[i] == b'<' {
            // Skip raw-text / preformatted HTML elements if present.
            if skip_stack.is_empty()
                && let Some(after) = skip_raw_html_element(&src[i..])
            {
                i += after;
                continue;
            }
            // Skip normal HTML tag (including quoted attributes so `<!--` inside attributes is ignored).
            let tag_end = skip_html_tag(src, i);
            update_html_skip_stack(&src[i..tag_end], &mut skip_stack);
            i = tag_end;
        } else {
            let ch = src[i..].chars().next().expect("valid UTF-8");
            i += ch.len_utf8();
        }
    }
}

fn skip_raw_html_element(s: &str) -> Option<usize> {
    let lower_prefix: String = s.chars().take(10).collect::<String>().to_ascii_lowercase();
    for tag in ["script", "style", "pre", "textarea"] {
        let open = format!("<{tag}");
        if lower_prefix.starts_with(&open) {
            let after_name = s.as_bytes().get(open.len()).copied();
            if matches!(
                after_name,
                Some(b'>' | b' ' | b'\t' | b'\r' | b'\n' | b'/')
            ) {
                let open_end = skip_html_tag(s, 0);
                if let Some(close_end) = find_closing_raw_tag(&s[open_end..], tag) {
                    return Some(open_end + close_end);
                }
                return Some(s.len());
            }
        }
    }
    None
}

fn find_closing_raw_tag(haystack: &str, tag: &str) -> Option<usize> {
    let prefix = format!("</{tag}");
    let pb = prefix.as_bytes();
    let hb = haystack.as_bytes();
    if hb.len() < pb.len() + 1 {
        return None;
    }
    for i in 0..=hb.len() - pb.len() {
        if haystack.is_char_boundary(i) && hb[i..i + pb.len()].eq_ignore_ascii_case(pb) {
            let mut j = i + pb.len();
            while j < hb.len() && matches!(hb[j], b' ' | b'\t' | b'\r' | b'\n') {
                j += 1;
            }
            if j < hb.len() && hb[j] == b'>' {
                return Some(j + 1);
            }
        }
    }
    None
}

fn skip_html_tag(src: &str, start: usize) -> usize {
    let bytes = src.as_bytes();
    let mut i = start + 1;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'\'' || b == b'"' {
            quote = Some(b);
        } else if b == b'>' {
            return i + 1;
        }
        i += 1;
    }
    bytes.len()
}

/// Segment of the document sharing an identical `RuleDisableState`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlSegment {
    pub span: ByteSpan,
    pub state: RuleDisableState,
}

/// Evaluates `ControlDirective`s over a document into disjoint, ordered segments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlTimeline {
    segments: Vec<ControlSegment>,
}

impl ControlTimeline {
    /// Builds a timeline over `[0, text_len)` from parsed directives and `LineIndex`.
    #[must_use]
    pub fn build(
        text_len: usize,
        mut directives: Vec<ControlDirective>,
        line_index: &LineIndex,
    ) -> Self {
        if text_len == 0 {
            return Self {
                segments: Vec::new(),
            };
        }
        if directives.is_empty() {
            return Self {
                segments: vec![ControlSegment {
                    span: ByteSpan::new(0, text_len),
                    state: RuleDisableState::None,
                }],
            };
        }

        directives.sort_by_key(|d| (d.span.start, d.span.end));

        // Collect boundary points where range state or next-line disables may change.
        let mut boundaries = BTreeSet::new();
        boundaries.insert(0usize);
        boundaries.insert(text_len);

        let mut next_line_rules: Vec<(ByteSpan, Vec<String>)> = Vec::new();
        let mut range_directives: Vec<&ControlDirective> = Vec::new();

        for dir in &directives {
            match dir.kind {
                DirectiveKind::Disable | DirectiveKind::Enable => {
                    let pos = dir.span.end.min(text_len);
                    boundaries.insert(pos);
                    range_directives.push(dir);
                }
                DirectiveKind::DisableNextLine => {
                    let end_anchor = dir.span.end.saturating_sub(1).min(text_len);
                    let cur_line = line_index.line_of_byte(end_anchor);
                    if let Some(line_span) = line_index.line_content_span(cur_line + 1)
                        && !line_span.is_empty()
                    {
                        boundaries.insert(line_span.start.min(text_len));
                        boundaries.insert(line_span.end.min(text_len));
                        next_line_rules.push((line_span, dir.rules.clone()));
                    }
                }
            }
        }

        let points: Vec<usize> = boundaries.into_iter().collect();
        let mut segments: Vec<ControlSegment> = Vec::with_capacity(points.len().saturating_sub(1));

        let mut nl_starts: Vec<(usize, usize)> = Vec::with_capacity(next_line_rules.len());
        let mut nl_ends: Vec<(usize, usize)> = Vec::with_capacity(next_line_rules.len());
        for (idx, (nl_span, _)) in next_line_rules.iter().enumerate() {
            nl_starts.push((nl_span.start.min(text_len), idx));
            nl_ends.push((nl_span.end.min(text_len), idx));
        }
        nl_starts.sort_unstable();
        nl_ends.sort_unstable();

        let mut global_depth = 0usize;
        let mut rule_depths: BTreeMap<String, usize> = BTreeMap::new();
        let mut dir_cursor = 0usize;

        let mut nl_global_depth = 0usize;
        let mut nl_rule_depths: BTreeMap<String, usize> = BTreeMap::new();
        let mut nl_start_cursor = 0usize;
        let mut nl_end_cursor = 0usize;

        for win in points.windows(2) {
            let seg_start = win[0];
            let seg_end = win[1];
            if seg_start >= seg_end {
                continue;
            }

            while dir_cursor < range_directives.len()
                && range_directives[dir_cursor].span.end.min(text_len) <= seg_start
            {
                let d = range_directives[dir_cursor];
                match d.kind {
                    DirectiveKind::Disable => {
                        if d.rules.is_empty() {
                            global_depth += 1;
                        } else {
                            for id in &d.rules {
                                *rule_depths.entry(id.clone()).or_insert(0) += 1;
                            }
                        }
                    }
                    DirectiveKind::Enable => {
                        if d.rules.is_empty() {
                            global_depth = global_depth.saturating_sub(1);
                        } else {
                            for id in &d.rules {
                                if let Some(cnt) = rule_depths.get_mut(id) {
                                    *cnt = cnt.saturating_sub(1);
                                    if *cnt == 0 {
                                        rule_depths.remove(id);
                                    }
                                }
                            }
                        }
                    }
                    DirectiveKind::DisableNextLine => {}
                }
                dir_cursor += 1;
            }

            while nl_start_cursor < nl_starts.len() && nl_starts[nl_start_cursor].0 <= seg_start {
                let rules = &next_line_rules[nl_starts[nl_start_cursor].1].1;
                if rules.is_empty() {
                    nl_global_depth += 1;
                } else {
                    for id in rules {
                        *nl_rule_depths.entry(id.clone()).or_insert(0) += 1;
                    }
                }
                nl_start_cursor += 1;
            }
            while nl_end_cursor < nl_ends.len() && nl_ends[nl_end_cursor].0 <= seg_start {
                let rules = &next_line_rules[nl_ends[nl_end_cursor].1].1;
                if rules.is_empty() {
                    nl_global_depth = nl_global_depth.saturating_sub(1);
                } else {
                    for id in rules {
                        if let Some(cnt) = nl_rule_depths.get_mut(id) {
                            *cnt = cnt.saturating_sub(1);
                            if *cnt == 0 {
                                nl_rule_depths.remove(id);
                            }
                        }
                    }
                }
                nl_end_cursor += 1;
            }

            let state = if global_depth > 0 || nl_global_depth > 0 {
                RuleDisableState::All
            } else if rule_depths.is_empty() && nl_rule_depths.is_empty() {
                RuleDisableState::None
            } else {
                let mut combined: BTreeSet<String> = rule_depths.keys().cloned().collect();
                combined.extend(nl_rule_depths.keys().cloned());
                RuleDisableState::Rules(combined)
            };

            let seg_span = ByteSpan::new(seg_start, seg_end);
            if let Some(last) = segments.last_mut()
                && last.span.end == seg_start
                && last.state == state
            {
                last.span.end = seg_end;
            } else {
                segments.push(ControlSegment {
                    span: seg_span,
                    state,
                });
            }
        }

        Self { segments }
    }

    /// Returns the disjoint, sorted control segments covering `[0, text_len)`.
    #[must_use]
    pub fn segments(&self) -> &[ControlSegment] {
        &self.segments
    }
}
