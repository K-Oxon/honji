use super::{ImeEntry, is_xml10_char, sanitize_column};

/// Renders entries as an Apple Property List XML 1.0 user dictionary (UTF-8, LF).
///
/// Notes and part-of-speech tags are intentionally omitted because macOS Text
/// Replacement `.plist` supports only `phrase` and `shortcut`.
#[must_use]
pub(crate) fn render(entries: &[ImeEntry]) -> String {
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <array>\n",
    );

    for entry in entries {
        let phrase = escape_xml(&sanitize_column(&entry.word));
        let shortcut = escape_xml(&sanitize_column(&entry.reading));
        out.push_str("  <dict>\n");
        out.push_str("    <key>phrase</key>\n");
        out.push_str("    <string>");
        out.push_str(&phrase);
        out.push_str("</string>\n");
        out.push_str("    <key>shortcut</key>\n");
        out.push_str("    <string>");
        out.push_str(&shortcut);
        out.push_str("</string>\n");
        out.push_str("  </dict>\n");
    }

    out.push_str("</array>\n</plist>\n");
    out
}

fn escape_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if !is_xml10_char(ch) || ch.is_control() {
            continue;
        }
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use honji_core::PosTag;

    use super::*;

    #[test]
    fn renders_valid_single_array_plist_and_escapes_xml() {
        let entries = vec![ImeEntry {
            reading: "かいざん".to_owned(),
            word: "改<竄>&".to_owned(),
            pos: PosTag::Sahen,
            comment: "ignored".to_owned(),
        }];
        let xml = render(&entries);
        assert_eq!(xml.matches("</array>").count(), 1);
        assert!(xml.contains("<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">"));
        assert!(xml.contains("<string>改&lt;竄&gt;&amp;</string>"));
        assert!(xml.contains("<string>かいざん</string>"));
        assert!(!xml.contains("ignored"));
    }
}
