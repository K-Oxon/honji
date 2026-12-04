use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::io::IsTerminal;

use honji_core::{Diagnostic, FixSafety, LineIndex, NoteStatus, Origin, RuleInfo, Severity, Suggestion, Tier};
use serde::Serialize;
use similar::TextDiff;

use crate::error::CliError;

/// Output format for `honji check`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum OutputFormat {
    Pretty,
    Efm,
    Json,
    Github,
    Sarif,
}

/// Summary counts across a `honji check` invocation.
#[derive(Debug, Clone, Default)]
pub struct CheckSummary {
    pub files_scanned: usize,
    pub files_modified: usize,
    pub fixes_applied: usize,
    pub diagnostics_count: usize,
    pub errors_count: usize,
}

/// Non-fatal or partial error entry recorded for reporting and JSON output.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorRecord {
    pub path: Option<String>,
    pub code: Option<String>,
    pub message: String,
}

/// Pre-computed diagnostic entry with line/column coordinates and source context.
#[derive(Debug, Clone)]
pub struct DiagnosticEntry {
    pub display_path: String,
    pub sarif_uri: String,
    pub line: usize,
    pub column: usize,
    pub end_line: usize,
    pub end_column: usize,
    pub source_line: Option<String>,
    pub line_prefix_text: String,
    pub verified_note: Option<String>,
    pub diagnostic: Diagnostic,
}

const EXCERPT_CONTEXT_CHARS: usize = 48;

/// Builds `DiagnosticEntry` records for a single checked text document.
///
/// Line excerpts are only computed when `include_source_excerpt` is `true` (`pretty` format),
/// and are bounded to a small window around each diagnostic span to avoid O(N * D) memory growth.
pub fn build_diagnostic_entries(
    display_path: &str,
    sarif_uri: &str,
    text: &str,
    diagnostics: &[Diagnostic],
    verified_rule_ids: &HashSet<String>,
    include_source_excerpt: bool,
) -> Vec<DiagnosticEntry> {
    if diagnostics.is_empty() {
        return Vec::new();
    }

    let line_index = LineIndex::new(text);
    let mut entries = Vec::with_capacity(diagnostics.len());

    for diag in diagnostics {
        let (line, column) = line_index.char_pos(diag.span.start);
        let (end_line, end_column) = line_index.char_pos(diag.span.end);
        let (source_line, line_prefix_text) = if include_source_excerpt {
            match line_index.line_content_span(line.saturating_sub(1)) {
                Some(s) => build_bounded_excerpt(&text[s.start..s.end], s.start, diag.span),
                None => (None, String::new()),
            }
        } else {
            (None, String::new())
        };
        let verified_note = if verified_rule_ids.contains(&diag.rule_id) {
            diag.note.clone()
        } else {
            None
        };

        entries.push(DiagnosticEntry {
            display_path: display_path.to_owned(),
            sarif_uri: sarif_uri.to_owned(),
            line,
            column,
            end_line,
            end_column,
            source_line,
            line_prefix_text,
            verified_note,
            diagnostic: diag.clone(),
        });
    }

    entries
}

fn build_bounded_excerpt(
    line_str: &str,
    line_start: usize,
    span: honji_core::ByteSpan,
) -> (Option<String>, String) {
    let rel_start = span.start.saturating_sub(line_start).min(line_str.len());
    let rel_end = span.end.saturating_sub(line_start).min(line_str.len());

    let before = &line_str[..rel_start];
    let win_start = before
        .char_indices()
        .rev()
        .nth(EXCERPT_CONTEXT_CHARS.saturating_sub(1))
        .map_or(0, |(idx, _)| idx);

    let after = &line_str[rel_end..];
    let win_end = after
        .char_indices()
        .nth(EXCERPT_CONTEXT_CHARS)
        .map_or(line_str.len(), |(idx, _)| rel_end + idx);

    let left_clipped = win_start > 0;
    let right_clipped = win_end < line_str.len();

    let mut excerpt = String::with_capacity((win_end - win_start) + 6);
    if left_clipped {
        excerpt.push_str("...");
    }
    excerpt.push_str(&line_str[win_start..win_end]);
    if right_clipped {
        excerpt.push_str("...");
    }

    let mut prefix = String::with_capacity((rel_start - win_start) + 3);
    if left_clipped {
        prefix.push_str("...");
    }
    prefix.push_str(&line_str[win_start..rel_start]);

    (Some(excerpt), prefix)
}

/// Sorts diagnostic entries deterministically independent of discovery or execution order.
pub fn sort_entries(entries: &mut [DiagnosticEntry]) {
    entries.sort_by(|a, b| {
        (
            &a.display_path,
            a.diagnostic.span.start,
            a.diagnostic.span.end,
            &a.diagnostic.rule_id,
        )
            .cmp(&(
                &b.display_path,
                b.diagnostic.span.start,
                b.diagnostic.span.end,
                &b.diagnostic.rule_id,
            ))
    });
}

/// Formats diagnostics according to `format`.
pub fn format_diagnostics(
    format: OutputFormat,
    entries: &[DiagnosticEntry],
    errors: &[ErrorRecord],
    summary: &CheckSummary,
    dictionary_version: &str,
    rule_catalog: &HashMap<String, RuleInfo>,
    is_fix_mode: bool,
) -> Result<String, CliError> {
    match format {
        OutputFormat::Pretty => Ok(format_pretty(
            entries,
            summary,
            is_fix_mode,
            should_use_color(),
        )),
        OutputFormat::Efm => Ok(format_efm(entries)),
        OutputFormat::Json => format_json(entries, errors, summary, dictionary_version),
        OutputFormat::Github => Ok(format_github(entries)),
        OutputFormat::Sarif => format_sarif(entries, rule_catalog),
    }
}

/// Formats remaining diagnostics for `stderr` when running `honji check --fix -`.
#[must_use]
pub fn format_pretty_to_stderr(entries: &[DiagnosticEntry], summary: &CheckSummary) -> String {
    let use_color = std::io::stderr().is_terminal() && std::env::var_os("NO_COLOR").is_none();
    format_pretty(entries, summary, true, use_color)
}

/// Produces a unified diff string between `original` and `updated`.
#[must_use]
pub fn format_unified_diff(display_path: &str, original: &str, updated: &str) -> String {
    let normalized = display_path.replace('\\', "/");
    let a_header = format!("a/{normalized}");
    let b_header = format!("b/{normalized}");
    TextDiff::from_lines(original, updated)
        .unified_diff()
        .context_radius(3)
        .header(&a_header, &b_header)
        .to_string()
}

fn should_use_color() -> bool {
    std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none()
}

fn format_pretty(
    entries: &[DiagnosticEntry],
    summary: &CheckSummary,
    is_fix_mode: bool,
    use_color: bool,
) -> String {
    let mut out = String::new();

    for entry in entries {
        let diag = &entry.diagnostic;
        let sev_str = diag.severity.as_str();
        let sev_label = if use_color {
            let code = match diag.severity {
                Severity::Error => "31;1",
                Severity::Warning => "33;1",
                Severity::Info => "36;1",
                Severity::Hint => "34;1",
            };
            format!("\x1b[{code}m{sev_str}\x1b[0m")
        } else {
            sev_str.to_owned()
        };

        let suggestions_str = format_suggestions_brief(&diag.suggestions);
        let fix_label = if diag.allow_autofix {
            format!("fix: {}", diag.fix.as_str())
        } else {
            format!("fix: {}, autofix disabled", diag.fix.as_str())
        };

        let _ = writeln!(
            out,
            "{sev_label}[{}/{}]: `{}` -> {suggestions_str} ({fix_label})",
            diag.tier.as_str(),
            diag.rule_id,
            escape_control_chars(&diag.pattern),
        );
        let _ = writeln!(
            out,
            "  --> {}:{}:{}",
            escape_control_chars(&entry.display_path),
            entry.line,
            entry.column
        );

        if let Some(src_line) = &entry.source_line {
            let line_num = entry.line.to_string();
            let pad = " ".repeat(line_num.len());
            let clean_line = sanitize_line_for_display(src_line);
            let prefix_cols = display_width(&sanitize_line_for_display(&entry.line_prefix_text));
            let match_cols = display_width(&sanitize_line_for_display(&diag.pattern)).max(1);

            let _ = writeln!(out, " {pad} |");
            let _ = writeln!(out, " {line_num} | {clean_line}");
            let _ = writeln!(
                out,
                " {pad} | {}{}",
                " ".repeat(prefix_cols),
                "^".repeat(match_cols)
            );
        }

        if let Some(note) = &entry.verified_note {
            let _ = writeln!(out, "  note: {}", escape_control_chars(note));
        }
        out.push('\n');
    }

    if is_fix_mode {
        let _ = writeln!(
            out,
            "checked {} file(s), modified {} file(s), applied {} fix(es), {} remaining diagnostic(s)",
            summary.files_scanned,
            summary.files_modified,
            summary.fixes_applied,
            summary.diagnostics_count
        );
    } else {
        let _ = writeln!(
            out,
            "checked {} file(s), {} diagnostic(s)",
            summary.files_scanned, summary.diagnostics_count
        );
    }

    out
}

fn format_efm(entries: &[DiagnosticEntry]) -> String {
    let mut out = String::new();
    for entry in entries {
        let diag = &entry.diagnostic;
        let path = escape_control_chars(&entry.display_path);
        let rule_id = escape_control_chars(&diag.rule_id);
        let pattern = escape_control_chars(&diag.pattern);
        let suggs = escape_control_chars(&format_suggestions_brief(&diag.suggestions));
        let note_part = entry
            .verified_note
            .as_deref()
            .filter(|n| !n.is_empty())
            .map(|n| format!(" ({})", escape_control_chars(n)))
            .unwrap_or_default();

        let _ = writeln!(
            out,
            "{path}:{}:{}: [{}/{}] {pattern} -> {suggs}{note_part}",
            entry.line,
            entry.column,
            diag.tier.as_str(),
            rule_id,
        );
    }
    out
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct JsonReport<'a> {
    schema_version: u32,
    tool_version: &'static str,
    dictionary_version: &'a str,
    summary: JsonSummary,
    diagnostics: Vec<JsonDiagnostic>,
    errors: &'a [ErrorRecord],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct JsonSummary {
    files_scanned: usize,
    files_modified: usize,
    fixes_applied: usize,
    diagnostics_count: usize,
    errors_count: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct JsonDiagnostic {
    path: String,
    rule_id: String,
    tier: Tier,
    origin: Origin,
    severity: Severity,
    fix: FixSafety,
    pattern: String,
    suggestions: Vec<Suggestion>,
    note: Option<String>,
    byte_range: JsonByteRange,
    line: usize,
    column: usize,
    end_line: usize,
    end_column: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct JsonByteRange {
    start: usize,
    end: usize,
}

fn format_json(
    entries: &[DiagnosticEntry],
    errors: &[ErrorRecord],
    summary: &CheckSummary,
    dictionary_version: &str,
) -> Result<String, CliError> {
    let diagnostics = entries
        .iter()
        .map(|e| JsonDiagnostic {
            path: e.display_path.clone(),
            rule_id: e.diagnostic.rule_id.clone(),
            tier: e.diagnostic.tier,
            origin: e.diagnostic.origin,
            severity: e.diagnostic.severity,
            fix: e.diagnostic.fix,
            pattern: e.diagnostic.pattern.clone(),
            suggestions: e.diagnostic.suggestions.clone(),
            note: e.diagnostic.note.clone(),
            byte_range: JsonByteRange {
                start: e.diagnostic.span.start,
                end: e.diagnostic.span.end,
            },
            line: e.line,
            column: e.column,
            end_line: e.end_line,
            end_column: e.end_column,
        })
        .collect();

    let report = JsonReport {
        schema_version: 1,
        tool_version: honji_core::TOOL_VERSION,
        dictionary_version,
        summary: JsonSummary {
            files_scanned: summary.files_scanned,
            files_modified: summary.files_modified,
            fixes_applied: summary.fixes_applied,
            diagnostics_count: summary.diagnostics_count,
            errors_count: summary.errors_count,
        },
        diagnostics,
        errors,
    };

    let mut json = serde_json::to_string_pretty(&report)
        .map_err(|err| CliError::Args(format!("failed to serialize JSON output: {err}")))?;
    json.push('\n');
    Ok(json)
}

fn format_github(entries: &[DiagnosticEntry]) -> String {
    let mut out = String::new();
    for entry in entries {
        let diag = &entry.diagnostic;
        let cmd = match diag.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Info | Severity::Hint => "notice",
        };
        let file = escape_github_property(&entry.sarif_uri);
        let title = escape_github_property(&format!("honji({})", diag.rule_id));
        let suggs = format_suggestions_brief(&diag.suggestions);
        let raw_msg = match &entry.verified_note {
            Some(note) if !note.is_empty() => {
                format!("{} -> {suggs} ({note})", diag.pattern)
            }
            _ => format!("{} -> {suggs}", diag.pattern),
        };
        let message = escape_github_data(&raw_msg);

        let _ = writeln!(
            out,
            "::{cmd} file={file},line={},endLine={},col={},endColumn={},title={title}::{message}",
            entry.line, entry.end_line, entry.column, entry.end_column
        );
    }
    out
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifLog {
    #[serde(rename = "$schema")]
    schema: &'static str,
    version: &'static str,
    runs: Vec<SarifRun>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifRun {
    tool: SarifTool,
    column_kind: &'static str,
    results: Vec<SarifResult>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifTool {
    driver: SarifDriver,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifDriver {
    name: &'static str,
    version: &'static str,
    semantic_version: &'static str,
    information_uri: &'static str,
    rules: Vec<SarifRule>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifRule {
    id: String,
    name: String,
    short_description: SarifMessage,
    #[serde(skip_serializing_if = "Option::is_none")]
    full_description: Option<SarifMessage>,
    default_configuration: SarifRuleConfiguration,
    properties: SarifRuleProperties,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifRuleConfiguration {
    level: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifRuleProperties {
    tier: Tier,
    origin: Origin,
    fix: FixSafety,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifResult {
    rule_id: String,
    rule_index: usize,
    level: &'static str,
    message: SarifMessage,
    locations: Vec<SarifLocation>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifMessage {
    text: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifLocation {
    physical_location: SarifPhysicalLocation,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifPhysicalLocation {
    artifact_location: SarifArtifactLocation,
    region: SarifRegion,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifArtifactLocation {
    uri: String,
    uri_base_id: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifRegion {
    start_line: usize,
    start_column: usize,
    end_line: usize,
    end_column: usize,
    byte_offset: usize,
    byte_length: usize,
}

fn format_sarif(
    entries: &[DiagnosticEntry],
    rule_catalog: &HashMap<String, RuleInfo>,
) -> Result<String, CliError> {
    let mut rule_map: BTreeMap<String, SarifRule> = BTreeMap::new();

    for entry in entries {
        let diag = &entry.diagnostic;
        rule_map.entry(diag.rule_id.clone()).or_insert_with(|| {
            let info = rule_catalog.get(&diag.rule_id);
            let short_text = escape_sarif_message(&match info {
                Some(r) => format!("{} -> {}", r.pattern, format_suggestions_brief(&r.suggestions)),
                None => format!("{} -> {}", diag.pattern, format_suggestions_brief(&diag.suggestions)),
            });
            let full_description = info
                .and_then(|r| {
                    if r.note_status == NoteStatus::Verified {
                        r.note.clone()
                    } else {
                        None
                    }
                })
                .or_else(|| entry.verified_note.clone())
                .map(|text| SarifMessage {
                    text: escape_sarif_message(&text),
                });

            SarifRule {
                id: diag.rule_id.clone(),
                name: diag.rule_id.clone(),
                short_description: SarifMessage { text: short_text },
                full_description,
                default_configuration: SarifRuleConfiguration {
                    level: sarif_level(diag.severity),
                },
                properties: SarifRuleProperties {
                    tier: diag.tier,
                    origin: diag.origin,
                    fix: diag.fix,
                },
            }
        });
    }

    let mut rules = Vec::with_capacity(rule_map.len());
    let mut rule_indices = HashMap::with_capacity(rule_map.len());
    for (idx, (id, rule)) in rule_map.into_iter().enumerate() {
        rule_indices.insert(id, idx);
        rules.push(rule);
    }

    let results = entries
        .iter()
        .map(|entry| {
            let diag = &entry.diagnostic;
            let rule_index = rule_indices[&diag.rule_id];
            let suggs = format_suggestions_brief(&diag.suggestions);
            let msg_text = escape_sarif_message(&match &entry.verified_note {
                Some(note) if !note.is_empty() => format!("`{}` -> {suggs} ({note})", diag.pattern),
                _ => format!("`{}` -> {suggs}", diag.pattern),
            });
            SarifResult {
                rule_id: diag.rule_id.clone(),
                rule_index,
                level: sarif_level(diag.severity),
                message: SarifMessage { text: msg_text },
                locations: vec![SarifLocation {
                    physical_location: SarifPhysicalLocation {
                        artifact_location: SarifArtifactLocation {
                            uri: encode_sarif_uri(&entry.sarif_uri),
                            uri_base_id: "%SRCROOT%",
                        },
                        region: SarifRegion {
                            start_line: entry.line,
                            start_column: entry.column,
                            end_line: entry.end_line,
                            end_column: entry.end_column,
                            byte_offset: diag.span.start,
                            byte_length: diag.span.len(),
                        },
                    },
                }],
            }
        })
        .collect();

    let sarif = SarifLog {
        schema: "https://docs.oasis-open.org/sarif/sarif/v2.1.0/errata01/os/schemas/sarif-schema-2.1.0.json",
        version: "2.1.0",
        runs: vec![SarifRun {
            tool: SarifTool {
                driver: SarifDriver {
                    name: "honji",
                    version: honji_core::TOOL_VERSION,
                    semantic_version: honji_core::TOOL_VERSION,
                    information_uri: "https://github.com/K-Oxon/honji",
                    rules,
                },
            },
            column_kind: "unicodeCodePoints",
            results,
        }],
    };

    let mut json = serde_json::to_string_pretty(&sarif)
        .map_err(|err| CliError::Args(format!("failed to serialize SARIF output: {err}")))?;
    json.push('\n');
    Ok(json)
}

const fn sarif_level(sev: Severity) -> &'static str {
    match sev {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Info | Severity::Hint => "note",
    }
}

fn format_suggestions_brief(suggestions: &[Suggestion]) -> String {
    suggestions
        .iter()
        .map(|s| match (&s.reading, &s.gloss) {
            (Some(r), Some(g)) if !g.is_empty() => format!("{} ({r}: {g})", s.text),
            (_, Some(g)) if !g.is_empty() => format!("{} ({g})", s.text),
            _ => s.text.clone(),
        })
        .collect::<Vec<_>>()
        .join(" / ")
}

/// Escapes newlines, control characters, `%`, and `::` in error/warning text emitted when
/// `--format github` is active so stderr cannot inject workflow commands or split lines.
#[must_use]
pub fn escape_github_error(input: &str) -> String {
    let escaped = escape_github_data(input);
    escaped.replace("::", "%3A%3A")
}

fn escape_sarif_message(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '{' => out.push_str("{{"),
            '}' => out.push_str("}}"),
            c => out.push(c),
        }
    }
    out
}

fn escape_github_data(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '%' => out.push_str("%25"),
            '\r' => out.push_str("%0D"),
            '\n' => out.push_str("%0A"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{{{:04X}}}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

fn escape_github_property(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '%' => out.push_str("%25"),
            '\r' => out.push_str("%0D"),
            '\n' => out.push_str("%0A"),
            ':' => out.push_str("%3A"),
            ',' => out.push_str("%2C"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{{{:04X}}}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

fn escape_control_chars(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{{{:04X}}}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

fn sanitize_line_for_display(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\t' => out.push_str("    "),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

fn display_width(input: &str) -> usize {
    input
        .chars()
        .map(|ch| {
            let cp = ch as u32;
            if matches!(
                cp,
                0x1100..=0x115F
                    | 0x2E80..=0x303E
                    | 0x3040..=0x33FF
                    | 0x3400..=0x4DBF
                    | 0x4E00..=0x9FFF
                    | 0xF900..=0xFAFF
                    | 0xFE10..=0xFE6F
                    | 0xFF01..=0xFF60
                    | 0xFFE0..=0xFFE6
                    | 0x20000..=0x323AF
            ) {
                2
            } else {
                1
            }
        })
        .sum()
}

fn encode_sarif_uri(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for byte in path.bytes() {
        match byte {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'~'
            | b'/' => out.push(byte as char),
            b => {
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}
