//! Detect URLs and local paths in visible text for hover and activation.
use std::{ops::RangeInclusive, path::Path};
use worminal_engine::Cell;
use worminal_protocol::cell::{ATTR_WDUMMY, ATTR_WRAP};

const LIMIT: usize = 8192;
const QUOTES: [char; 3] = ['"', '\'', '`'];

fn link_char(rune: u32) -> Option<char> {
    char::from_u32(rune).filter(|character| {
        !character.is_whitespace()
            && !character.is_control()
            && !matches!(character, '<' | '>')
            && !QUOTES.contains(character)
    })
}
fn url_prefix(text: &[char]) -> bool {
    [
        &['h', 't', 't', 'p', ':', '/', '/'][..],
        &['h', 't', 't', 'p', 's', ':', '/', '/'],
        &['f', 'i', 'l', 'e', ':', '/', '/'],
    ]
    .iter()
    .any(|prefix| text.len() > prefix.len() && text.starts_with(prefix))
}
/// Length of a URL candidate after dropping sentence punctuation and unmatched closing brackets.
fn without_trailing_punctuation(text: &[char]) -> usize {
    let mut end = text.len();
    while end > 0 && matches!(text[end - 1], '.' | ',' | ';' | ':' | '!' | '?') {
        end -= 1;
    }
    if end == 0 || !matches!(text[end - 1], ')' | ']' | '}') {
        return end;
    }
    // Maintain balances while trimming: rescanning for each closer makes long suffixes quadratic.
    let mut balances = [0i32; 3];
    for character in &text[..end] {
        match character {
            '(' => balances[0] += 1,
            ')' => balances[0] -= 1,
            '[' => balances[1] += 1,
            ']' => balances[1] -= 1,
            '{' => balances[2] += 1,
            '}' => balances[2] -= 1,
            _ => {}
        }
    }
    while end > 0 {
        let closes = match text[end - 1] {
            '.' | ',' | ';' | ':' | '!' | '?' => true,
            ')' => balances[0] < 0,
            ']' => balances[1] < 0,
            '}' => balances[2] < 0,
            _ => false,
        };
        if !closes {
            break;
        }
        match text[end - 1] {
            ')' => balances[0] += 1,
            ']' => balances[1] += 1,
            '}' => balances[2] += 1,
            _ => {}
        }
        end -= 1;
    }
    end
}

/// The logical line around a click: wrapped and application-broken rows joined into one text.
struct Grid<'a> {
    cells: &'a [Cell],
    columns: usize,
    rows: usize,
}
/// Link-character text of a logical line, the row-major cell index of each character, and the
/// character index under the click.
struct Span {
    text: Vec<char>,
    positions: Vec<usize>,
    clicked: usize,
}
impl Grid<'_> {
    fn line(&self, index: usize) -> &[Cell] {
        &self.cells[index * self.columns..(index + 1) * self.columns]
    }
    fn wrapped(&self, index: usize) -> bool {
        self.line(index)[self.columns - 1].attributes & ATTR_WRAP != 0
    }
    fn indent(&self, index: usize) -> usize {
        self.line(index)
            .iter()
            .take_while(|cell| cell.rune == u32::from(b' '))
            .count()
    }
    fn broken(&self, index: usize) -> bool {
        let edge = &self.line(index)[self.columns - 1];
        edge.attributes & ATTR_WDUMMY == 0
            && link_char(edge.rune).is_some()
            && self
                .line(index + 1)
                .get(self.indent(index + 1))
                .is_some_and(|cell| link_char(cell.rune).is_some())
    }
    fn continues(&self, index: usize) -> bool {
        index + 1 < self.rows && (self.wrapped(index) || self.broken(index))
    }
    /// Rows of the logical line containing `row`.
    fn extent(&self, row: usize) -> RangeInclusive<usize> {
        let mut first = row;
        while first > 0 && self.continues(first - 1) {
            first -= 1;
        }
        let mut last = row;
        while self.continues(last) {
            last += 1;
        }
        first..=last
    }
    fn span(&self, column: usize, row: usize) -> Option<Span> {
        let rows = self.extent(row);
        let mut span = Span {
            text: Vec::new(),
            positions: Vec::new(),
            clicked: 0,
        };
        let mut clicked = None;
        for index in rows.clone() {
            let cells = self.line(index);
            let mut width = self.columns;
            if !self.continues(index) {
                while width > 0 && cells[width - 1].rune == u32::from(b' ') {
                    width -= 1;
                }
            }
            let skip = if index > *rows.start() && !self.wrapped(index - 1) {
                self.indent(index)
            } else {
                0
            };
            if index == row && column < skip {
                return None;
            }
            for (position, cell) in cells[..width].iter().enumerate().skip(skip) {
                let dummy = cell.attributes & ATTR_WDUMMY != 0;
                if index == row && position == column {
                    clicked = span.text.len().checked_sub(usize::from(dummy));
                }
                if dummy {
                    continue;
                }
                if span.text.len() == LIMIT - 1 {
                    return None;
                }
                span.text.push(char::from_u32(cell.rune).unwrap_or(' '));
                span.positions.push(index * self.columns + position);
            }
            if index == row && column >= width {
                return None;
            }
        }
        span.clicked = clicked?;
        Some(span)
    }
}

fn path_token(text: &[char]) -> bool {
    if matches!(
        text,
        ['/', ..] | ['~', '/', ..] | ['.', '/', ..] | ['.', '.', '/', ..]
    ) {
        return true;
    }
    let Some(slash) = text.iter().position(|&c| c == '/') else {
        return false;
    };
    slash > 0
        && text[..slash]
            .iter()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
        && text[slash + 1..].iter().any(|&c| c == '.' || c == '/')
}

fn token(text: &[char], clicked: usize) -> Option<(std::ops::Range<usize>, bool)> {
    for quote in QUOTES {
        let Some(open) = text[..clicked].iter().rposition(|&c| c == quote) else {
            continue;
        };
        let Some(close) = text[clicked..].iter().position(|&c| c == quote) else {
            continue;
        };
        let range = open + 1..clicked + close;
        let name = &text[range.clone()];
        if close > 0 && path_token(name) && !name.iter().any(|c| c.is_control()) {
            return Some((range, true));
        }
    }
    link_char(text[clicked] as u32)?;
    let mut start = clicked;
    while start > 0 && link_char(text[start - 1] as u32).is_some() {
        start -= 1;
    }
    let mut end = clicked + 1;
    while end < text.len() && link_char(text[end] as u32).is_some() {
        end += 1;
    }
    let mut path_start = start;
    while path_start < end && matches!(text[path_start], '(' | '[' | '{') {
        path_start += 1;
    }
    let path = path_token(&text[path_start..end]);
    if path {
        start = path_start;
    } else {
        // Explicit URLs can follow punctuation or labels. Paths must start the token.
        while start < end && !url_prefix(&text[start..end]) {
            start += 1;
        }
    }
    if start == end || clicked < start {
        return None;
    }
    let end = without_trailing_punctuation(&text[start..end]) + start;
    (clicked < end).then_some((start..end, path))
}

fn uri(target: String, path: bool, directory: Option<&Path>) -> Option<String> {
    if !path {
        return Some(target);
    }
    let path = match target.strip_prefix("~/") {
        Some(relative) => glib::home_dir().join(relative.trim_start_matches('/')),
        None if target.starts_with('/') => target.into(),
        None => directory?.join(
            target
                .strip_prefix("./")
                .unwrap_or(&target)
                .trim_start_matches('/'),
        ),
    };
    Some(glib::filename_to_uri(path, None).ok()?.into())
}

/// The URL under (column, row) in a row-major cell grid, following wrapped rows, and the
/// row-major cell indices it covers.
///
/// Full-screen applications (Ink, curses) break long URLs with their own newlines, so those rows
/// carry no ATTR_WRAP. A row whose last column holds a URL character continues into a following
/// row that starts, after any indentation, with a URL character. The continuation's indentation
/// is skipped.
pub fn at(
    cells: &[Cell],
    columns: usize,
    column: usize,
    row: usize,
    directory: Option<&Path>,
) -> Option<(String, RangeInclusive<usize>)> {
    let rows = cells.len().checked_div(columns).unwrap_or(0);
    if column >= columns || row >= rows {
        return None;
    }
    let index = row * columns + column;
    let cell = &cells[index];
    let could_be_quoted = || {
        cells[row * columns..index]
            .iter()
            .rev()
            .any(|cell| char::from_u32(cell.rune).is_some_and(|c| QUOTES.contains(&c)))
            || (row > 0 && cells[row * columns - 1].attributes & ATTR_WRAP != 0)
    };
    if cell.attributes & ATTR_WDUMMY == 0 && link_char(cell.rune).is_none() && !could_be_quoted() {
        return None;
    }
    let span = Grid {
        cells,
        columns,
        rows,
    }
    .span(column, row)?;
    let (range, path) = token(&span.text, span.clicked)?;
    let last = span.positions[range.end - 1];
    let wide = last % columns + 1 < columns && cells[last + 1].attributes & ATTR_WDUMMY != 0;
    let first = span.positions[range.start];
    let target = span.text[range].iter().collect();
    Some((
        uri(target, path, directory)?,
        first..=last + usize::from(wide),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn trimming_balances_matches_the_scalar_rule() {
        fn scalar(text: &[char]) -> usize {
            let mut end = text.len();
            while end > 0 {
                let trim = match text[end - 1] {
                    '.' | ',' | ';' | ':' | '!' | '?' => true,
                    close @ (')' | ']' | '}') => {
                        let open = match close {
                            ')' => '(',
                            ']' => '[',
                            _ => '{',
                        };
                        text[..end].iter().fold(0i32, |n, c| {
                            n + i32::from(*c == open) - i32::from(*c == close)
                        }) < 0
                    }
                    _ => false,
                };
                if !trim {
                    break;
                }
                end -= 1;
            }
            end
        }
        let alphabet = ['x', '(', ')', '[', ']', '{', '}', '.'];
        for encoded in 0..8usize.pow(5) {
            let text: Vec<_> = (0..5).map(|n| alphabet[(encoded >> (3 * n)) & 7]).collect();
            assert_eq!(
                without_trailing_punctuation(&text),
                scalar(&text),
                "{text:?}"
            );
        }
        let text: Vec<_> = "http://example/x"
            .chars()
            .chain(std::iter::repeat_n(')', 8000))
            .collect();
        assert_eq!(without_trailing_punctuation(&text), 16);
    }
    fn grid(rows: &[&str], columns: usize, wrap: &[usize]) -> Vec<Cell> {
        let mut cells = Vec::new();
        for (index, row) in rows.iter().enumerate() {
            let mut line: Vec<Cell> = row
                .chars()
                .chain(std::iter::repeat(' '))
                .take(columns)
                .map(|c| Cell {
                    rune: c as u32,
                    attributes: 0,
                    foreground: 0,
                    background: 0,
                })
                .collect();
            if wrap.contains(&index) {
                line[columns - 1].attributes |= ATTR_WRAP;
            }
            cells.extend(line);
        }
        cells
    }
    fn url(cells: &[Cell], columns: usize, column: usize, row: usize) -> Option<String> {
        at(cells, columns, column, row, None).map(|(url, _)| url)
    }

    #[test]
    fn separators_are_rejected_but_wide_dummy_cells_keep_their_link() {
        let mut cells = grid(&["http://a/界x"], 20, &[]);
        cells.insert(
            10,
            Cell {
                rune: 0,
                attributes: ATTR_WDUMMY,
                foreground: 0,
                background: 0,
            },
        );
        cells.truncate(20);
        assert_eq!(url(&cells, 20, 10, 0).as_deref(), Some("http://a/界x"));
        for separator in [' ', '\t', '\0', '<', '>', '"', '\'', '`'] {
            cells[10].attributes = 0;
            cells[10].rune = separator as u32;
            assert_eq!(at(&cells, 20, 10, 0, None), None, "{separator:?}");
        }
    }

    #[test]
    fn quoted_and_relative_paths_use_the_source_directory() {
        let directory = Some(Path::new("/work"));
        for (line, column, path) in [
            ("src/main.rs", 5, "/work/src/main.rs"),
            ("./file", 3, "/work/file"),
            ("../out/log", 2, "/work/../out/log"),
            (r#""./a file's name""#, 12, "/work/a file's name"),
            ("'./a b.txt'", 4, "/work/a b.txt"),
            (".//notes", 4, "/work/notes"),
        ] {
            let cells = grid(&[line], 32, &[]);
            assert_eq!(at(&cells, 32, column, 0, None), None);
            let (uri, _) = at(&cells, 32, column, 0, directory).unwrap();
            assert_eq!(glib::filename_from_uri(&uri).unwrap().0, Path::new(path));
        }
    }

    #[test]
    fn finds_absolute_and_home_relative_paths_at_token_starts() {
        let cells = grid(
            &["see (/var/é#?%.txt), ~/notes relative/not-a-link /"],
            60,
            &[],
        );
        assert_eq!(
            at(&cells, 60, 10, 0, None),
            Some(("file:///var/%C3%A9%23%3F%25.txt".into(), 5..=17))
        );
        let home_notes = glib::filename_to_uri(glib::home_dir().join("notes"), None).unwrap();
        assert_eq!(url(&cells, 60, 24, 0).as_deref(), Some(home_notes.as_str()));
        assert_eq!(url(&cells, 60, 34, 0), None);
        assert_eq!(url(&cells, 60, 49, 0).as_deref(), Some("file:///"));

        let wrapped = grid(&["/var/long", "-name"], 9, &[0]);
        assert_eq!(
            at(&wrapped, 9, 2, 1, None),
            Some(("file:///var/long-name".into(), 0..=13))
        );
    }
    #[test]
    fn finds_urls_trims_punctuation_and_follows_wrapped_rows() {
        let cells = grid(&["see (https://a.example/x_(y)).", "plain text"], 32, &[]);
        assert_eq!(
            url(&cells, 32, 10, 0).as_deref(),
            Some("https://a.example/x_(y)")
        );
        assert_eq!(url(&cells, 32, 0, 0), None);
        assert_eq!(
            url(&cells, 32, 29, 0),
            None,
            "trailing punctuation is not the link"
        );
        assert_eq!(url(&cells, 32, 2, 1), None);
        let cells = grid(&["wrote file:///home/u/a.txt."], 27, &[]);
        assert_eq!(
            url(&cells, 27, 8, 0).as_deref(),
            Some("file:///home/u/a.txt")
        );
        assert_eq!(url(&cells, 32, 31, 0), None, "blank tail is not the link");
        let cells = grid(&["go http://wrap.exa", "mple/path now"], 18, &[0]);
        assert_eq!(
            url(&cells, 18, 1, 1).as_deref(),
            Some("http://wrap.example/path")
        );
        assert_eq!(
            url(&cells, 18, 5, 0).as_deref(),
            Some("http://wrap.example/path")
        );
        assert_eq!(
            at(&cells, 18, 1, 1, None).map(|(_, span)| span),
            Some(3..=26),
            "span crosses the wrap"
        );
        let cells = grid(&["go http://brok", "en.example/p ok"], 14, &[]);
        assert_eq!(
            url(&cells, 14, 4, 0).as_deref(),
            Some("http://broken.example/p"),
            "application line break"
        );
        assert_eq!(
            url(&cells, 14, 3, 1).as_deref(),
            Some("http://broken.example/p")
        );
        let cells = grid(&["  http://inde", "  nted.ex now"], 13, &[]);
        assert_eq!(
            url(&cells, 13, 2, 1).as_deref(),
            Some("http://indented.ex"),
            "indented continuation"
        );
        assert_eq!(
            url(&cells, 13, 0, 1),
            None,
            "the continuation's indentation is not the link"
        );
        let cells = grid(&["see http://short.example", "next line"], 30, &[]);
        assert_eq!(
            url(&cells, 30, 6, 0).as_deref(),
            Some("http://short.example"),
            "short rows do not join"
        );
        let cells = grid(&["http:// x"], 9, &[]);
        assert_eq!(url(&cells, 9, 2, 0), None, "a bare scheme is not a link");
    }
}
