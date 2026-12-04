use serde::{Deserialize, Serialize};

use crate::model::ByteSpan;

/// Zero-indexed UTF-16 range and line/column coordinates for JS and LSP consumers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Utf16Range {
    pub start_offset: usize,
    pub end_offset: usize,
    pub start_line: usize,
    pub start_column: usize,
    pub end_line: usize,
    pub end_column: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LineEntry {
    start_byte: usize,
    content_end_byte: usize,
    start_utf16: usize,
    content_end_utf16: usize,
    start_char: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Checkpoint {
    byte: usize,
    utf16: usize,
    char_idx: usize,
}

const CHECKPOINT_STRIDE_BYTES: usize = 64;

/// Single-pass line and UTF-8 / UTF-16 / Unicode-scalar coordinate index.
///
/// Recognizes `\r\n`, `\n`, and standalone `\r` as line breaks, preserves any
/// leading UTF-8 BOM (`\uFEFF`) in offsets, and supports `O(log N)` random
/// lookups even on files with very long single lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineIndex {
    text: String,
    lines: Vec<LineEntry>,
    checkpoints: Vec<Checkpoint>,
    total_utf16: usize,
    total_chars: usize,
}

impl LineIndex {
    /// Builds a coordinate index over `text` in a single `O(N)` pass.
    #[must_use]
    pub fn new(text: &str) -> Self {
        let bytes = text.as_bytes();
        let mut lines = Vec::new();
        let mut checkpoints = Vec::with_capacity(bytes.len() / CHECKPOINT_STRIDE_BYTES + 1);
        checkpoints.push(Checkpoint {
            byte: 0,
            utf16: 0,
            char_idx: 0,
        });

        let mut cur_line_start_byte = 0usize;
        let mut cur_line_start_utf16 = 0usize;
        let mut cur_line_start_char = 0usize;

        let mut i = 0usize;
        let mut utf16_off = 0usize;
        let mut char_off = 0usize;
        let mut next_cp = CHECKPOINT_STRIDE_BYTES;

        while i < bytes.len() {
            if i >= next_cp {
                checkpoints.push(Checkpoint {
                    byte: i,
                    utf16: utf16_off,
                    char_idx: char_off,
                });
                next_cp = i + CHECKPOINT_STRIDE_BYTES;
            }

            let b = bytes[i];
            if b == b'\r' {
                let content_end_byte = i;
                let content_end_utf16 = utf16_off;
                if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                    i += 2;
                    utf16_off += 2;
                    char_off += 2;
                } else {
                    i += 1;
                    utf16_off += 1;
                    char_off += 1;
                }
                lines.push(LineEntry {
                    start_byte: cur_line_start_byte,
                    content_end_byte,
                    start_utf16: cur_line_start_utf16,
                    content_end_utf16,
                    start_char: cur_line_start_char,
                });
                cur_line_start_byte = i;
                cur_line_start_utf16 = utf16_off;
                cur_line_start_char = char_off;
            } else if b == b'\n' {
                let content_end_byte = i;
                let content_end_utf16 = utf16_off;
                i += 1;
                utf16_off += 1;
                char_off += 1;
                lines.push(LineEntry {
                    start_byte: cur_line_start_byte,
                    content_end_byte,
                    start_utf16: cur_line_start_utf16,
                    content_end_utf16,
                    start_char: cur_line_start_char,
                });
                cur_line_start_byte = i;
                cur_line_start_utf16 = utf16_off;
                cur_line_start_char = char_off;
            } else if b < 0x80 {
                i += 1;
                utf16_off += 1;
                char_off += 1;
            } else {
                let ch = text[i..].chars().next().expect("valid UTF-8 char");
                i += ch.len_utf8();
                utf16_off += ch.len_utf16();
                char_off += 1;
            }
        }

        lines.push(LineEntry {
            start_byte: cur_line_start_byte,
            content_end_byte: bytes.len(),
            start_utf16: cur_line_start_utf16,
            content_end_utf16: utf16_off,
            start_char: cur_line_start_char,
        });

        Self {
            text: text.to_owned(),
            lines,
            checkpoints,
            total_utf16: utf16_off,
            total_chars: char_off,
        }
    }

    /// Total number of physical lines in the indexed text (at least 1).
    #[must_use]
    pub fn line_count(&self) -> usize {
        self.lines.len()
    }

    /// Returns the UTF-8 byte span `[start, end)` for 0-indexed physical line `line`
    /// excluding its trailing line terminator, or `None` if `line` is out of range.
    #[must_use]
    pub fn line_content_span(&self, line: usize) -> Option<ByteSpan> {
        self.lines
            .get(line)
            .map(|entry| ByteSpan::new(entry.start_byte, entry.content_end_byte))
    }

    /// Returns the 0-indexed physical line index containing `byte_offset`.
    #[must_use]
    pub fn line_of_byte(&self, byte_offset: usize) -> usize {
        let clamped = self.clamp_to_char_boundary(byte_offset);
        let idx = self.lines.partition_point(|l| l.start_byte <= clamped);
        idx.saturating_sub(1)
    }

    /// Converts a UTF-8 `ByteSpan` into 0-indexed UTF-16 offsets and line/column coordinates.
    #[must_use]
    pub fn utf16_range(&self, span: ByteSpan) -> Utf16Range {
        let start = span.start.min(span.end);
        let end = span.end.max(span.start);
        let (start_line, start_column) = self.utf16_pos(start);
        let (end_line, end_column) = self.utf16_pos(end);
        let start_offset = self.byte_to_utf16_and_char(start).0;
        let end_offset = self.byte_to_utf16_and_char(end).0;
        Utf16Range {
            start_offset,
            end_offset,
            start_line,
            start_column,
            end_line,
            end_column,
        }
    }

    /// Returns 1-indexed `(line, column)` where `column` counts Unicode scalar values.
    ///
    /// Offsets inside a line terminator (such as between `\r` and `\n`) clamp to the
    /// line's content end column.
    #[must_use]
    pub fn char_pos(&self, byte_offset: usize) -> (usize, usize) {
        let clamped = self.clamp_to_char_boundary(byte_offset);
        let line_idx = self.line_of_byte(clamped);
        let entry = &self.lines[line_idx];
        let clamped_on_line = clamped.min(entry.content_end_byte);
        let (_, char_off) = self.byte_to_utf16_and_char(clamped_on_line);
        let col = char_off.saturating_sub(entry.start_char);
        (line_idx + 1, col + 1)
    }

    /// Returns 0-indexed `(line, column)` where `column` counts UTF-16 code units.
    ///
    /// Offsets inside a line terminator (such as between `\r` and `\n`) clamp to the
    /// line's content end column so `(line, column)` round-trips with `utf16_pos_to_byte`.
    #[must_use]
    pub fn utf16_pos(&self, byte_offset: usize) -> (usize, usize) {
        let clamped = self.clamp_to_char_boundary(byte_offset);
        let line_idx = self.line_of_byte(clamped);
        let entry = &self.lines[line_idx];
        let clamped_on_line = clamped.min(entry.content_end_byte);
        let (utf16_off, _) = self.byte_to_utf16_and_char(clamped_on_line);
        let col = utf16_off.saturating_sub(entry.start_utf16);
        (line_idx, col)
    }

    /// Maps an absolute 0-indexed UTF-16 code unit offset to a UTF-8 byte offset.
    ///
    /// Returns `None` if `utf16_offset` exceeds the document length or points inside
    /// a surrogate pair.
    #[must_use]
    pub fn utf16_offset_to_byte(&self, utf16_offset: usize) -> Option<usize> {
        if utf16_offset > self.total_utf16 {
            return None;
        }
        if utf16_offset == self.total_utf16 {
            return Some(self.text.len());
        }
        let cp_idx = self
            .checkpoints
            .partition_point(|cp| cp.utf16 <= utf16_offset)
            .saturating_sub(1);
        let cp = self.checkpoints[cp_idx];
        let mut byte = cp.byte;
        let mut cur_utf16 = cp.utf16;
        for ch in self.text[byte..].chars() {
            if cur_utf16 == utf16_offset {
                return Some(byte);
            }
            if cur_utf16 > utf16_offset {
                // Target offset fell on the trailing surrogate of a non-BMP char.
                return None;
            }
            cur_utf16 += ch.len_utf16();
            byte += ch.len_utf8();
        }
        if cur_utf16 == utf16_offset {
            Some(byte)
        } else {
            None
        }
    }

    /// Maps a 0-indexed `(line, utf16_col)` position (as used by LSP) to a UTF-8 byte offset.
    ///
    /// Out-of-range lines clamp to EOF, out-of-range columns clamp to the line's
    /// content end, and positions inside a surrogate pair snap to the character start.
    #[must_use]
    pub fn utf16_pos_to_byte(&self, line: usize, utf16_col: usize) -> usize {
        let Some(entry) = self.lines.get(line) else {
            return self.text.len();
        };
        let target_utf16 =
            (entry.start_utf16.saturating_add(utf16_col)).min(entry.content_end_utf16);
        let cp_idx = self
            .checkpoints
            .partition_point(|cp| cp.utf16 <= target_utf16)
            .saturating_sub(1);
        let cp = self.checkpoints[cp_idx];
        let (mut byte, mut cur_utf16) = if cp.byte >= entry.start_byte {
            (cp.byte, cp.utf16)
        } else {
            (entry.start_byte, entry.start_utf16)
        };
        for ch in self.text[byte..entry.content_end_byte].chars() {
            let next_utf16 = cur_utf16 + ch.len_utf16();
            if cur_utf16 == target_utf16 || next_utf16 > target_utf16 {
                return byte;
            }
            cur_utf16 = next_utf16;
            byte += ch.len_utf8();
        }
        byte
    }

    fn clamp_to_char_boundary(&self, byte_offset: usize) -> usize {
        let mut b = byte_offset.min(self.text.len());
        while b > 0 && !self.text.is_char_boundary(b) {
            b -= 1;
        }
        b
    }

    fn byte_to_utf16_and_char(&self, byte_offset: usize) -> (usize, usize) {
        let target = self.clamp_to_char_boundary(byte_offset);
        if target == self.text.len() {
            return (self.total_utf16, self.total_chars);
        }
        let cp_idx = self
            .checkpoints
            .partition_point(|cp| cp.byte <= target)
            .saturating_sub(1);
        let cp = self.checkpoints[cp_idx];
        let mut utf16 = cp.utf16;
        let mut chars = cp.char_idx;
        for ch in self.text[cp.byte..target].chars() {
            utf16 += ch.len_utf16();
            chars += 1;
        }
        (utf16, chars)
    }
}
