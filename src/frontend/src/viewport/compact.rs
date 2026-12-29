use super::{Cell, Viewport};
use std::mem::{size_of, size_of_val};

struct Run {
    last: Cell,
    length: usize,
    literals: usize,
}

pub(super) struct Compact {
    runs: Box<[Run]>,
    runes: Box<[u32]>,
}

impl Viewport {
    pub(crate) fn compact(&mut self) {
        if self.cells.is_empty() {
            return;
        }
        let mut runs = Vec::new();
        let mut runes = Vec::new();
        for cells in self.cells.chunk_by(|a, b| {
            a.attributes == b.attributes
                && a.foreground == b.foreground
                && a.background == b.background
        }) {
            let last = cells[cells.len() - 1];
            let literals = cells
                .iter()
                .rposition(|cell| cell.rune != last.rune)
                .map_or(0, |i| i + 1);
            if (runs.len() + 1) * size_of::<Run>() + (runes.len() + literals) * size_of::<u32>()
                >= size_of_val(self.cells.as_slice())
            {
                return;
            }
            runs.push(Run {
                last,
                length: cells.len(),
                literals,
            });
            runes.extend(cells[..literals].iter().map(|cell| cell.rune));
        }
        self.compact = Some(Compact {
            runs: runs.into_boxed_slice(),
            runes: runes.into_boxed_slice(),
        });
        self.cells = Vec::new();
    }

    pub(crate) fn expand(&mut self) {
        let Some(compact) = self.compact.take() else {
            return;
        };
        let mut runes = compact.runes.iter();
        let mut cells = Vec::with_capacity(self.frame.columns as usize * self.frame.rows as usize);
        for run in &compact.runs {
            cells.extend(
                runes
                    .by_ref()
                    .take(run.literals)
                    .map(|&rune| Cell { rune, ..run.last }),
            );
            cells.resize(cells.len() + run.length - run.literals, run.last);
        }
        self.cells = cells;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::viewport::blank;
    use worminal_protocol::{Packet, WIRE_COPY_ROWS, WIRE_FRAME, WIRE_FRAME_FINISH};

    #[test]
    fn hidden_delta_preserves_styles_runes_and_untouched_rows() {
        let mut view = Viewport::new(80, 24).unwrap();
        let packet = |kind, values: &[u32]| Packet {
            kind,
            tab: 1,
            body: values.iter().flat_map(|x| x.to_be_bytes()).collect(),
        };
        let header = packet(WIRE_FRAME, &[80, 24, 0, 0, 0, 0]);
        let finish = packet(WIRE_FRAME_FINISH, &[]);
        view.packet(&header).unwrap();
        view.packet(&finish).unwrap();
        for (cell, rune) in view.cells.iter_mut().zip("hello界".chars()) {
            cell.rune = rune as u32;
            cell.background = 123;
        }
        view.cells[79].attributes = 1;
        let first = view.row(0).unwrap().to_vec();
        view.packet(&header).unwrap();
        view.compact();
        assert!(view.cells.is_empty());
        let packed = view.compact.as_ref().unwrap();
        assert_eq!(packed.runs.len(), 4);
        assert_eq!(packed.runes.len(), 5);
        view.packet(&packet(WIRE_COPY_ROWS, &[0, 1, 1])).unwrap();
        view.packet(&finish).unwrap();
        view.compact();
        view.expand();
        assert_eq!(view.row(0).unwrap(), first);
        assert_eq!(view.row(1).unwrap(), first);
        assert_eq!(view.row(2).unwrap(), [blank(); 80]);
    }

    #[test]
    fn alternating_styles_keep_the_smaller_flat_grid() {
        let mut view = Viewport::new(80, 24).unwrap();
        view.cells = (0..80 * 24)
            .map(|foreground| Cell {
                foreground,
                ..blank()
            })
            .collect();
        view.compact();
        assert!(view.compact.is_none());
        assert_eq!(view.cells.len(), 80 * 24);
    }
}
