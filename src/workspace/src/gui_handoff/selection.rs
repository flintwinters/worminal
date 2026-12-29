//! Viewport-local text selection carried only by GUI owner replacement.
use super::invalid;
use std::{collections::BTreeSet, io};
use worminal_protocol::{
    worp::events::MAX_CATALOG_TABS, Buffer, Payload, WORKSPACE_MAX_COLS, WORKSPACE_MAX_ROWS,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalSelection {
    pub tab: u32,
    pub columns: i32,
    pub rows: i32,
    pub scroll: i32,
    pub alternate: bool,
    pub first: [i32; 2],
    pub last: [i32; 2],
    pub rectangular: bool,
}

pub(super) fn write(
    selections: &[TerminalSelection],
    body: &mut Buffer,
    configuration: bool,
) -> io::Result<()> {
    if selections.len() > MAX_CATALOG_TABS {
        return Err(invalid());
    }
    body.put_u32(if configuration {
        0
    } else {
        selections.len() as u32
    })?;
    let mut tabs = BTreeSet::new();
    for selection in selections {
        if selection.tab == 0
            || !tabs.insert(selection.tab)
            || !(1..=WORKSPACE_MAX_COLS as i32).contains(&selection.columns)
            || !(1..=WORKSPACE_MAX_ROWS as i32).contains(&selection.rows)
            || selection.scroll < 0
            || [selection.first, selection.last].iter().any(|&[x, y]| {
                !(0..selection.columns).contains(&x) || !(0..selection.rows).contains(&y)
            })
            || selection.first[1] > selection.last[1]
            || ((selection.rectangular || selection.first[1] == selection.last[1])
                && selection.first[0] > selection.last[0])
        {
            return Err(invalid());
        }
        if !configuration {
            body.put_u32(selection.tab)?;
            for value in [
                selection.columns,
                selection.rows,
                selection.scroll,
                selection.first[0],
                selection.first[1],
                selection.last[0],
                selection.last[1],
            ] {
                body.put_u32(value as u32)?;
            }
            body.put_u32(u32::from(selection.alternate) | (u32::from(selection.rectangular) << 1))?;
        }
    }
    Ok(())
}

pub(super) fn read(body: &mut Payload<'_>) -> io::Result<Vec<TerminalSelection>> {
    let count = body.u32()? as usize;
    if count > MAX_CATALOG_TABS {
        return Err(invalid());
    }
    (0..count)
        .map(|_| {
            let tab = body.u32()?;
            let columns = body.u32()? as i32;
            let rows = body.u32()? as i32;
            let scroll = body.u32()? as i32;
            let first = [body.u32()? as i32, body.u32()? as i32];
            let last = [body.u32()? as i32, body.u32()? as i32];
            let flags = body.u32()?;
            if flags > 3 {
                return Err(invalid());
            }
            Ok(TerminalSelection {
                tab,
                columns,
                rows,
                scroll,
                first,
                last,
                alternate: flags & 1 != 0,
                rectangular: flags & 2 != 0,
            })
        })
        .collect()
}
