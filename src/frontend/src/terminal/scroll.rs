//! Wheel dispatch and application scrolling policy.
use super::*;
use worminal_protocol::input::MAX_WHEEL_NOTCHES;

impl Inner {
    pub(super) fn connect_wheel(self: &Rc<Self>) {
        self.widget.connect_scroll_event(
            glib::clone!(@weak self as inner => @default-return glib::Propagation::Proceed,
            move |_, event| { inner.wheel(event); glib::Propagation::Stop }),
        );
    }

    pub(super) fn wheel(self: &Rc<Self>, event: &gdk::EventScroll) {
        let smooth = event.direction() == gdk::ScrollDirection::Smooth;
        if smooth && event.delta().1 == 0.0 {
            return;
        }
        if worminal_workspace::tab_controls::wheel_cycles(event.state().bits(), false) {
            let steps = match event.direction() {
                gdk::ScrollDirection::Up => -1.0,
                gdk::ScrollDirection::Down => 1.0,
                gdk::ScrollDirection::Smooth => {
                    let mut state = self.state.borrow_mut();
                    state.tab_scroll += event.delta().1;
                    let steps = state.tab_scroll.trunc();
                    state.tab_scroll -= steps;
                    steps
                }
                _ => return,
            };
            self.stop_autoscroll();
            for _ in 0..(steps.abs() as u32).min(32) {
                (self.sink)(Action::CycleTab(steps < 0.0));
            }
            return;
        }
        self.state.borrow_mut().tab_scroll = 0.0;
        let up = event.direction() == gdk::ScrollDirection::Up || smooth && event.delta().1 < 0.0;
        let (px, py) = event.position();
        let Some((x, y)) = self.pointer(px, py) else {
            return;
        };
        let lines = worminal_config::get().scroll_multiplier as u32;
        self.scroll(up, 1, lines, (x, y), event.state());
    }
    /// Scrolls as the wheel does: applications owning the mouse get `notches` wheel reports, the
    /// alternate screen gets `notches` arrow keys, and otherwise the daemon scrolls `lines` of history.
    pub(super) fn scroll(
        self: &Rc<Self>,
        up: bool,
        notches: u32,
        lines: u32,
        (x, y): (i32, i32),
        mods: gdk::ModifierType,
    ) {
        self.deliver(CommandKind::Wheel {
            up,
            notches: notches.min(MAX_WHEEL_NOTCHES),
            lines,
            column: x.max(0) as u32,
            row: y.max(0) as u32,
            modifiers: mods.bits() & MOD_KEYS,
        });
    }
    pub(super) fn start_autoscroll(self: &Rc<Self>, y: f64) {
        const FRAME: Duration = Duration::from_millis(16);
        let weak = Rc::downgrade(self);
        let timer = glib::timeout_add_local(FRAME, move || match weak.upgrade() {
            Some(inner) => {
                inner.autoscroll_frame(FRAME.as_secs_f64());
                glib::ControlFlow::Continue
            }
            None => glib::ControlFlow::Break,
        });
        self.state.borrow_mut().autoscroll = Some((Autoscroll::new(y), timer));
        self.set_cursor(Some("all-scroll"));
    }
    /// Ends autoscroll, reporting whether it was running.
    pub(super) fn stop_autoscroll(&self) -> bool {
        let Some((_, timer)) = self.state.borrow_mut().autoscroll.take() else {
            return false;
        };
        timer.remove();
        self.set_cursor(None);
        true
    }
    fn set_cursor(&self, name: Option<&str>) {
        if let Some(window) = self.widget.window() {
            let cursor = name.and_then(|name| gdk::Cursor::from_name(&window.display(), name));
            window.set_cursor(cursor.as_ref());
        }
    }
    fn autoscroll_frame(self: &Rc<Self>, seconds: f64) {
        let step = {
            let mut state = self.state.borrow_mut();
            let height = state
                .painter
                .as_ref()
                .map_or(1.0, |painter| f64::from(painter.font().metrics.height));
            state
                .autoscroll
                .as_mut()
                .and_then(|(scroll, _)| scroll.step(seconds, height))
        };
        if let Some((up, lines)) = step {
            let cell = self.state.borrow().pointer.unwrap_or_default();
            self.scroll(up, lines, lines, cell, gdk::ModifierType::empty());
        }
    }
}
