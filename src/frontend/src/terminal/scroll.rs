//! Wheel dispatch and application scrolling policy.
use super::*;
use worminal_protocol::input::MAX_WHEEL_NOTCHES;

#[derive(Default)]
pub(super) struct Wheel {
    remainder: f64,
    modifiers: u32,
}

impl Wheel {
    fn steps(&mut self, direction: gdk::ScrollDirection, delta: f64, modifiers: u32) -> i32 {
        use gdk::ScrollDirection::*;
        if direction != Smooth || self.modifiers != modifiers {
            self.remainder = 0.0;
            self.modifiers = modifiers;
        }
        match direction {
            Up => -1,
            Down => 1,
            Smooth => {
                // Counting callbacks as clicks amplifies fractional motion on high-resolution devices.
                // https://docs.gtk.org/gdk3/method.Event.get_scroll_deltas.html
                self.remainder += delta;
                let nearest = self.remainder.round();
                if (self.remainder - nearest).abs() < 1e-9 {
                    self.remainder = nearest;
                }
                let steps = self.remainder.trunc();
                self.remainder -= steps;
                steps as i32
            }
            _ => 0,
        }
    }
}

impl Inner {
    pub(super) fn connect_wheel(self: &Rc<Self>) {
        self.widget.connect_scroll_event(
            glib::clone!(@weak self as inner => @default-return glib::Propagation::Proceed,
            move |_, event| { inner.wheel(event); glib::Propagation::Stop }),
        );
    }

    pub(super) fn wheel(self: &Rc<Self>, event: &gdk::EventScroll) {
        let modifiers = event.state().bits() & MOD_KEYS;
        let steps =
            self.state
                .borrow_mut()
                .wheel
                .steps(event.direction(), event.delta().1, modifiers);
        if steps == 0 {
            return;
        }
        let up = steps < 0;
        let notches = steps.unsigned_abs().min(MAX_WHEEL_NOTCHES);
        if worminal_workspace::tab_controls::wheel_cycles(modifiers, false) {
            self.stop_autoscroll();
            for _ in 0..notches.min(32) {
                (self.sink)(Action::CycleTab(up));
            }
            return;
        }
        let (px, py) = event.position();
        let Some((x, y)) = self.pointer(px, py) else {
            return;
        };
        let lines = worminal_config::get()
            .scroll_multiplier
            .saturating_mul(notches as i32) as u32;
        self.scroll(up, notches, lines, (x, y), event.state());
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

#[cfg(test)]
mod tests {
    use super::*;
    use gdk::ScrollDirection::*;
    use worminal_protocol::input::MOD_CONTROL;

    #[test]
    fn smooth_distance_is_independent_of_event_count() {
        let mut wheel = Wheel::default();
        for _ in 0..9 {
            assert_eq!(wheel.steps(Smooth, -0.1, 0), 0);
        }
        assert_eq!(wheel.steps(Smooth, -0.1, 0), -1);
        assert_eq!(wheel.steps(Smooth, 2.5, 0), 2);
        assert_eq!(wheel.steps(Smooth, 0.5, 0), 1);
    }

    #[test]
    fn fractional_motion_never_changes_a_click_or_cycles_a_tab() {
        let mut wheel = Wheel::default();
        assert_eq!(wheel.steps(Smooth, 0.75, 0), 0);
        assert_eq!(wheel.steps(Smooth, 0.5, MOD_CONTROL), 0);
        assert_eq!(wheel.steps(Smooth, 0.5, 0), 0);
        assert_eq!(wheel.steps(Up, 0.0, 0), -1);
        assert_eq!(wheel.steps(Smooth, 0.5, 0), 0);
        assert_eq!(wheel.steps(Left, 0.0, 0), 0);
    }
}
