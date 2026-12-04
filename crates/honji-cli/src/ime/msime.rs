use honji_core::PosTag;

use super::{ImeEntry, sanitize_column, sanitize_comment, truncate_chars};

const MAX_COMMENT_CHARS: usize = 128;

/// Renders entries as a Microsoft IME text dictionary (UTF-16LE with BOM `FF FE`, CRLF).
#[must_use]
pub(crate) fn render(entries: &[ImeEntry], no_comment_prefix: bool) -> Vec<u8> {
    let mut text = String::from("!Microsoft IME Dictionary Tool\r\n");

    for entry in entries {
        let reading = sanitize_column(&entry.reading);
        if reading.starts_with('!') {
            continue;
        }
        let word = sanitize_column(&entry.word);
        let pos = map_pos(entry.pos);
        let comment = format_comment(&entry.comment, no_comment_prefix);

        text.push_str(&reading);
        text.push('\t');
        text.push_str(&word);
        text.push('\t');
        text.push_str(pos);
        text.push('\t');
        text.push_str(&comment);
        text.push_str("\r\n");
    }

    let mut out = Vec::with_capacity(2 + text.len() * 2);
    out.push(0xFF);
    out.push(0xFE);
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

const fn map_pos(pos: PosTag) -> &'static str {
    match pos {
        PosTag::Noun => "名詞",
        PosTag::Sahen => "さ変名詞",
        PosTag::AdjNa => "形動名詞",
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
    truncate_chars(&with_prefix, MAX_COMMENT_CHARS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_utf16le_with_bom_and_crlf() {
        let entries = vec![ImeEntry {
            reading: "きそん".to_owned(),
            word: "毀損".to_owned(),
            pos: PosTag::Sahen,
            comment: "注記".to_owned(),
        }];
        let bytes = render(&entries, false);
        assert_eq!(&bytes[..2], &[0xFF, 0xFE]);
        let (chunks, rem) = bytes[2..].as_chunks::<2>();
        assert!(rem.is_empty());
        let units: Vec<u16> = chunks
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        let decoded = String::from_utf16(&units).unwrap();
        assert_eq!(
            decoded,
            "!Microsoft IME Dictionary Tool\r\nきそん\t毀損\tさ変名詞\t[honji] 注記\r\n"
        );
    }
}
