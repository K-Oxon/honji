use honji_core::PosTag;

use super::{ImeEntry, sanitize_column};

/// Renders entries as a macOS Japanese IM additional dictionary text file (`よみ,単語,品詞`, LF).
#[must_use]
pub(crate) fn render(entries: &[ImeEntry]) -> String {
    let mut out = String::new();
    for entry in entries {
        let reading = escape_csv(&sanitize_column(&entry.reading));
        let word = escape_csv(&sanitize_column(&entry.word));
        let pos = map_pos(entry.pos);
        out.push_str(&reading);
        out.push(',');
        out.push_str(&word);
        out.push(',');
        out.push_str(pos);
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
    if field.contains([',', '"', '\n', '\r']) {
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
        let csv = render(&entries);
        assert_eq!(csv, "きそん,毀損,サ変名詞\nめいよきそん,名誉毀損,普通名詞\n");
    }
}
