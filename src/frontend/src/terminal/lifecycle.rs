use super::*;

impl Inner {
    pub(super) fn connect_lifecycle(inner: &Rc<Self>) {
        let handlers = std::cell::OnceCell::new();
        inner
            .widget
            .connect_map(glib::clone!(@weak inner => move |_| {
                handlers.get_or_init(|| Self::connect_input(&inner));
                inner.prepare();
            }));
        inner
            .widget
            .connect_unmap(glib::clone!(@weak inner => move |_| inner.suspend()));
        inner
            .widget
            .connect_destroy(glib::clone!(@weak inner => move |_| {
                inner.clear_all_selection();
                inner.state.borrow_mut().destroyed = true;
                inner.suspend();
            }));
    }

    fn connect_input(inner: &Rc<Self>) {
        inner.widget.connect_draw(
            glib::clone!(@weak inner => @default-return glib::Propagation::Proceed,
            move |_, cr| { inner.draw(cr); glib::Propagation::Proceed }),
        );
        inner
            .widget
            .connect_size_allocate(glib::clone!(@weak inner => move |_, allocation| {
                inner.resize(allocation.width(), allocation.height());
            }));
        inner.widget.connect_key_press_event(
            glib::clone!(@weak inner => @default-return glib::Propagation::Proceed,
            move |_, event| inner.key(event).into()),
        );
        inner.widget.connect_key_release_event(
            glib::clone!(@weak inner => @default-return glib::Propagation::Proceed,
            move |_, event| inner.key(event).into()),
        );
        inner.widget.connect_button_press_event(
            glib::clone!(@weak inner => @default-return glib::Propagation::Proceed,
            move |_, event| { inner.button(event); glib::Propagation::Stop }),
        );
        inner.widget.connect_button_release_event(
            glib::clone!(@weak inner => @default-return glib::Propagation::Proceed,
            move |_, event| { inner.button(event); glib::Propagation::Stop }),
        );
        inner.widget.connect_motion_notify_event(
            glib::clone!(@weak inner => @default-return glib::Propagation::Proceed,
            move |_, event| { inner.motion(event); glib::Propagation::Stop }),
        );
        inner.widget.connect_leave_notify_event(
            glib::clone!(@weak inner => @default-return glib::Propagation::Proceed,
            move |_, _| { inner.state.borrow_mut().pointer = None; inner.hover(); glib::Propagation::Proceed }),
        );
        inner.connect_wheel();
        inner.connect_file_drop();
        inner.widget.connect_focus_in_event(
            glib::clone!(@weak inner => @default-return glib::Propagation::Proceed,
            move |_, _| { inner.focus(true); glib::Propagation::Proceed }),
        );
        inner.widget.connect_focus_out_event(
            glib::clone!(@weak inner => @default-return glib::Propagation::Proceed,
            move |_, _| { inner.focus(false); glib::Propagation::Proceed }),
        );
    }

    fn suspend(&self) {
        self.stop_autoscroll();
        let (timer, im, painter) = {
            let mut state = self.state.borrow_mut();
            if !state.destroyed {
                state.viewport.compact();
            }
            state.pointer = None;
            state.selecting = false;
            state.link = None;
            state.blink = false;
            state.mouse = Mouse::default();
            state.tab_scroll = 0.0;
            state.selection_pending = false;
            state.input_pending = false;
            state.preedit = String::new();
            (state.timer.take(), state.im.take(), state.painter.take())
        };
        if let Some(timer) = timer {
            timer.remove();
        }
        drop(painter);
        if let Some(im) = im {
            im.focus_out();
            im.set_client_window(None);
        }
        self.hover();
    }

    fn prepare(self: &Rc<Self>) {
        if self.state.borrow().painter.is_some() || self.state.borrow().destroyed {
            return;
        }
        let layout = self.widget.create_pango_layout(None);
        let font = self.fonts.borrow_mut().resolve(&layout);
        let im = gtk::IMMulticontext::new();
        im.connect_commit(
            glib::clone!(@weak self as inner => move |_, text| inner.input(text.as_bytes())),
        );
        im.connect_preedit_changed(glib::clone!(@weak self as inner => move |im| {
            let (text, _, _) = im.preedit_string();
            inner.state.borrow_mut().preedit = text.to_string(); inner.widget.queue_draw();
        }));
        {
            let mut state = self.state.borrow_mut();
            state.viewport.expand();
            state.painter = Some(Painter::new(layout, font));
            state.im = Some(im);
        }
        let weak = Rc::downgrade(self);
        let timer = glib::timeout_add_local(Duration::from_millis(800), move || {
            if let Some(inner) = weak.upgrade() {
                inner.tick();
                glib::ControlFlow::Continue
            } else {
                glib::ControlFlow::Break
            }
        });
        self.state.borrow_mut().timer = Some(timer);
        if self.widget.is_realized() {
            self.resize(
                self.widget.allocated_width(),
                self.widget.allocated_height(),
            );
        }
        crate::timing("font");
    }
}

#[test]
fn only_mapped_pages_hold_rendering_input_and_timer_resources() {
    crate::with_gtk(|| {
        let fonts = Rc::new(RefCell::new(Fonts::new(None, 0.0)));
        let window = gtk::Window::new(gtk::WindowType::Toplevel);
        let book = gtk::Notebook::new();
        window.add(&book);
        let pages = [0, 1].map(|_| {
            let terminal = Terminal::new(80, 24, fonts.clone(), Rc::default(), |_| {}).unwrap();
            book.append_page(terminal.widget(), None::<&gtk::Widget>);
            terminal
        });
        window.show_all();
        for index in [0, 1, 0] {
            book.set_current_page(Some(index));
            for page in &pages {
                page.zoom();
                let visible = page.widget().is_mapped();
                let state = page.0.state.borrow();
                assert_eq!(state.timer.is_some(), visible);
                assert_eq!(state.im.is_some(), visible);
                assert_eq!(state.painter.is_some(), visible);
            }
            assert!(pages[index as usize].widget().is_mapped());
            assert!(!pages[1 - index as usize].widget().is_mapped());
        }
        window.close();
    });
}
