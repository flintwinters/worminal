use serde::{Deserialize, Serialize};
use std::{cell::Cell, collections::BTreeMap};

pub const PANEL_COUNT: usize = 2;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sidebar {
    pub files: BTreeMap<u32, FileScroll>,
    pub panels: [Cursor; PANEL_COUNT],
    pub width: Option<i32>,
    pub selected: Option<usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileScroll {
    pub directory: Vec<u8>,
    pub top: Cell<usize>,
    pub command_top: Cell<usize>,
}

/// The selected row and the first visible one, independent of GTK.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cursor {
    pub selected: usize,
    pub top: usize,
}
impl Cursor {
    /// Keep the selection inside `count` rows and on screen among `visible` ones.
    pub fn clamp(&mut self, count: usize, visible: usize) {
        if count == 0 {
            *self = Self::default();
            return;
        }
        self.selected = self.selected.min(count - 1);
        let visible = visible.max(1);
        if self.selected < self.top {
            self.top = self.selected;
        } else if self.selected >= self.top.saturating_add(visible) {
            self.top = self.selected + 1 - visible;
        }
        self.top = self.top.min(count.saturating_sub(visible));
    }
    pub fn step(&mut self, delta: isize, count: usize, visible: usize) {
        self.selected = self.selected.saturating_add_signed(delta);
        self.clamp(count, visible);
    }
    pub fn jump(&mut self, end: bool, count: usize, visible: usize) {
        self.selected = if end { count.saturating_sub(1) } else { 0 };
        self.clamp(count, visible);
    }
}
