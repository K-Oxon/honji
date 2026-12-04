use honji_core::PosTag;

use super::{ImeEntry, sanitize_column, sanitize_comment, truncate_utf8_bytes};

const MAX_MOZC_COLUMN_BYTES: usize = 300;

/// Renders entries as a Google Japanese Input / Mozc 4-column TSV (UTF-8 without BOM, LF).
#[must_use]
pub(crate) fn render(
    entries: &[ImeEntry],
    no_comment_prefix: bool,
    suggest_only: bool,
    warnings: &mut Vec<String>,
) -> String {
    let mut out = String::new();
    for entry in entries {
        let reading = sanitize_column(&entry.reading);
        let word = sanitize_column(&entry.word);
        if reading.len() > MAX_MOZC_COLUMN_BYTES || word.len() > MAX_MOZC_COLUMN_BYTES {
            warnings.push(format!(
                "warning: skipped Google/Mozc entry `{reading}` -> `{word}` (exceeds {MAX_MOZC_COLUMN_BYTES}-byte UTF-8 column limit)"
            ));
            continue;
        }
        let pos = if suggest_only {
            "サジェストのみ"
        } else {
            map_pos(entry.pos)
        };
        let comment = format_comment(&entry.comment, no_comment_prefix);

        out.push_str(&reading);
        out.push('\t');
        out.push_str(&word);
        out.push('\t');
        out.push_str(pos);
        out.push('\t');
        out.push_str(&comment);
        out.push('\n');
    }
    out
}

const fn map_pos(pos: PosTag) -> &'static str {
    match pos {
        PosTag::Noun => "名詞",
        PosTag::Sahen => "名詞サ変",
        PosTag::AdjNa => "名詞形動",
        PosTag::Phrase | PosTag::Verb => "短縮よみ",
    }
}

fn format_comment(raw: &str, no_comment_prefix: bool) -> String {
    let clean = sanitize_comment(raw);
    if clean.is_empty() {
        return String::new();
    }
    let with_prefix = if no_comment_prefix {
        clean
    } else {
        format!("[honji] {clean}")
    };
    truncate_utf8_bytes(&with_prefix, MAX_MOZC_COLUMN_BYTES)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_google_tsv_with_and_without_options() {
        let entries = vec![ImeEntry {
            reading: "きそん".to_owned(),
            word: "毀損".to_owned(),
            pos: PosTag::Sahen,
            comment: "器物が壊れる意".to_owned(),
        }];
        assert_eq!(
            render(&entries, false, false, &mut Vec::new()),
            "きそん\t毀損\t名詞サ変\t[honji] 器物が壊れる意\n"
        );
        assert_eq!(
            render(&entries, true, true, &mut Vec::new()),
            "きそん\t毀損\tサジェストのみ\t器物が壊れる意\n"
        );
    }
}
