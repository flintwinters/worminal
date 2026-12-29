//! One imported viewport. Frame deltas remain bounded and private until FRAME_FINISH.
use std::{io, ops::RangeInclusive, rc::Rc};
use worminal_engine::{Cell, Frame, Selection, SelectionBounds, SelectionRange};
use worminal_protocol::cell::{
    ATTR_BLINK, ATTR_WIDE, ATTR_WRAP, COLOR_DEFAULT_BACKGROUND, COLOR_DEFAULT_FOREGROUND,
};
use worminal_protocol::worp::events::{Event, EventKind};
use worminal_protocol::worp::v2_events;
use worminal_protocol::*;
use worminal_workspace::gui_handoff::TerminalSelection;

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid imported terminal frame",
    )
}
fn engine<T>(result: Result<T, worminal_engine::Error>) -> io::Result<T> {
    result.map_err(|error| io::Error::other(format!("selection engine: {}", error.0)))
}
fn blank() -> Cell {
    Cell {
        rune: u32::from(' '),
        attributes: 0,
        foreground: COLOR_DEFAULT_FOREGROUND,
        background: COLOR_DEFAULT_BACKGROUND,
    }
}
fn dimensions(columns: u32, rows: u32) -> io::Result<()> {
    if columns == 0 || columns > WORKSPACE_MAX_COLS || rows == 0 || rows > WORKSPACE_MAX_ROWS {
        Err(invalid())
    } else {
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Damage {
    pub full: bool,
    pub rows: Vec<usize>,
}
impl Damage {
    pub fn changed(&self) -> bool {
        self.full || !self.rows.is_empty()
    }
}

enum Operation {
    Span {
        row: usize,
        column: usize,
        cells: Vec<Cell>,
    },
    Copy {
        source: usize,
        destination: usize,
        count: usize,
    },
    Links {
        row: usize,
        runs: Rc<[LinkRun]>,
    },
}
struct Pending {
    frame: Frame,
    operations: Vec<Operation>,
    bytes: usize,
}
impl Pending {
    fn row_links(&mut self, row: u32, runs: &[LinkRun]) -> io::Result<()> {
        let row = row as usize;
        if row >= self.frame.rows as usize {
            return Err(invalid());
        }
        let mut next = 0;
        for run in runs {
            if run.column < next
                || run.count == 0
                || run.column >= self.frame.columns as u32
                || run.count > self.frame.columns as u32 - run.column
                || !(1..=LINK_URI_MAX).contains(&run.uri.len())
            {
                return Err(invalid());
            }
            next = run.column + run.count;
        }
        let payload = runs
            .iter()
            .map(|run| std::mem::size_of::<LinkRun>() + run.uri.len())
            .sum();
        self.push(
            Operation::Links {
                row,
                runs: runs.into(),
            },
            payload,
        )
    }
    fn push(&mut self, operation: Operation, payload: usize) -> io::Result<()> {
        let bytes = self
            .bytes
            .checked_add(std::mem::size_of::<Operation>() + payload)
            .ok_or_else(invalid)?;
        if bytes > MAX_PAYLOAD {
            return Err(invalid());
        }
        self.operations.push(operation);
        self.bytes = bytes;
        Ok(())
    }
}

pub struct Viewport {
    frame: Frame,
    cells: Vec<Cell>,
    /// Derived from committed cells so idle blink ticks never scan the screen.
    blinking: Vec<bool>,
    /// Link runs per row, allocated when the first non-empty run list arrives. Rc keeps row copies cheap.
    links: Vec<Rc<[LinkRun]>>,
    pending: Option<Pending>,
    live: bool,
    selection: Option<Selection>,
    selected: Vec<SelectionRange>,
    carried_selection: Option<TerminalSelection>,
}

impl Viewport {
    pub fn new(columns: u32, rows: u32) -> io::Result<Self> {
        dimensions(columns, rows)?;
        Ok(Self {
            frame: Frame {
                columns: columns as i32,
                rows: rows as i32,
                ..Frame::default()
            },
            cells: Vec::new(),
            blinking: Vec::new(),
            links: Vec::new(),
            pending: None,
            live: false,
            selection: None,
            selected: Vec::new(),
            carried_selection: None,
        })
    }
    pub fn frame(&self) -> Frame {
        self.frame
    }
    pub fn live(&self) -> bool {
        self.live
    }
    pub fn frame_pending(&self) -> bool {
        self.pending.is_some()
    }
    pub fn cells(&self) -> &[Cell] {
        &self.cells
    }
    pub fn row(&self, row: usize) -> Option<&[Cell]> {
        if row >= self.frame.rows as usize || self.cells.is_empty() {
            return None;
        }
        let first = row * self.frame.columns as usize;
        Some(&self.cells[first..first + self.frame.columns as usize])
    }
    pub fn row_blinks(&self, row: usize) -> bool {
        self.blinking.get(row).copied().unwrap_or(false)
    }
    pub fn selected(&self, column: usize, row: usize) -> bool {
        self.selected
            .get(row)
            .is_some_and(|range| column >= range.first as usize && column < range.end as usize)
    }
    /// Explicit OSC 8 target under a cell and its contiguous visible runs across rows.
    pub fn link_at(&self, column: usize, row: usize) -> Option<(&str, RangeInclusive<usize>)> {
        let columns = self.frame.columns as usize;
        let run = self.links.get(row)?.iter().find(|run| {
            (run.column as usize..(run.column + run.count) as usize).contains(&column)
        })?;
        let mut first = row * columns + run.column as usize;
        let mut end = first + run.count as usize;
        // ROW_LINKS splits a hyperlink into physical-row runs. Keep one hover binding for
        // adjoining segments with the same authoritative URI; never reconstruct it from labels.
        while first > 0 && first.is_multiple_of(columns) {
            let previous = self
                .links
                .get(first / columns - 1)
                .and_then(|runs| runs.last());
            let Some(previous) = previous.filter(|previous| {
                previous.column as usize + previous.count as usize == columns
                    && previous.uri == run.uri
            }) else {
                break;
            };
            first -= previous.count as usize;
        }
        while end.is_multiple_of(columns) {
            let next = self.links.get(end / columns).and_then(|runs| runs.first());
            let Some(next) = next.filter(|next| next.column == 0 && next.uri == run.uri) else {
                break;
            };
            end += next.count as usize;
        }
        Some((&run.uri, first..=end - 1))
    }
    pub fn release(&mut self) {
        self.live = false;
        self.pending = None;
        self.links.clear();
    }

    /// Compatibility entry point for consumers of the version-2 binding.
    pub fn packet(&mut self, packet: &Packet) -> io::Result<Option<Damage>> {
        let decoded = v2_events::decode(Packet {
            kind: packet.kind,
            tab: packet.tab,
            body: packet.body.clone(),
        });
        match decoded {
            Ok(Some(event)) => self.event(&event),
            Ok(None) => Ok(None),
            Err(error) => {
                self.pending = None;
                Err(error)
            }
        }
    }

    pub fn event(&mut self, event: &Event) -> io::Result<Option<Damage>> {
        let result = self.apply(event);
        // Malformed/incomplete deltas can never corrupt the last completely imported frame.
        if result.is_err() {
            self.pending = None;
        }
        result
    }

    fn apply(&mut self, event: &Event) -> io::Result<Option<Damage>> {
        match &event.kind {
            EventKind::FrameStart(frame) => {
                if self.pending.is_some() {
                    return Err(invalid());
                }
                frame.validate()?;
                self.pending = Some(Pending {
                    frame: Frame {
                        columns: frame.columns as i32,
                        rows: frame.rows as i32,
                        cursor_x: frame.cursor_x as i32,
                        cursor_y: frame.cursor_y as i32,
                        scroll: frame.scroll as i32,
                        alternate: i32::from(frame.alternate),
                        redraw_deadline: 0,
                    },
                    operations: Vec::new(),
                    bytes: 0,
                });
            }
            EventKind::Row { row, column, cells } => {
                let pending = self.pending.as_mut().ok_or_else(invalid)?;
                let row = *row as usize;
                let columns = pending.frame.columns as usize;
                let first = column.unwrap_or(0) as usize;
                let count = cells.len();
                if row >= pending.frame.rows as usize
                    || count == 0
                    || count > columns
                    || first > columns - count
                    || (column.is_none() && count != columns)
                {
                    return Err(invalid());
                }
                let cells = cells
                    .iter()
                    .map(|cell| Cell {
                        rune: cell.rune,
                        attributes: cell.attributes & u32::from(u16::MAX),
                        foreground: cell.foreground,
                        background: cell.background,
                    })
                    .collect();
                pending.push(
                    Operation::Span {
                        row,
                        column: first,
                        cells,
                    },
                    count * std::mem::size_of::<Cell>(),
                )?;
            }
            EventKind::CopyRows {
                source,
                destination,
                count,
            } => {
                let pending = self.pending.as_mut().ok_or_else(invalid)?;
                let (source, destination, count) =
                    (*source as usize, *destination as usize, *count as usize);
                let rows = pending.frame.rows as usize;
                if count == 0 || count > rows || source > rows - count || destination > rows - count
                {
                    return Err(invalid());
                }
                pending.push(
                    Operation::Copy {
                        source,
                        destination,
                        count,
                    },
                    // Bound work as well as storage: tiny moves must not defer unbounded copying.
                    count * pending.frame.columns as usize * std::mem::size_of::<Cell>(),
                )?;
            }
            EventKind::Links { row, runs } => self
                .pending
                .as_mut()
                .ok_or_else(invalid)?
                .row_links(*row, runs)?,
            EventKind::FrameFinish => return self.finish().map(Some),
            _ => {}
        }
        Ok(None)
    }

    fn finish(&mut self) -> io::Result<Damage> {
        let pending = self.pending.take().ok_or_else(invalid)?;
        let old = self.frame;
        let frame = pending.frame;
        let columns = frame.columns as usize;
        let rows = frame.rows as usize;
        let geometry = old.columns != frame.columns || old.rows != frame.rows;
        let full = self.cells.is_empty()
            || geometry
            || old.scroll != frame.scroll
            || old.alternate != frame.alternate
            || !self.live;
        // Configure the coordinate-only C selection before publishing new cells; it can reject no valid wire frame.
        if let Some(selection) = &mut self.selection {
            engine(selection.configure(&frame))?;
        }
        if self.cells.is_empty() || geometry {
            let mut resized = vec![blank(); columns * rows];
            for row in 0..rows.min(old.rows as usize) {
                if let Some(source) = self.row(row) {
                    let count = columns.min(source.len());
                    let destination = &mut resized[row * columns..(row + 1) * columns];
                    destination[..count].copy_from_slice(&source[..count]);
                    if old.columns != frame.columns {
                        destination[count - 1].attributes &= !ATTR_WRAP;
                    }
                    if destination[columns - 1].attributes & ATTR_WIDE != 0 {
                        destination[columns - 1] = blank();
                    }
                }
            }
            self.cells = resized;
            self.links.clear();
        }
        let mut damage = vec![false; rows];
        for operation in pending.operations {
            match operation {
                Operation::Span { row, column, cells } => {
                    let first = row * columns + column;
                    let target = &mut self.cells[first..first + cells.len()];
                    if target != cells {
                        target.copy_from_slice(&cells);
                        damage[row] = true;
                    }
                }
                Operation::Copy {
                    source,
                    destination,
                    count,
                } => {
                    // copy_within has the protocol's memmove semantics, including downward overlap.
                    self.cells.copy_within(
                        source * columns..(source + count) * columns,
                        destination * columns,
                    );
                    damage[destination..destination + count].fill(true);
                    if !self.links.is_empty() {
                        let moved = self.links[source..source + count].to_vec();
                        self.links[destination..destination + count].clone_from_slice(&moved);
                    }
                }
                Operation::Links { row, runs } => {
                    let current = self.links.get(row).map_or(&[][..], |runs| &runs[..]);
                    if *current != *runs {
                        if self.links.is_empty() {
                            self.links = vec![Rc::from([]); rows];
                        }
                        self.links[row] = runs;
                        damage[row] = true;
                    }
                }
            }
        }
        // Resize can retain/crop cells without row operations; moves can overlap and be followed
        // by spans. Derive from the final cells rather than individual wire operations.
        self.blinking.resize(rows, false);
        for (row, dirty) in damage.iter().enumerate() {
            if full || *dirty {
                self.blinking[row] = self.cells[row * columns..(row + 1) * columns]
                    .iter()
                    .any(|cell| cell.attributes & ATTR_BLINK != 0);
            }
        }
        // Cursor movement repaints rows without changing their blink attributes.
        if old.cursor_x != frame.cursor_x || old.cursor_y != frame.cursor_y {
            if let Some(row) = damage.get_mut(old.cursor_y as usize) {
                *row = true;
            }
            damage[frame.cursor_y as usize] = true;
        }
        self.frame = frame;
        self.live = true;
        self.commit_selection(&mut damage)?;
        Ok(Damage {
            full,
            rows: damage
                .iter()
                .enumerate()
                .filter_map(|(row, dirty)| dirty.then_some(row))
                .collect(),
        })
    }

    fn commit_selection(&mut self, damage: &mut [bool]) -> io::Result<()> {
        let carried = self.carried_selection.is_some();
        self.restore_carried_selection()?;
        if carried && self.carried_selection.is_none() {
            for row in self.selection_damage()?.rows {
                damage[row] = true;
            }
        } else if let Some(selection) = &mut self.selection {
            engine(selection.ranges(&mut self.selected))?;
        }
        Ok(())
    }

    pub fn selection_snapshot(&self, tab: u32) -> Option<TerminalSelection> {
        let bounds = match self.selection.as_ref().and_then(Selection::bounds) {
            Some(bounds) => bounds,
            None => return self.carried_selection,
        };
        let frame = self.frame;
        Some(TerminalSelection {
            tab,
            columns: frame.columns,
            rows: frame.rows,
            scroll: frame.scroll,
            alternate: frame.alternate != 0,
            first: [bounds.first_x, bounds.first_y],
            last: [bounds.last_x, bounds.last_y],
            rectangular: bounds.rectangular != 0,
        })
    }

    pub fn carry_selection(&mut self, selection: TerminalSelection) -> io::Result<Damage> {
        self.carried_selection = Some(selection);
        self.restore_carried_selection()?;
        self.selection_damage()
    }

    fn restore_carried_selection(&mut self) -> io::Result<()> {
        let Some(saved) = self.carried_selection else {
            return Ok(());
        };
        let frame = self.frame;
        if !self.live
            || self.pending.is_some()
            || (
                frame.columns,
                frame.rows,
                frame.scroll,
                frame.alternate != 0,
            ) != (saved.columns, saved.rows, saved.scroll, saved.alternate)
        {
            return Ok(());
        }
        let mut selection = engine(Selection::new(&frame))?;
        engine(selection.restore(&SelectionBounds {
            first_x: saved.first[0],
            first_y: saved.first[1],
            last_x: saved.last[0],
            last_y: saved.last[1],
            rectangular: i32::from(saved.rectangular),
        }))?;
        self.selection = Some(selection);
        self.carried_selection = None;
        Ok(())
    }

    pub fn select(
        &mut self,
        column: i32,
        row: i32,
        start: bool,
        snap: i32,
        rectangular: bool,
        done: bool,
    ) -> io::Result<Damage> {
        self.carried_selection = None;
        if self.cells.is_empty() {
            self.cells = vec![blank(); self.frame.columns as usize * self.frame.rows as usize];
        }
        if self.selection.is_none() {
            self.selection = Some(engine(Selection::new(&self.frame))?);
        }
        let selection = self.selection.as_mut().unwrap();
        engine(selection.select(&self.cells, column, row, start, snap, rectangular, done))?;
        self.selection_damage()
    }
    pub fn select_all(&mut self) -> io::Result<Damage> {
        self.select(0, 0, true, 2, false, false)?;
        self.select(
            self.frame.columns - 1,
            self.frame.rows - 1,
            false,
            0,
            false,
            true,
        )
    }
    pub fn clear_selection(&mut self) -> io::Result<Damage> {
        self.carried_selection = None;
        if let Some(selection) = &mut self.selection {
            engine(selection.clear())?;
        }
        self.selection_damage()
    }
    fn selection_damage(&mut self) -> io::Result<Damage> {
        let mut ranges = Vec::new();
        if let Some(selection) = &mut self.selection {
            engine(selection.ranges(&mut ranges))?;
        }
        let rows = (0..self.frame.rows as usize)
            .filter(|row| self.selected.get(*row) != ranges.get(*row))
            .collect();
        self.selected = ranges;
        Ok(Damage { full: false, rows })
    }
    pub fn selection_text(&mut self) -> io::Result<Vec<u8>> {
        match &mut self.selection {
            Some(selection) => engine(selection.text(&self.cells)),
            None => Ok(Vec::new()),
        }
    }
}
