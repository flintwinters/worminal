//! Terminal pointer gestures, app mouse reports and text selection.
use super::*;
use worminal_protocol::{input::MOUSE_NONE, worp::commands::MouseAction};

impl Inner {
    pub(super) fn pointer(&self, x: f64, y: f64) -> Option<(i32, i32)> {
        let state = self.state.borrow();
        let frame = state.viewport.frame();
        let painter = state.painter.as_ref()?;
        let metrics = painter.font().metrics;
        Some(input::position(
            x,
            y - f64::from(painter.shift(frame.rows, self.widget.allocated_height())),
            metrics.width,
            metrics.height,
            frame.columns,
            frame.rows,
        ))
    }
    fn claim_pointer(&self) {
        self.emit(Action::Claim);
        self.widget.grab_focus();
    }
    fn link_button(
        self: &Rc<Self>,
        event: &gdk::EventButton,
        (x, y): (i32, i32),
        release: bool,
        shift: bool,
    ) -> bool {
        let mods = event.state();
        let control = mods.contains(gdk::ModifierType::CONTROL_MASK);
        if release {
            let press = self.state.borrow_mut().link.take();
            if let Some(press) = press {
                if !shift && (!press.control || control) && press.cell == (x, y) {
                    match press.action {
                        link_action::Action::Open(url) => {
                            if let Err(error) = crate::startup::open_url(&url) {
                                eprintln!("worminal: open {url}: {error}");
                            }
                        }
                        // Keyboard input lets Enter execute even with bracketed paste enabled.
                        link_action::Action::Input(bytes) => self.input(&bytes),
                    }
                }
                return true;
            }
        } else if self.state.borrow().link.is_some()
            && event.event_type() != gdk::EventType::ButtonPress
        {
            return true;
        } else if !shift {
            let mut state = self.state.borrow_mut();
            let plain = state.mode & MODE_MOUSE == 0
                && !mods.intersects(gdk::ModifierType::MOD1_MASK | gdk::ModifierType::SUPER_MASK);
            let action = (control || plain)
                .then(|| link_action::target_at(&state.viewport, x as usize, y as usize))
                .flatten()
                .and_then(|target| link_action::resolve(&target.uri))
                .filter(|action| control || matches!(action, link_action::Action::Open(_)));
            if let Some(action) = action {
                let input = matches!(action, link_action::Action::Input(_));
                state.link = Some(LinkPress {
                    action,
                    cell: (x, y),
                    control,
                });
                drop(state);
                if input {
                    self.claim_pointer();
                }
                return true;
            }
        }
        false
    }
    pub(super) fn button(self: &Rc<Self>, event: &gdk::EventButton) {
        let release = event.event_type() == gdk::EventType::ButtonRelease;
        let was_scrolling = !release && self.stop_autoscroll();
        let shift = event.state().contains(gdk::ModifierType::SHIFT_MASK);
        let (px, py) = event.position();
        let Some((x, y)) = self.pointer(px, py) else {
            return;
        };
        if event.button() == 1 && self.link_button(event, (x, y), release, shift) {
            return;
        }
        if release {
            self.widget.grab_focus();
        } else {
            self.claim_pointer();
        }
        if event.button() == 2 && !shift {
            // A press that ended autoscroll must not restart it; its release is ignored too.
            if !(release || was_scrolling) {
                self.start_autoscroll(py);
            }
            return;
        }
        // An application reporting the mouse owns unshifted buttons, even when the daemon's
        // live modes encode no report for this one.
        let reported = {
            let mut state = self.state.borrow_mut();
            let reported = state.mode & MODE_MOUSE != 0 && !shift;
            if reported {
                state.mouse.button = if release { 0 } else { event.button() };
            }
            reported
        };
        if reported {
            let action = if release {
                MouseAction::Release
            } else {
                MouseAction::Press
            };
            if let Some(button) = event.button().checked_sub(1) {
                self.deliver(mouse(button, (x, y), event.state(), action));
            }
            return;
        }
        if event.button() == 1 {
            if !release {
                self.clear_all_selection();
            }
            let result = {
                let mut state = self.state.borrow_mut();
                state.selecting = !release;
                let snap = match event.event_type() {
                    gdk::EventType::DoubleButtonPress => 1,
                    gdk::EventType::TripleButtonPress => 2,
                    _ => 0,
                };
                state.viewport.select(
                    x,
                    y,
                    !release,
                    snap,
                    event.state().contains(gdk::ModifierType::MOD1_MASK),
                    release,
                )
            };
            match result {
                Ok(damage) => self.damage(damage),
                Err(error) => self.error(error),
            }
            if release {
                self.copy(gdk::SELECTION_PRIMARY);
            }
        } else if event.button() == 2 && release {
            self.paste(gdk::SELECTION_PRIMARY);
        }
    }
    pub(super) fn motion(self: &Rc<Self>, event: &gdk::EventMotion) {
        let (px, py) = event.position();
        let Some((x, y)) = self.pointer(px, py) else {
            return;
        };
        let moved = {
            let mut state = self.state.borrow_mut();
            if let Some((scroll, _)) = &mut state.autoscroll {
                scroll.y = py;
            }
            state.pointer.replace((x, y)) != Some((x, y))
        };
        // Frame commits refresh hover separately; subcell motion cannot change the target.
        if moved {
            self.hover();
        }
        let drag_start = {
            let mut state = self.state.borrow_mut();
            // A plain click preserves pane focus. Crossing a cell starts selection from the press.
            if state
                .link
                .as_ref()
                .is_some_and(|press| !press.control && press.cell != (x, y))
            {
                state.link.take().map(|press| press.cell)
            } else {
                None
            }
        };
        if let Some((column, row)) = drag_start {
            self.claim_pointer();
            self.clear_all_selection();
            let result = {
                let mut state = self.state.borrow_mut();
                state.selecting = true;
                state.viewport.select(column, row, true, 0, false, false)
            };
            match result {
                Ok(damage) => self.damage(damage),
                Err(error) => self.error(error),
            }
        }
        let result = {
            let mut state = self.state.borrow_mut();
            if state.mode & MODE_MOUSE != 0
                && !event.state().contains(gdk::ModifierType::SHIFT_MASK)
            {
                // Motion reports only reach a live view's application.
                let report = (state.mouse.last != (x, y) && state.viewport.live()).then(|| {
                    let button = state.mouse.button.checked_sub(1).unwrap_or(MOUSE_NONE);
                    mouse(button, (x, y), event.state(), MouseAction::Motion)
                });
                state.mouse.last = (x, y);
                (report, None)
            } else if state.selecting {
                (
                    None,
                    Some(state.viewport.select(
                        x,
                        y,
                        false,
                        0,
                        event.state().contains(gdk::ModifierType::MOD1_MASK),
                        false,
                    )),
                )
            } else {
                (None, None)
            }
        };
        if let Some(report) = result.0 {
            self.deliver(report);
        }
        if let Some(result) = result.1 {
            match result {
                Ok(damage) => self.damage(damage),
                Err(error) => self.error(error),
            }
        }
    }
}

/// A mouse command for cell `(x, y)`. Pointer coordinates are clamped to the grid.
fn mouse(
    button: u32,
    (x, y): (i32, i32),
    state: gdk::ModifierType,
    action: MouseAction,
) -> CommandKind {
    CommandKind::Mouse {
        button,
        column: x.max(0) as u32,
        row: y.max(0) as u32,
        modifiers: state.bits() & MOD_KEYS,
        action,
    }
}
