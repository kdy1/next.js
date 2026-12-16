use unicode_width::UnicodeWidthChar;

/// A 1-based line and a 0-based display column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineCol {
    pub line: u32,
    /// The column in display cells, computed like `swc_common::Loc::col_display`.
    pub column: u32,
}

/// Converts byte offsets to lines and display columns with the same rules as
/// `swc_common::SourceMap::lookup_char_pos`.
pub(crate) struct SourcePositions<'a> {
    source: &'a str,
    /// Byte offsets of the line starts. `\r\n`, `\r`, and `\n` end a line.
    line_starts: Vec<u32>,
}

impl<'a> SourcePositions<'a> {
    pub fn new(source: &'a str) -> Self {
        let bytes = source.as_bytes();
        let mut line_starts = vec![0];
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'\r' if bytes.get(i + 1) == Some(&b'\n') => {
                    line_starts.push((i + 2) as u32);
                    i += 2;
                    continue;
                }
                b'\r' | b'\n' => line_starts.push((i + 1) as u32),
                _ => {}
            }
            i += 1;
        }
        Self {
            source,
            line_starts,
        }
    }

    /// Returns the 1-based line of `pos`.
    pub fn line(&self, pos: u32) -> u32 {
        self.line_index(pos) as u32 + 1
    }

    pub fn lookup(&self, pos: u32) -> LineCol {
        let index = self.line_index(pos);
        let line_start = self.line_starts[index] as usize;
        let end = (pos as usize).clamp(line_start, self.source.len());
        let column = self
            .source
            .get(line_start..end)
            .map_or(0, |line| line.chars().map(column_width).sum::<usize>());
        LineCol {
            line: index as u32 + 1,
            column: column as u32,
        }
    }

    fn line_index(&self, pos: u32) -> usize {
        self.line_starts
            .partition_point(|&start| start <= pos)
            .saturating_sub(1)
    }
}

/// The number of columns that `swc_common` counts for a character in
/// `col_display`.
///
/// `swc_common` counts UTF-16 code units, then replaces the count of each
/// character whose display width is not 1 with its display width: tabs are 4
/// cells, control characters are 0 cells, and other characters use
/// `unicode-width`. So a character outside the BMP that is 2 cells wide counts
/// as 3 columns.
fn column_width(c: char) -> usize {
    let width = match c {
        '\t' => 4,
        c if (c as u32) < 32 => 0,
        c if (c as u32) < 127 => 1,
        c => c.width().unwrap_or(0),
    };
    c.len_utf16() - 1 + width
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_and_columns() {
        let positions = SourcePositions::new("a\nbc\r\nd\re\t宽f\n\u{1F600}g");
        assert_eq!(positions.lookup(0), LineCol { line: 1, column: 0 });
        assert_eq!(positions.lookup(3), LineCol { line: 2, column: 1 });
        assert_eq!(positions.lookup(6), LineCol { line: 3, column: 0 });
        assert_eq!(positions.lookup(8), LineCol { line: 4, column: 0 });
        // `\t` is 4 cells and `宽` is 2 cells wide.
        let f = "a\nbc\r\nd\re\t宽".len() as u32;
        assert_eq!(positions.lookup(f), LineCol { line: 4, column: 7 });
        assert_eq!(positions.line(f), 4);
        // `swc_common` counts the 2 UTF-16 code units of `😀`, minus 1, plus
        // its 2 cells.
        let g = "a\nbc\r\nd\re\t宽f\n\u{1F600}".len() as u32;
        assert_eq!(positions.lookup(g), LineCol { line: 5, column: 3 });
    }
}
