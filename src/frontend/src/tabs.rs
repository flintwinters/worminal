//! The one-cell Cairo strip shares terminal fonts/colors. Tabs wrap onto further rows in daemon order; drawing and hit testing share the row placement.
use crate::{
    fonts::Fonts,
    graphics_ffi,
    layout::Target,
    paint::{self, Metrics, Palette},
};
use gtk::{gdk, prelude::*};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use worminal_protocol::cell::{COLOR_DEFAULT_BACKGROUND as BG, COLOR_DEFAULT_FOREGROUND as FG};
use worminal_protocol::{ATTENTION_DONE, ATTENTION_FAILED};
pub use worminal_workspace::tab_view::Tab;
use worminal_workspace::tab_view::{self, Placement};

/// What the strip asks of the window. A tab is selected when its button is released, so a drag that
/// starts on it leaves the panes it is dragged over on screen.
pub struct Actions {
    pub select: Box<dyn Fn(u32)>,
    pub close: Box<dyn Fn(u32)>,
    /// Dropped within its own strip: `moved(dragged, slot)` asks to move it there.
    pub moved: Box<dyn Fn(u32, Slot)>,
    /// Where outside its own strip a drop of `dragged` at this strip position would land, if anywhere.
    pub locate: Box<dyn Fn(u32, f64, f64) -> Option<Landing>>,
    /// The landing to mark while a drag hovers it; `None` clears the mark.
    pub hover: Box<dyn Fn(Option<Landing>)>,
    pub land: Box<dyn Fn(u32, Landing)>,
    /// The dragged tab to draw under the pointer; `None` when the drag ends.
    pub ghost: Box<dyn Fn(Option<Ghost>)>,
    /// The star of a tab was pressed.
    pub star: Box<dyn Fn(u32)>,
}
/// A place in a strip beside one of its tabs, marked by a line on that side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slot {
    pub tab: u32,
    pub after: bool,
}
/// Where a tab dragged out of its own strip lands: in another pane's strip, or on a pane's content, whose
/// middle moves it into that pane and whose edges split it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Landing {
    Strip { pane: u32, slot: Slot },
    Content(Target),
}
/// A dragged tab's image, whose top-left sits at `x`, `y` in strip coordinates.
pub struct Ghost {
    pub image: cairo::ImageSurface,
    pub x: f64,
    pub y: f64,
}
/// A primary-button press on a tab. It becomes a reorder or a split once the pointer travels past `DRAG_SLOP`.
struct Drag {
    id: u32,
    x: f64,
    y: f64,
    active: bool,
    /// Where in its own strip the dragged tab goes if released now.
    over: Option<Slot>,
    /// Where outside its own strip the dragged tab goes if released now; it wins over `over`.
    target: Option<Landing>,
    /// The tab's image and the press point within it, made when the drag starts.
    ghost: Option<(cairo::ImageSurface, f64, f64)>,
}
const DRAG_SLOP: f64 = 6.0;
struct State {
    widget: gtk::DrawingArea,
    fonts: Rc<RefCell<Fonts>>,
    layout: RefCell<Option<pango::Layout>>,
    metrics: Cell<Option<Metrics>>,
    entries: RefCell<Vec<Tab>>,
    active: Cell<u32>,
    /// Whether this strip's pane has focus; only then does its selected tab get the solid highlight.
    focused: Cell<bool>,
    /// Where a tab dragged in from another strip would go.
    hint: Cell<Option<Slot>>,
    palette: RefCell<Option<Rc<RefCell<Palette>>>>,
    /// Tabs (with severity) that rang the bell and have not received input since; selecting a tab keeps it.
    attention: RefCell<Vec<(u32, u32)>>,
    /// Bells rung by each tab in its latest burst, with the time of the last one.
    bells: RefCell<Vec<(u32, u32, std::time::Instant)>>,
    drag: RefCell<Option<Drag>>,
    pending_switch: RefCell<Option<(u32, glib::SourceId)>>,
    actions: RefCell<Option<Rc<Actions>>>,
}
#[derive(Clone)]
pub struct Tabs(Rc<State>);

/// Load the tab's label; the selected tab's is bold, which widens it.
fn label(layout: &pango::Layout, selected: bool) {
    let attributes = pango::AttrList::new();
    if selected {
        attributes.insert(pango::AttrInt::new_weight(pango::Weight::Bold));
    }
    layout.set_attributes(Some(&attributes));
}
fn placed(entries: &[Tab], active: u32, metrics: Metrics, right: i32) -> tab_view::Strip {
    let columns = ((right - 2) / metrics.width).max(1) as usize;
    tab_view::layout(
        entries,
        active,
        columns,
        usize::MAX,
        worminal_config::get().collapse_tab_groups,
    )
}

fn pixels(place: Placement, metrics: Metrics) -> (i32, i32, i32) {
    (
        2 + place.column as i32 * metrics.width,
        2 + place.row as i32 * metrics.height,
        place.width as i32 * metrics.width,
    )
}

/// One tab's fill and label, bold when selected, clipped at `right`.
#[expect(clippy::too_many_arguments, reason = "one tab's geometry and colors")]
fn paint_tab(
    cr: &cairo::Context,
    layout: &pango::Layout,
    metrics: Metrics,
    entry: &Tab,
    (fill, text): (Option<gdk::RGBA>, gdk::RGBA),
    (x, top, width): (i32, i32, i32),
    right: i32,
    selected: bool,
    place: Placement,
    wash: Option<Wash>,
) -> Result<(), cairo::Error> {
    label(layout, selected);
    let baseline = top + (metrics.height - metrics.ink_height) / 2 + metrics.ascent;
    let area = (
        f64::from(x),
        f64::from(top),
        f64::from(width.min(right - x)),
        f64::from(metrics.height),
    );
    if let Some(fill) = fill {
        paint::source(cr, &fill);
        cr.rectangle(area.0, area.1, area.2, area.3);
        cr.fill()?;
    }
    if let Some(Wash { tint, span }) = wash {
        // Translucent, so busy and alert fills show through: the group's color at its leftmost cell,
        // fading to nothing at its rightmost edge.
        let gradient = cairo::LinearGradient::new(span.0, 0.0, span.1, 0.0);
        gradient.add_color_stop_rgba(0.0, tint.red(), tint.green(), tint.blue(), GROUP_TINT);
        gradient.add_color_stop_rgba(1.0, tint.red(), tint.green(), tint.blue(), 0.0);
        cr.set_source(&gradient)?;
        cr.rectangle(area.0, area.1, area.2, area.3);
        cr.fill()?;
    }
    paint::source(cr, &text);
    for (column, text) in place.text(entry) {
        layout.set_text(text);
        cr.move_to(
            f64::from(x + column as i32 * metrics.width),
            f64::from(baseline) - f64::from(layout.baseline()) / f64::from(pango::SCALE),
        );
        graphics_ffi::show_layout(cr, layout);
    }
    Ok(())
}
/// How far the faint rule between panes and the sidebar leans from the background toward the foreground.
pub(super) const RULE: f64 = 0.3;
/// The same rule around the focused pane, or beside the focused sidebar.
pub(super) const RULE_FOCUSED: f64 = 0.75;
/// A tab group's gradient: `tint` at `span.0` fading out by `span.1`, in the strip's pixels.
struct Wash {
    tint: gdk::RGBA,
    span: (f64, f64),
}
/// The pixel extent of each placement's group: a run of neighboring tabs on one row with the same name and
/// host. Wrapped groups get one gradient per row. Unnamed tabs form no group.
fn group_spans(entries: &[Tab], places: &[Placement], metrics: Metrics) -> Vec<(f64, f64)> {
    let same = |a: &Placement, b: &Placement| {
        a.row == b.row && entries[b.index].continues(&entries[a.index])
    };
    let edges = |place: &Placement| {
        let (x, _, width) = pixels(*place, metrics);
        (f64::from(x), f64::from(x + width))
    };
    let mut spans = Vec::with_capacity(places.len());
    let mut start = 0;
    while start < places.len() {
        let mut end = start + 1;
        while end < places.len() && same(&places[start], &places[end]) {
            end += 1;
        }
        let span = (edges(&places[start]).0, edges(&places[end - 1]).1);
        spans.extend(std::iter::repeat_n(span, end - start));
        start = end;
    }
    spans
}
/// Opacity of a tab group's hash color at its leftmost cell, drawn over the tab's own fill.
const GROUP_TINT: f64 = 0.15;
pub(super) fn mix(from: &gdk::RGBA, to: &gdk::RGBA, amount: f64) -> gdk::RGBA {
    let blend = |a: f64, b: f64| a + (b - a) * amount;
    gdk::RGBA::new(
        blend(from.red(), to.red()),
        blend(from.green(), to.green()),
        blend(from.blue(), to.blue()),
        1.0,
    )
}
fn colors(
    palette: &Palette,
    entry: &Tab,
    selected: bool,
    severity: u32,
) -> (Option<gdk::RGBA>, gdk::RGBA) {
    let style = entry.style(selected, severity);
    (
        style.background.map(|color| palette.color(color)),
        palette.color(style.foreground),
    )
}
/// Bells closer together than this belong to one burst, whose length is the alert's severity.
const BELL_BURST: std::time::Duration = std::time::Duration::from_millis(1500);
impl State {
    fn draw(&self, cr: &cairo::Context, right: i32) -> Result<(), cairo::Error> {
        let Some(metrics) = self.metrics.get() else {
            return Ok(());
        };
        let layout = self.layout.borrow();
        let Some(layout) = layout.as_ref() else {
            return Ok(());
        };
        let palette = self.palette.borrow();
        let Some(palette) = palette.as_ref() else {
            return Ok(());
        };
        let palette = palette.borrow();
        let entries = self.entries.borrow();
        paint::source(cr, &palette.color(BG));
        cr.paint()?;
        let marker = self
            .drag
            .borrow()
            .as_ref()
            .filter(|drag| drag.active)
            .and_then(|drag| drag.over)
            .or(self.hint.get());
        let strip = placed(&entries, self.active.get(), metrics, right);
        let spans = group_spans(&entries, &strip.tabs, metrics);
        for (place, span) in strip.tabs.into_iter().zip(spans) {
            let entry = &entries[place.index];
            let (x, top, width) = pixels(place, metrics);
            cr.save()?;
            cr.rectangle(
                2.0,
                f64::from(top),
                f64::from((right - 2).max(0)),
                f64::from(metrics.height),
            );
            cr.clip();
            let selected = entry.id == self.active.get();
            let colors = colors(
                &palette,
                entry,
                selected && self.focused.get(),
                self.severity(entry.id),
            );
            let wash = tab_view::group_color(&entry.label).map(|[red, green, blue]| Wash {
                tint: gdk::RGBA::new(red, green, blue, 1.0),
                span,
            });
            paint_tab(
                cr,
                layout,
                metrics,
                entry,
                colors,
                (x, top, width),
                right,
                selected,
                place,
                wash,
            )?;
            if let Some(Slot { after, .. }) = marker.filter(|slot| slot.tab == entry.id) {
                paint::source(cr, &palette.color(3));
                let edge = if after { x + width - 2 } else { x };
                cr.rectangle(
                    f64::from(edge),
                    f64::from(top),
                    2.0,
                    f64::from(metrics.height),
                );
                cr.fill()?;
            }
            cr.restore()?;
        }
        Ok(())
    }
    /// The tab under the pointer and whether the pointer is on its star.
    fn hit(&self, x: f64, y: f64) -> Option<(u32, bool)> {
        let metrics = self.metrics.get()?;
        let entries = self.entries.borrow();
        let right = self.widget.allocated_width() - 2;
        if x < 2.0 || x >= f64::from(right) || y < 2.0 {
            return None;
        }
        let strip = placed(&entries, self.active.get(), metrics, right);
        let column = ((x - 2.0) / f64::from(metrics.width)) as usize;
        let row = ((y - 2.0) / f64::from(metrics.height)) as usize;
        strip.hit(column, row, &entries)
    }
    /// The slot a tab arriving at this point takes, including space past the end of a row.
    fn slot(&self, x: f64, y: f64) -> Option<Slot> {
        let metrics = self.metrics.get()?;
        let entries = self.entries.borrow();
        let strip = placed(
            &entries,
            self.active.get(),
            metrics,
            self.widget.allocated_width() - 2,
        );
        let target_row =
            (((y - 2.0) / f64::from(metrics.height)).max(0.0) as usize).min(strip.rows - 1);
        let row = || strip.tabs.iter().filter(|place| place.row == target_row);
        let slot = |place: &Placement, after| Slot {
            tab: entries[place.index].id,
            after,
        };
        row()
            .find(|place| {
                let (left, _, width) = pixels(**place, metrics);
                x < f64::from(left) + f64::from(width) / 2.0
            })
            .map(|place| slot(place, false))
            .or_else(|| row().next_back().map(|place| slot(place, true)))
    }
    fn severity(&self, id: u32) -> u32 {
        self.attention
            .borrow()
            .iter()
            .find(|(alert, _)| *alert == id)
            .map_or(0, |(_, severity)| *severity)
    }
    /// The tab as a focused selection, with the strip point `(x, y)` relative to its top-left.
    fn image(&self, id: u32, x: f64, y: f64) -> Option<(cairo::ImageSurface, f64, f64)> {
        let metrics = self.metrics.get()?;
        let layout = self.layout.borrow();
        let layout = layout.as_ref()?;
        let palette = self.palette.borrow();
        let palette = palette.as_ref()?.borrow();
        let entries = self.entries.borrow();
        let right = self.widget.allocated_width() - 2;
        let place = placed(&entries, self.active.get(), metrics, right)
            .tabs
            .into_iter()
            .find(|place| entries[place.index].id == id)?;
        let entry = &entries[place.index];
        let (left, top, width) = pixels(place, metrics);
        let width = width.min(right - left).max(1);
        let scale = self.widget.scale_factor();
        let image = cairo::ImageSurface::create(
            cairo::Format::ARgb32,
            width * scale,
            metrics.height * scale,
        )
        .ok()?;
        image.set_device_scale(f64::from(scale), f64::from(scale));
        let cr = cairo::Context::new(&image).ok()?;
        cr.translate(f64::from(-left), f64::from(-top));
        let colors = colors(&palette, entry, true, self.severity(id));
        paint_tab(
            &cr,
            layout,
            metrics,
            entry,
            colors,
            (left, top, width),
            left + width,
            true,
            place,
            None,
        )
        .ok()?;
        drop(cr);
        Some((image, x - f64::from(left), y - f64::from(top)))
    }
    fn cancel_switch(&self) {
        if let Some((_, timer)) = self.pending_switch.take() {
            timer.remove();
        }
    }

    fn drag_hover(self: &Rc<Self>, x: i32, y: i32) {
        let target = self
            .hit(x.into(), y.into())
            .map(|(id, _)| id)
            .filter(|id| *id != self.active.get());
        if self.pending_switch.borrow().as_ref().map(|(id, _)| *id) == target {
            return;
        }
        self.cancel_switch();
        let Some(id) = target else { return };
        let timer = glib::timeout_add_local_once(
            std::time::Duration::from_millis(450),
            glib::clone!(@weak self as state => move || {
                state.pending_switch.take();
                if state.active.get() != id && state.entries.borrow().iter().any(|entry| entry.id == id) {
                    let actions = state.actions.borrow().clone();
                    if let Some(actions) = actions {
                        (actions.select)(id);
                    }
                }
            }),
        );
        self.pending_switch.replace(Some((id, timer)));
    }

    fn connect_drag_hover(self: &Rc<Self>) {
        self.widget
            .drag_dest_set(gtk::DestDefaults::empty(), &[], gdk::DragAction::empty());
        self.widget.drag_dest_set_track_motion(true);
        self.widget
            .connect_drag_motion(glib::clone!(@weak self as state => @default-return false,
            move |_, context, x, y, time| {
                state.drag_hover(x, y);
                context.drag_status(gdk::DragAction::empty(), time);
                true
            }));
        self.widget.connect_drag_leave(
            glib::clone!(@weak self as state => move |_, _, _| state.cancel_switch()),
        );
        self.widget
            .connect_unmap(glib::clone!(@weak self as state => move |_| state.cancel_switch()));
    }

    fn drag_to(&self, x: f64, y: f64) {
        let over = self.hit(x, y).map(|(id, _)| id);
        let Some((id, started)) = self.drag.borrow().as_ref().map(|drag| {
            (
                drag.id,
                drag.active || (x - drag.x).hypot(y - drag.y) >= DRAG_SLOP,
            )
        }) else {
            return;
        };
        if !started {
            return;
        }
        // Window callbacks run with no strip state borrowed.
        let actions = self.actions.borrow().clone();
        // The image keeps the point where the tab was grabbed under the pointer.
        let press = self
            .drag
            .borrow()
            .as_ref()
            .filter(|drag| drag.ghost.is_none())
            .map(|drag| (drag.x, drag.y));
        let image = press.and_then(|(px, py)| self.image(id, px, py));
        let target = actions
            .as_ref()
            .and_then(|actions| (actions.locate)(id, x, y));
        let changed = {
            let mut drag = self.drag.borrow_mut();
            let Some(drag) = drag.as_mut() else { return };
            // Keep the last tab while the pointer crosses gaps; a landing elsewhere replaces it. The marker
            // sits on the side the dragged tab approaches from.
            let over = if target.is_some() {
                None
            } else {
                let entries = self.entries.borrow();
                let index = |id| entries.iter().position(|entry| entry.id == id);
                over.filter(|over| *over != drag.id)
                    .and_then(|tab| {
                        Some(Slot {
                            tab,
                            after: index(tab)? > index(drag.id)?,
                        })
                    })
                    .or(drag.over)
            };
            let changed = !drag.active || over != drag.over || target != drag.target;
            let moved = target != drag.target;
            drag.active = true;
            drag.over = over;
            drag.target = target;
            drag.ghost = drag.ghost.take().or(image);
            let ghost = drag.ghost.as_ref().map(|(image, dx, dy)| Ghost {
                image: image.clone(),
                x: x - dx,
                y: y - dy,
            });
            (changed.then_some(moved), ghost)
        };
        let (changed, ghost) = changed;
        if let (Some(actions), Some(ghost)) = (actions.as_ref(), ghost) {
            (actions.ghost)(Some(ghost));
        }
        if let Some(moved) = changed {
            self.widget.queue_draw();
            if let Some(actions) = actions.filter(|_| moved) {
                (actions.hover)(target);
            }
        }
    }
    /// Height follows the row count, which depends on the allocated width.
    fn fit(&self) {
        let Some(metrics) = self.metrics.get() else {
            return;
        };
        let rows = placed(
            &self.entries.borrow(),
            self.active.get(),
            metrics,
            self.widget.allocated_width() - 2,
        )
        .rows as i32;
        let height = rows * metrics.height + 2;
        if self.widget.size_request().1 != height {
            self.widget.set_size_request(-1, height);
        }
    }
}
impl Tabs {
    pub fn new(fonts: Rc<RefCell<Fonts>>) -> Self {
        let state = Rc::new(State {
            widget: gtk::DrawingArea::new(),
            fonts,
            layout: RefCell::new(None),
            metrics: Cell::new(None),
            entries: RefCell::new(Vec::new()),
            active: Cell::new(0),
            focused: Cell::new(false),
            hint: Cell::new(None),
            palette: RefCell::new(None),
            attention: RefCell::new(Vec::new()),
            bells: RefCell::new(Vec::new()),
            drag: RefCell::new(None),
            pending_switch: RefCell::default(),
            actions: RefCell::new(None),
        });
        state.connect_drag_hover();
        state.widget.add_events(
            gdk::EventMask::BUTTON_PRESS_MASK
                | gdk::EventMask::BUTTON_RELEASE_MASK
                | gdk::EventMask::BUTTON1_MOTION_MASK,
        );
        state.widget.connect_motion_notify_event(
            glib::clone!(@weak state => @default-return glib::Propagation::Proceed,
                move |_, event| {
                let (x, y) = event.position();
                state.drag_to(x, y);
                glib::Propagation::Proceed
            }),
        );
        // GTK drops a resize queued while the pane is being allocated, which left a narrowed strip on its old
        // row count; fitting once the allocation has finished gets the new height laid out.
        state
            .widget
            .connect_size_allocate(glib::clone!(@weak state => move |_, _| {
                glib::idle_add_local_once(glib::clone!(@weak state => move || state.fit()));
            }));
        state.widget.connect_draw(
            glib::clone!(@weak state => @default-return glib::Propagation::Proceed,
                move |widget, cr| {
                if let Err(error) = state.draw(cr, widget.allocated_width() - 2) {
                    eprintln!("worminal: tab strip: {error}");
                }
                glib::Propagation::Proceed
            }),
        );
        Self(state)
    }
    pub fn widget(&self) -> &gtk::DrawingArea {
        &self.0.widget
    }
    pub fn connect(&self, actions: Actions) {
        let state = self.0.clone();
        *state.actions.borrow_mut() = Some(Rc::new(actions));
        self.0.widget.connect_button_press_event(glib::clone!(@weak state
            => @default-return glib::Propagation::Proceed, move |_, event| {
                let (x, y) = event.position();
                let Some((id, star)) = state.hit(x, y) else { return glib::Propagation::Proceed };
                match event.button() {
                    // A quick second press is delivered as a press and then a separate double-click event.
                    // Only the press counts: reacting to both made a double click toggle three times.
                    1 if star => {
                        let actions = state.actions.borrow().clone();
                        if let Some(actions) = actions.filter(|_| event.event_type() == gdk::EventType::ButtonPress) {
                            (actions.star)(id);
                        }
                    }
                    1 => *state.drag.borrow_mut() = Some(Drag { id, x, y, active: false, over: None, target: None, ghost: None }),
                    2 => {
                        let actions = state.actions.borrow().clone();
                        if let Some(actions) = actions { (actions.close)(id); }
                    }
                    _ => return glib::Propagation::Proceed,
                }
                glib::Propagation::Stop
            }));
        self.0.widget.connect_button_release_event(glib::clone!(@weak state
            => @default-return glib::Propagation::Proceed, move |_, event| {
                if event.button() != 1 { return glib::Propagation::Proceed; }
                let Some(drag) = state.drag.borrow_mut().take() else { return glib::Propagation::Proceed };
                let Some(actions) = state.actions.borrow().clone() else { return glib::Propagation::Proceed };
                if drag.active {
                    state.widget.queue_draw();
                    (actions.hover)(None);
                    (actions.ghost)(None);
                }
                match (drag.target, drag.over) {
                    (Some(target), _) => (actions.land)(drag.id, target),
                    (None, over) => {
                        if let Some(over) = over { (actions.moved)(drag.id, over); }
                        (actions.select)(drag.id);
                    }
                }
                glib::Propagation::Proceed
            }));
    }
    /// Highlight a tab until it receives input; a waiting agent is not answered by looking at it.
    /// Severity only rises until input answers the tab. Returns the new severity if it changed.
    pub fn alert(&self, id: u32, severity: u32) -> Option<u32> {
        let state = &self.0;
        let severity = severity.clamp(ATTENTION_DONE, ATTENTION_FAILED);
        {
            let mut attention = state.attention.borrow_mut();
            match attention.iter_mut().find(|(alerted, _)| *alerted == id) {
                Some((_, current)) if *current >= severity => return None,
                Some((_, current)) => *current = severity,
                None => attention.push((id, severity)),
            }
        }
        state.widget.queue_draw();
        Some(severity)
    }
    /// Count a bell into its tab's burst: one bell finished, two need the user, three failed.
    pub fn ring(&self, id: u32) -> u32 {
        let now = std::time::Instant::now();
        let mut bells = self.0.bells.borrow_mut();
        bells.retain(|(_, _, last)| now.duration_since(*last) < BELL_BURST);
        match bells.iter_mut().find(|(bell, _, _)| *bell == id) {
            Some((_, count, last)) => {
                *count = (*count + 1).min(ATTENTION_FAILED);
                *last = now;
                *count
            }
            None => {
                bells.push((id, 1, now));
                1
            }
        }
    }
    pub fn answer(&self, id: u32) {
        let mut attention = self.0.attention.borrow_mut();
        let count = attention.len();
        attention.retain(|(alert, _)| *alert != id);
        if attention.len() != count {
            self.0.widget.queue_draw();
        }
    }
    /// Whether this strip lists `id` with a background fill beyond the one selection gives.
    pub fn tinted(&self, id: u32) -> bool {
        self.0
            .entries
            .borrow()
            .iter()
            .any(|entry| entry.id == id && entry.tinted(self.0.severity(id)))
    }
    /// The slot a tab dragged in from another strip at this strip position would take.
    pub fn slot(&self, x: f64, y: f64) -> Option<Slot> {
        self.0.slot(x, y)
    }
    /// Mark where a tab dragged in from another strip would go; `None` clears it.
    pub fn hint(&self, slot: Option<Slot>) {
        if self.0.hint.replace(slot) != slot {
            self.0.widget.queue_draw();
        }
    }
    /// The rule color of the strip's palette, brighter while its pane or sidebar has focus.
    pub fn rule(&self) -> Option<gdk::RGBA> {
        let palette = self.0.palette.borrow();
        let palette = palette.as_ref()?.borrow();
        let amount = if self.0.focused.get() {
            RULE_FOCUSED
        } else {
            RULE
        };
        Some(mix(&palette.color(BG), &palette.color(FG), amount))
    }
    pub fn focus(&self, focused: bool) -> bool {
        let changed = self.0.focused.replace(focused) != focused;
        if changed {
            self.0.widget.queue_draw();
        }
        changed
    }
    pub fn update(&self, entries: Vec<Tab>, active: u32, palette: Option<Rc<RefCell<Palette>>>) {
        self.0.active.set(active);
        // Closed tabs can never be answered.
        self.0
            .attention
            .borrow_mut()
            .retain(|(id, _)| entries.iter().any(|entry| entry.id == *id));
        *self.0.palette.borrow_mut() = palette;
        let empty = entries.is_empty();
        *self.0.entries.borrow_mut() = entries;
        if !empty {
            {
                let mut layout = self.0.layout.borrow_mut();
                let layout = layout.get_or_insert_with(|| self.0.widget.create_pango_layout(None));
                let metrics = self.0.fonts.borrow_mut().resolve(layout).metrics;
                self.0.metrics.set(Some(metrics));
            }
            self.0.fit();
        }
        self.0.widget.queue_draw();
    }
}

#[cfg(test)]
mod tests {
    use super::{colors, Tab, ATTENTION_DONE, FG};
    use crate::paint::Palette;
    use worminal_protocol::ATTENTION_HELP;
    use worminal_workspace::tab_view::{severity_color, BUSY, SSH};
    fn tab(busy: bool) -> Tab {
        Tab {
            id: 1,
            busy,
            ..Tab::default()
        }
    }
    #[test]
    fn shortcut_titles_stay_yellow_when_selected_or_alerting() {
        let entry = Tab {
            shortcut: true,
            ..tab(false)
        };
        for selected in [false, true] {
            for severity in [0, ATTENTION_HELP, ATTENTION_DONE] {
                let style = entry.style(selected, severity);
                assert_eq!(style.foreground, 3);
                assert_ne!(style.background, Some(style.foreground));
            }
        }
    }
    #[test]
    fn a_group_gradient_spans_every_adjacent_tab_of_that_name() {
        let named = |id: u32, label: &str| Tab {
            id,
            label: label.into(),
            ..tab(false)
        };
        let entries = [named(1, "a"), named(2, "a"), named(3, "b"), named(4, "")];
        let metrics = super::Metrics {
            width: 10,
            height: 20,
            ink_height: 16,
            ascent: 15,
        };
        let strip = super::placed(&entries, 1, metrics, 400);
        let spans = super::group_spans(&entries, &strip.tabs, metrics);
        let right = |index: usize| {
            let (x, _, width) = super::pixels(strip.tabs[index], metrics);
            f64::from(x + width)
        };
        assert_eq!(spans[0], (2.0, right(1)), "the group runs to its last tab");
        assert_eq!(spans[1], spans[0]);
        assert_eq!(spans[2].1, right(2), "the next name starts its own group");
        assert_eq!(spans[3].1, right(3));
    }
    #[test]
    fn the_star_is_the_padding_and_its_own_cells_before_the_label() {
        let mut entry = tab(false);
        assert_eq!(entry.label_column(), 1);
        entry.starrable = true;
        assert_eq!(entry.label_column(), 3);
    }
    #[test]
    fn a_busy_tab_is_gray_unless_selected_or_alerting() {
        let palette = Palette::default();
        assert_eq!(colors(&palette, &tab(false), false, 0).0, None);
        assert_eq!(
            colors(&palette, &tab(true), false, 0).0,
            Some(palette.color(BUSY))
        );
        assert_eq!(
            colors(&palette, &tab(true), true, 0).0,
            Some(palette.color(FG))
        );
        assert_eq!(
            colors(&palette, &tab(true), false, ATTENTION_HELP).0,
            Some(palette.color(severity_color(ATTENTION_HELP)))
        );
    }
    #[test]
    fn background_jobs_are_cyan_including_busy_tabs() {
        let palette = Palette::default();
        let mut entry = tab(true);
        entry.background_job = true;
        let (fill, text) = colors(&palette, &entry, false, 0);
        assert_eq!(fill, Some(palette.color(6)));
        assert_eq!(text, palette.color(super::BG));
        assert_eq!(
            colors(&palette, &entry, false, ATTENTION_HELP).0,
            Some(palette.color(severity_color(ATTENTION_HELP)))
        );
    }
    #[test]
    fn the_selection_highlight_overrides_alerts_and_background_jobs() {
        let palette = Palette::default();
        let mut entry = tab(true);
        for background_job in [false, true] {
            entry.background_job = background_job;
            for severity in [0, ATTENTION_DONE, ATTENTION_HELP] {
                let (fill, text) = colors(&palette, &entry, true, severity);
                assert_eq!(fill, Some(palette.color(FG)));
                assert_eq!(text, palette.color(super::BG));
            }
        }
        entry.ssh = true;
        assert_eq!(
            colors(&palette, &entry, true, ATTENTION_DONE),
            (Some(palette.color(FG)), palette.color(SSH))
        );
    }
}
