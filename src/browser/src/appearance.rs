//! Only application-owned browser chrome is themed; documents keep their own presentation.
use crate::{theme, Browser};
use gtk::prelude::*;
use webkit2gtk::WebViewExt;

pub(crate) fn style(browser: &Browser) {
    const CLASS: &str = "worminal-browser-input";
    const NOTICE: &str = "worminal-browser-notice";
    let (background, foreground) = theme::colors();
    browser
        .view
        .set_background_color(&gtk::gdk::RGBA::parse(&background).expect("validated theme color"));
    let selector = format!("entry.{CLASS}, label.{NOTICE}");
    let rail = theme::rail_css(&selector, &background, &foreground);
    let error = worminal_config::get().colors[9]
        .as_deref()
        .unwrap_or("#fb4934");
    let css = format!(
        "{rail}
{selector} {{ border-bottom: 1px solid alpha({foreground}, 0.25); }}
entry.{CLASS} {{ caret-color: {foreground}; outline: none; transition: none; }}
entry.{CLASS}:focus {{ border-bottom-color: {foreground}; box-shadow: none; }}
entry.{CLASS} selection {{ background: {foreground}; color: {background}; }}
entry.{CLASS} image {{ color: alpha({foreground}, 0.65); -gtk-icon-shadow: none; }}
entry.{CLASS}.error {{ color: {error}; border-bottom-color: {error}; }}"
    );
    theme::install(CLASS, &css);
    browser.location.style_context().add_class(CLASS);
    browser.find.style_context().add_class(CLASS);
    browser.notice.style_context().add_class(NOTICE);
    browser.notice.set_xalign(0.0);
    theme::surface(&browser.container);
    theme::surface(&browser.ribbon);
    theme::command(&browser.trust_certificate);
    browser.trust_certificate.set_halign(gtk::Align::Start);
    browser.trust_certificate.set_margin_start(8);
    browser.trust_certificate.set_margin_end(8);
    browser.trust_certificate.set_margin_top(4);
    browser.trust_certificate.set_margin_bottom(4);
}

pub(crate) fn error_document(url: &str, message: &str) -> String {
    let (background, foreground) = theme::colors();
    include_str!("../../gtk/browser-error.html")
        .replace("{{background}}", &background)
        .replace("{{foreground}}", &foreground)
        .replace("{{url}}", &glib::markup_escape_text(url))
        .replace("{{message}}", &glib::markup_escape_text(message))
}
