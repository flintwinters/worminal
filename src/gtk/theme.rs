//! Shared by the frontend and lazy browser module: CSS in the configured terminal colors.
//! GTK's stock theme draws nothing Worminal-like, so every widget that is not the terminal itself
//! takes a style class and a sheet installed here.
use gtk::prelude::*;
use std::{cell::RefCell, collections::HashSet};

const BACKGROUND: usize = 259;
const FOREGROUND: usize = 258;
/// Gruvbox Dark, the project palette, when the configuration leaves the terminal colors unset.
const DEFAULT_BACKGROUND: &str = "#282828";
const DEFAULT_FOREGROUND: &str = "#ebdbb2";

thread_local! { static INSTALLED: RefCell<HashSet<&'static str>> = RefCell::default(); }

/// The configured terminal background and foreground (validated `#rrggbb`).
pub(crate) fn colors() -> (String, String) {
    let settings = worminal_config::get();
    let color = |index: usize, default: &str| {
        settings.colors[index]
            .clone()
            .unwrap_or_else(|| default.to_string())
    };
    (
        color(BACKGROUND, DEFAULT_BACKGROUND),
        color(FOREGROUND, DEFAULT_FOREGROUND),
    )
}

/// Common material and typography for status ribbons and browser input rails.
/// Each caller adds the separator on the edge facing its content.
pub(crate) fn rail_css(selector: &str, background: &str, foreground: &str) -> String {
    format!(
        "{selector} {{ background: {background}; color: {foreground}; border: none;
  border-radius: 0; box-shadow: none; min-height: 0;
  padding: 2px 8px; font-family: monospace; font-size: 9pt; }}"
    )
}

/// Native browser surfaces and their commands share the same material in either GUI module.
fn install_controls() {
    let (background, foreground) = colors();
    let css = format!(
        ".worminal-surface {{ background: {background}; color: {foreground};
  font-family: monospace; font-size: 9pt; }}
button.worminal-command {{ color: {foreground}; font-family: monospace; font-size: 9pt;
  background: linear-gradient(to bottom, shade({background}, 1.15), {background});
  border: 1px solid alpha({foreground}, 0.25); border-radius: 0;
  min-height: 0; min-width: 0; padding: 2px 8px; transition: none;
  box-shadow: inset 0 1px alpha({foreground}, 0.08), 0 1px 2px alpha(black, 0.25);
  -gtk-icon-shadow: none; text-shadow: none; }}
button.worminal-command:hover {{ background: shade({background}, 1.2); }}
button.worminal-command:focus {{ border-color: {foreground}; outline: none; }}
button.worminal-command:active {{ padding-top: 3px; padding-bottom: 1px;
  background: {background}; box-shadow: inset 0 1px 2px alpha(black, 0.35); }}"
    );
    install("worminal-controls", &css);
}

pub(crate) fn surface(widget: &impl IsA<gtk::Widget>) {
    install_controls();
    widget.style_context().add_class("worminal-surface");
}

pub(crate) fn command(widget: &impl IsA<gtk::Widget>) {
    install_controls();
    widget.style_context().add_class("worminal-command");
}

/// Installs `css` for the whole screen once per `name`; returns whether it is in effect.
pub(crate) fn install(name: &'static str, css: &str) -> bool {
    if INSTALLED.with(|done| done.borrow().contains(name)) {
        return true;
    }
    let provider = gtk::CssProvider::new();
    let Some(screen) = gtk::gdk::Screen::default() else {
        return false;
    };
    if provider.load_from_data(css.as_bytes()).is_err() {
        return false;
    }
    gtk::StyleContext::add_provider_for_screen(
        &screen,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    INSTALLED.with(|done| done.borrow_mut().insert(name));
    true
}
