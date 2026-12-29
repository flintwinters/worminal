use super::*;
use core::ops::Range;

pub const FRAME_OVERHEAD: usize = 2 * HEADER_BYTES + 6 * size_of::<u32>();
pub const ROW_OVERHEAD: usize = HEADER_BYTES + size_of::<u32>();

#[derive(Debug, PartialEq, Eq)]
pub enum Change {
    Unchanged,
    Full,
    Span(Range<usize>),
}

pub fn compare(previous: &[u8], current: &[u8], features: u32) -> Change {
    if previous == current {
        return Change::Unchanged;
    }
    let cell = WIRE_CELL_BYTES as usize;
    if features & WIRE_FEATURE_ROW_SPAN == 0
        || previous.len() != current.len()
        || !current.len().is_multiple_of(cell)
    {
        return Change::Full;
    }
    let mut pairs = current.chunks_exact(cell).zip(previous.chunks_exact(cell));
    let first = pairs.position(|(a, b)| a != b).unwrap();
    let trailing = pairs.rev().take_while(|(a, b)| a == b).count();
    let range = first * cell..current.len() - trailing * cell;
    if range.len() + 4 < current.len() {
        Change::Span(range)
    } else {
        Change::Full
    }
}

#[derive(Clone, Copy)]
pub struct Viewport<'a> {
    pub state: FrameState,
    pub cells: &'a [u8],
}

impl Viewport<'_> {
    pub fn append(
        self,
        output: &mut impl Output,
        tab: u32,
        previous: Option<Self>,
        features: u32,
    ) -> io::Result<()> {
        self.state.validate()?;
        let width = self.state.columns as usize * WIRE_CELL_BYTES as usize;
        if self.cells.len() != width * self.state.rows as usize {
            return Err(invalid("Invalid viewport size"));
        }
        let baseline = previous.filter(|old| {
            old.state.columns == self.state.columns
                && old.state.rows == self.state.rows
                && old.cells.len() == self.cells.len()
        });
        if baseline.is_none() {
            output.reserve(FRAME_OVERHEAD + self.state.rows as usize * (ROW_OVERHEAD + width))?;
        }
        append_frame(output, tab, FrameRef::Start(self.state))?;
        for (row, current) in self.cells.chunks_exact(width).enumerate() {
            let before = baseline.map(|old| &old.cells[row * width..(row + 1) * width]);
            append_row(output, tab, row as u32, before, current, features)?;
        }
        append_frame(output, tab, FrameRef::Finish)
    }
}

pub fn append_row(
    output: &mut impl Output,
    tab: u32,
    row: u32,
    previous: Option<&[u8]>,
    current: &[u8],
    features: u32,
) -> io::Result<()> {
    let span = match previous.map_or(Change::Full, |old| compare(old, current, features)) {
        Change::Unchanged => return Ok(()),
        Change::Span(range) => Some(range),
        Change::Full => None,
    };
    append_span(output, tab, row, current, span)
}

#[inline]
pub fn append_span(
    output: &mut impl Output,
    tab: u32,
    row: u32,
    current: &[u8],
    span: Option<Range<usize>>,
) -> io::Result<()> {
    let cell = WIRE_CELL_BYTES as usize;
    if current.len() > WORKSPACE_MAX_COLS as usize * cell || !current.len().is_multiple_of(cell) {
        return Err(invalid("Invalid Worp row"));
    }
    let (column, cells) = match span {
        Some(range) if range.start.is_multiple_of(cell) => (
            Some((range.start / cell) as u32),
            current
                .get(range)
                .ok_or_else(|| invalid("Invalid Worp span"))?,
        ),
        Some(_) => return Err(invalid("Unaligned Worp span")),
        None => (None, current),
    };
    append_frame(output, tab, FrameRef::Row { row, column, cells })
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Move {
    pub source: usize,
    pub destination: usize,
    pub count: usize,
}

pub fn best_move(
    old: &[u64],
    now: &[u64],
    changed: &[bool],
    matches: impl Fn(usize, usize) -> bool,
) -> Option<Move> {
    if old.len() != now.len()
        || old.len() != changed.len()
        || old.len() > WORKSPACE_MAX_ROWS as usize
    {
        return None;
    }
    let mut best = None;
    let mut best_score = 1;
    let rows = old.len() as isize;
    for shift in 1 - rows..rows {
        if shift == 0 {
            continue;
        }
        let (mut run, mut score) = (0, 0);
        for row in 0..rows {
            let from = row + shift;
            if from < 0 || from >= rows || now[row as usize] != old[from as usize] {
                run = 0;
                score = 0;
                continue;
            }
            run += 1;
            score += usize::from(changed[row as usize]);
            if score > best_score
                || (score == best_score && best.is_some_and(|m: Move| run > m.count))
            {
                best_score = score;
                let destination = row as usize + 1 - run;
                best = Some(Move {
                    source: (destination as isize + shift) as usize,
                    destination,
                    count: run,
                });
            }
        }
    }
    best.filter(|m| (0..m.count).all(|offset| matches(m.source + offset, m.destination + offset)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn moved_rows_require_exact_equality() {
        let old = [1, 2, 3];
        let new = [2, 3, 4];
        let candidate = |equal| best_move(&old, &new, &[true; 3], |_, _| equal);
        assert_eq!(
            candidate(true),
            Some(Move {
                source: 1,
                destination: 0,
                count: 2
            })
        );
        assert_eq!(candidate(false), None);
    }
    #[test]
    fn only_changed_cells_travel_when_negotiated() {
        let old = [0; 48];
        let mut new = old;
        new[31] = 1;
        assert_eq!(compare(&old, &old, 0), Change::Unchanged);
        assert_eq!(compare(&old, &new, 0), Change::Full);
        assert_eq!(
            compare(&old, &new, WIRE_FEATURE_ROW_SPAN),
            Change::Span(16..32)
        );
        let mut storage = [0; 40];
        let mut out = Writer::new(&mut storage);
        append_row(&mut out, 1, 0, Some(&old), &new, WIRE_FEATURE_ROW_SPAN).unwrap();
        assert_eq!(&out.bytes()[20..24], &1u32.to_be_bytes());
        assert_eq!(&out.bytes()[24..], &new[16..32]);
    }
}
