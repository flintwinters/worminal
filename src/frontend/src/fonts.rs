use crate::paint::Font;
use std::cell::Cell;

thread_local! {
    /// The part of the zoom already written to `worminal.yaml`'s `font.size`: a process started from that file
    /// begins at zero zoom again, so a window handoff carries only what is not saved.
    static SAVED_ZOOM: Cell<f64> = const { Cell::new(0.0) };
}
pub fn saved_zoom() -> f64 {
    SAVED_ZOOM.get()
}
pub fn set_saved_zoom(zoom: f64) {
    SAVED_ZOOM.set(zoom);
}

/// One immutable pattern per window; zoom invalidates its shared metrics and description.
pub struct Fonts {
    pattern: Option<String>,
    zoom: f64,
    cached: Option<Font>,
    last_selection: i64,
    selection_generation: u64,
}
impl Fonts {
    pub fn new(pattern: Option<String>, zoom: f64) -> Self {
        Self {
            pattern,
            zoom,
            cached: None,
            last_selection: 0,
            selection_generation: 0,
        }
    }
    pub fn resolve(&mut self, layout: &pango::Layout) -> Font {
        let font = self
            .cached
            .get_or_insert_with(|| Font::resolve(layout, self.pattern.as_deref(), self.zoom));
        font.apply(layout);
        font.clone()
    }
    pub fn set_zoom(&mut self, zoom: f64) {
        self.zoom = zoom;
        self.cached = None;
    }
    pub fn zoom(&self) -> f64 {
        self.zoom
    }
    pub fn selection_allowance(&mut self, now: i64, interval: i64) -> bool {
        self.selection_generation = self.selection_generation.wrapping_add(1);
        let allowed = self.last_selection == 0 || now - self.last_selection >= interval;
        self.last_selection = now;
        allowed
    }
    pub fn selection_generation(&self) -> u64 {
        self.selection_generation
    }
}
