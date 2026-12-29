//! A viewport baseline describes queued bytes, never merely observed engine state.
use crate::{
    queue::Queue,
    state::{core, Screen},
};
use std::{borrow::Cow, io};
use worminal_engine::{Cell, Engine, Frame};
use worminal_protocol::worp::{
    events::{FrameRef, FrameState},
    v2_events,
};
use worminal_protocol::{
    encode_link_runs, link_runs, Buffer, HEADER_BYTES, WIRE_CELL_BYTES, WIRE_FEATURE_COPY_ROWS,
    WIRE_FEATURE_ROW_LINKS,
};
#[cfg(test)]
use worminal_protocol::{
    WIRE_COPY_ROWS, WIRE_FEATURE_ROW_SPAN, WIRE_FRAME, WIRE_FRAME_FINISH, WIRE_ROW, WIRE_ROW_LINKS,
    WIRE_ROW_SPAN,
};

fn same_frame(a: Frame, b: Frame) -> bool {
    (
        a.columns,
        a.rows,
        a.cursor_x,
        a.cursor_y,
        a.scroll,
        a.alternate,
    ) == (
        b.columns,
        b.rows,
        b.cursor_x,
        b.cursor_y,
        b.scroll,
        b.alternate,
    )
}

#[cfg(test)]
#[path = "frame_tests.rs"]
mod tests;

use worminal_protocol::master::delta::{
    append_span, best_move, compare, Change, Move, Viewport, FRAME_OVERHEAD, ROW_OVERHEAD,
};

fn row_hash(bytes: &[u8]) -> u64 {
    use std::hash::{DefaultHasher, Hasher};
    // Hash each whole slice instead of serially multiplying for every wire byte.
    let mut hash = DefaultHasher::new();
    hash.write(bytes);
    hash.finish()
}

fn find_move(before: &[u8], current: &[Option<Cow<'_, [u8]>>], width: usize) -> Option<Move> {
    // Clean rows already exist in the baseline. Borrow them during move detection
    // instead of allocating and copying each row solely for the search.
    let row_bytes = |row: usize| {
        current[row]
            .as_deref()
            .unwrap_or(&before[row * width..(row + 1) * width])
    };
    let changed: Vec<_> = current
        .iter()
        .enumerate()
        .map(|(row, bytes)| {
            bytes
                .as_deref()
                .is_some_and(|bytes| before[row * width..(row + 1) * width] != *bytes)
        })
        .collect();
    let count = current.len().saturating_sub(1);
    if changed[..count]
        .iter()
        .filter(|&&different| different)
        .nth(1)
        .is_some()
        && (0..count).all(|row| row_bytes(row) == &before[(row + 1) * width..(row + 2) * width])
    {
        return Some(Move {
            source: 1,
            destination: 0,
            count,
        });
    }
    let old: Vec<_> = before.chunks_exact(width).map(row_hash).collect();
    let now: Vec<_> = current
        .iter()
        .enumerate()
        .map(|(row, bytes)| bytes.as_deref().map_or(old[row], row_hash))
        .collect();
    best_move(&old, &now, &changed, |source, destination| {
        before[source * width..(source + 1) * width] == *row_bytes(destination)
    })
}

struct Update {
    row: usize,
    bytes: Option<Vec<u8>>,
    span: Option<std::ops::Range<usize>>,
}

struct Plan {
    frame: Frame,
    full: bool,
    movement: Option<Move>,
    updates: Vec<Update>,
    /// Rows whose encoded link runs differ from the baseline (after the move); empty = clear.
    links: Option<Vec<(usize, Vec<u8>)>>,
    bytes: Vec<u8>,
}

enum Prepared {
    Held,
    Unchanged,
    Changed(Plan),
}
#[derive(Debug, PartialEq)]
pub(crate) enum Outcome {
    Held,
    Unchanged,
    Sent,
}

impl Screen {
    fn encode_rows(
        &self,
        engine: &mut Engine,
        dirty: &[bool],
        width: usize,
        reusable: bool,
        search_move: bool,
    ) -> io::Result<Vec<Option<Cow<'_, [u8]>>>> {
        let mut current = Vec::with_capacity(dirty.len());
        let mut cells: Vec<Cell> = Vec::new();
        let mut encoded = Vec::new();
        for (row, dirty) in dirty.iter().enumerate() {
            // A full request still sends every row, but clean rows already have authoritative
            // encoded bytes. Damage and dimension changes invalidate reuse; held full claims clear
            // the baseline. Link runs are refreshed separately because capability changes may expose them.
            let payload = if reusable && !dirty {
                None
            } else {
                core(engine.row(row as i32, &mut cells))?;
                encoded.clear();
                encoded.try_reserve_exact(width).map_err(io::Error::other)?;
                for cell in &cells {
                    let fields = worminal_protocol::cell::Cell {
                        rune: cell.rune,
                        attributes: cell.attributes,
                        foreground: cell.foreground,
                        background: cell.background,
                    }
                    .wire();
                    encoded.extend_from_slice(fields.as_flattened());
                }
                let next = self.bytes.get((row + 1) * width..(row + 2) * width);
                if let Some(bytes) = next.filter(|bytes| search_move && encoded == *bytes) {
                    Some(Cow::Borrowed(bytes))
                } else {
                    Some(Cow::Owned(std::mem::take(&mut encoded)))
                }
            };
            current.push(payload);
        }
        Ok(current)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "frame preparation is one ordered pass over damaged rows"
    )]
    fn prepare(
        &self,
        engine: &mut Engine,
        tab: u32,
        full: bool,
        features: u32,
        reply: bool,
        now: i64,
    ) -> io::Result<Prepared> {
        let frame = core(engine.frame(now))?;
        if frame.redraw_deadline != 0 {
            return Ok(Prepared::Held);
        }
        let width = frame.columns as usize * WIRE_CELL_BYTES as usize;
        let rows = frame.rows as usize;
        let links = features & WIRE_FEATURE_ROW_LINKS != 0;
        let full = full
            || self.frame.columns != frame.columns
            || self.bytes.len() != width * rows
            || (links && self.links.len() != rows);
        let reusable = self.frame.columns == frame.columns && self.bytes.len() == width * rows;
        let mut dirty = Vec::with_capacity(rows);
        let mut dirty_count = 0;
        for row in 0..frame.rows {
            let changed = core(engine.row_dirty(row))?;
            dirty_count += usize::from(changed);
            dirty.push(changed);
        }
        let state = FrameState {
            columns: frame.columns as u32,
            rows: frame.rows as u32,
            cursor_x: frame.cursor_x as u32,
            cursor_y: frame.cursor_y as u32,
            scroll: frame.scroll as u32,
            alternate: frame.alternate != 0,
        };
        if full && reusable && dirty_count == 0 && !links {
            let mut output = Buffer::default();
            Viewport {
                state,
                cells: &self.bytes,
            }
            .append(&mut output, tab, None, features)?;
            return Ok(Prepared::Changed(Plan {
                frame,
                full,
                movement: None,
                updates: Vec::new(),
                links: None,
                bytes: output.into_bytes(),
            }));
        }
        let search_move = !full
            && features & WIRE_FEATURE_COPY_ROWS != 0
            && dirty_count >= 3
            && dirty_count * 2 >= rows;
        let current = self.encode_rows(engine, &dirty, width, reusable, search_move)?;
        let movement = search_move
            .then(|| find_move(&self.bytes, &current, width))
            .flatten();
        let mut updates = Vec::with_capacity(if full { rows } else { dirty_count });
        let mut link_updates = Vec::new();
        let mut ids = Vec::new();
        for (row, bytes) in current.into_iter().enumerate() {
            if !full && !dirty[row] {
                continue;
            }
            let baseline_row = movement
                .filter(|m| (m.destination..m.destination + m.count).contains(&row))
                .map_or(row, |m| m.source + row - m.destination);
            // Links are compared with the same moved baseline as cells: the view copies link rows
            // with cell rows, so a scroll resends no URIs. A link-only change keeps its own list
            // because it has no differing cell for the span code below.
            if links {
                let any = core(engine.row_link_ids(row as i32, &mut ids))?;
                let runs = if any {
                    link_runs(&ids, |id| engine.link_uri(id))
                } else {
                    Vec::new()
                };
                let runs = encode_link_runs(&runs)?;
                if full || runs != self.links[baseline_row] {
                    link_updates.push((row, runs));
                }
            }
            let row_bytes = bytes
                .as_deref()
                .unwrap_or_else(|| &self.bytes[row * width..(row + 1) * width]);
            let span = if full {
                None
            } else {
                let baseline = &self.bytes[baseline_row * width..(baseline_row + 1) * width];
                match compare(baseline, row_bytes, features) {
                    Change::Unchanged => continue,
                    Change::Full => None,
                    Change::Span(span) => Some(span),
                }
            };
            updates.push(Update {
                row,
                bytes: bytes.map(Cow::into_owned),
                span,
            });
        }
        if !full
            && movement.is_none()
            && updates.is_empty()
            && link_updates.is_empty()
            && same_frame(frame, self.frame)
            && !reply
        {
            core(engine.clean())?;
            return Ok(Prepared::Unchanged);
        }
        let mut output = Buffer::default();
        let row_bytes: usize = updates
            .iter()
            .map(|update| ROW_OVERHEAD + update.span.as_ref().map_or(width, |span| 4 + span.len()))
            .sum();
        let link_bytes: usize = link_updates
            .iter()
            .map(|(_, runs)| HEADER_BYTES + 4 + runs.len())
            .sum();
        output.reserve(
            FRAME_OVERHEAD
                + row_bytes
                + link_bytes
                + movement.as_ref().map_or(0, |_| HEADER_BYTES + 12),
        )?;
        v2_events::append_frame(&mut output, tab, FrameRef::Start(state))?;
        if let Some(movement) = movement {
            v2_events::append_frame(
                &mut output,
                tab,
                FrameRef::CopyRows {
                    source: movement.source as u32,
                    destination: movement.destination as u32,
                    count: movement.count as u32,
                },
            )?;
        }
        for update in &updates {
            let bytes = update
                .bytes
                .as_deref()
                .unwrap_or_else(|| &self.bytes[update.row * width..(update.row + 1) * width]);
            append_span(
                &mut output,
                tab,
                update.row as u32,
                bytes,
                update.span.clone(),
            )?;
        }
        for (row, runs) in &link_updates {
            v2_events::append_frame(
                &mut output,
                tab,
                FrameRef::Links {
                    row: *row as u32,
                    runs,
                },
            )?;
        }
        v2_events::append_frame(&mut output, tab, FrameRef::Finish)?;
        Ok(Prepared::Changed(Plan {
            frame,
            full,
            movement,
            updates,
            links: links.then_some(link_updates),
            bytes: output.into_bytes(),
        }))
    }

    fn commit(&mut self, plan: Plan, output: &mut Queue, engine: &mut Engine) -> io::Result<()> {
        // This is the only publication point: a rejected queue leaves both damage and baseline intact.
        // replicate owns preparation through commit, excluding feeds/resizes between them.
        output.append_owned(plan.bytes)?;
        let width = plan.frame.columns as usize * WIRE_CELL_BYTES as usize;
        if plan.full {
            self.bytes.resize(width * plan.frame.rows as usize, 0);
        }
        if let Some(m) = plan.movement {
            self.bytes.copy_within(
                m.source * width..(m.source + m.count) * width,
                m.destination * width,
            );
        }
        for update in plan.updates {
            if let Some(bytes) = update.bytes {
                self.bytes[update.row * width..(update.row + 1) * width].copy_from_slice(&bytes);
            }
        }
        if let Some(updates) = plan.links {
            if plan.full {
                self.links = vec![Vec::new(); plan.frame.rows as usize];
            }
            if let Some(m) = plan.movement {
                let moved = self.links[m.source..m.source + m.count].to_vec();
                self.links[m.destination..m.destination + m.count].clone_from_slice(&moved);
            }
            for (row, runs) in updates {
                self.links[row] = runs;
            }
        }
        self.frame = plan.frame;
        core(engine.clean())
    }

    pub fn replicate_encoded(
        &mut self,
        engine: &mut Engine,
        output: &mut Queue,
        tab: u32,
        full: bool,
        features: u32,
        reply: bool,
        now: i64,
    ) -> io::Result<Outcome> {
        match self.prepare(engine, tab, full, features, reply, now)? {
            Prepared::Held => {
                if full {
                    self.bytes.clear();
                    self.links.clear();
                }
                Ok(Outcome::Held)
            }
            Prepared::Unchanged => Ok(Outcome::Unchanged),
            Prepared::Changed(plan) => {
                self.commit(plan, output, engine)?;
                Ok(Outcome::Sent)
            }
        }
    }
}
