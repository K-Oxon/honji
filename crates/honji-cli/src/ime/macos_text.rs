use honji_core::PosTag;

use super::{ImeEntry, sanitize_column};

const MAX_READING_CHARS: usize = 32;
const MAX_WORD_CHARS: usize = 64;
const MAX_LINE_CHARS: usize = 127;

/// Renders entries as a macOS Japanese IM additional dictionary text file (`よみ,単語,品詞`, LF).
#[must_use]
pub(crate) fn render(entries: &[ImeEntry], warnings: &mut Vec<String>) -> String {
    let mut out = String::new();
    for entry in entries {
        let raw_reading = sanitize_column(&entry.reading);
        let raw_word = sanitize_column(&entry.word);
        if raw_reading.chars().count() > MAX_READING_CHARS {
            warnings.push(format!(
                "warning: skipped macOS text entry `{raw_reading}` -> `{raw_word}` (reading exceeds {MAX_READING_CHARS}-character limit)"
            ));
            continue;
        }
        if raw_word.chars().count() > MAX_WORD_CHARS {
            warnings.push(format!(
                "warning: skipped macOS text entry `{raw_reading}` -> `{raw_word}` (word exceeds {MAX_WORD_CHARS}-character limit)"
            ));
            continue;
        }

        let reading = escape_csv(&raw_reading);
        let word = escape_csv(&raw_word);
        let pos = map_pos(entry.pos);
        let line = format!("{reading},{word},{pos}");
        if line.chars().count() > MAX_LINE_CHARS {
            warnings.push(format!(
                "warning: skipped macOS text entry `{raw_reading}` -> `{raw_word}` (line exceeds {MAX_LINE_CHARS}-character limit)"
            ));
            continue;
        }
        out.push_str(&line);
        out.push('\n');
    }
    out
}

const fn map_pos(pos: PosTag) -> &'static str {
    match pos {
        PosTag::Noun => "普通名詞",
        PosTag::Sahen => "サ変名詞",
        PosTag::AdjNa => "形容動詞",
        PosTag::Phrase | PosTag::Verb => "その他すべての品詞",
    }
}

fn escape_csv(field: &str) -> String {
    if field.contains([',', '"', '\n', '\r', ' ']) {
        let mut out = String::with_capacity(field.len() + 2);
        out.push('"');
        for ch in field.chars() {
            if ch == '"' {
                out.push_str("\"\"");
            } else {
                out.push(ch);
            }
        }
        out.push('"');
        out
    } else {
        field.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_macos_additional_dictionary_csv() {
        let entries = vec![
            ImeEntry {
                reading: "きそん".to_owned(),
                word: "毀損".to_owned(),
                pos: PosTag::Sahen,
                comment: "note".to_owned(),
            },
            ImeEntry {
                reading: "めいよきそん".to_owned(),
                word: "名誉毀損".to_owned(),
                pos: PosTag::Noun,
                comment: String::new(),
            },
        ];
        let csv = render(&entries, &mut Vec::new());
        assert_eq!(csv, "きそん,毀損,サ変名詞\nめいよきそん,名誉毀損,普通名詞\n");
    }
}
