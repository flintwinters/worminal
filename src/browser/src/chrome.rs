//! Native location/find/error chrome. Search presentation reuses the established page script.
use crate::Browser;
use gtk::{
    gdk::{keys::constants as key, ModifierType as Mod},
    gio,
    prelude::*,
};
use std::rc::Rc;
use webkit2gtk::*;

/// Location and find are the same compact rail as the window's status ribbon.
/// Scope every state to our entries so neither page content nor the inspector inherits it.
pub(crate) fn style_entries(location: &gtk::Entry, find: &gtk::SearchEntry) {
    const CLASS: &str = "worminal-browser-input";
    let (background, foreground) = crate::theme::colors();
    let rail = crate::theme::rail_css(&format!("entry.{CLASS}"), &background, &foreground);
    let error = worminal_config::get().colors[9]
        .as_deref()
        .unwrap_or("#fb4934");
    let css = format!(
        "{rail}
entry.{CLASS} {{ border-bottom: 1px solid alpha({foreground}, 0.25);
  caret-color: {foreground}; outline: none; transition: none; }}
entry.{CLASS}:focus {{ border-bottom-color: {foreground}; box-shadow: none; }}
entry.{CLASS} selection {{ background: {foreground}; color: {background}; }}
entry.{CLASS} image {{ color: alpha({foreground}, 0.65); -gtk-icon-shadow: none; }}
entry.{CLASS}.error {{ color: {error}; border-bottom-color: {error}; }}"
    );
    crate::theme::install(CLASS, &css);
    location.style_context().add_class(CLASS);
    find.style_context().add_class(CLASS);
}

fn present(browser: &Browser, action: &str) {
    let script = format!(
        "{}\nWorminalFind.update('{action}');",
        include_str!("../../../src/gtk/browser-find.js")
    );
    browser.view.evaluate_javascript(
        &script,
        Some("worminal-find"),
        None,
        gio::Cancellable::NONE,
        |_| {},
    );
}
fn completed(browser: &Browser) {
    if browser.select_find.replace(false) && browser.find.has_focus() {
        browser.find.select_region(0, -1);
    }
}
fn close(browser: &Browser) {
    browser.select_find.set(false);
    browser.find.hide();
    present(browser, "clear");
    browser
        .view
        .find_controller()
        .expect("find controller")
        .search_finish();
}
fn search(browser: &Browser) {
    browser.select_find.set(false);
    present(browser, "clear");
    browser.find.style_context().remove_class("error");
    browser.find.set_tooltip_text(Some(
        "Enter: next match; Shift+Enter: previous; Escape: select result",
    ));
    let controller = browser.view.find_controller().expect("find controller");
    let text = browser.find.text();
    if !gtk::prelude::WidgetExt::is_visible(&browser.find) || text.is_empty() {
        controller.search_finish();
    } else {
        controller.search(
            &text,
            (FindOptions::CASE_INSENSITIVE | FindOptions::WRAP_AROUND).bits(),
            u32::MAX,
        );
    }
}
pub(crate) fn connect(browser: &Rc<Browser>) {
    browser.view.connect_mouse_target_changed(glib::clone!(@weak browser => move |_, hit, _| {
        let uri = hit.link_uri();
        browser.hovering_link.set(uri.is_some());
        browser.emit(worminal_browser_api::WORMINAL_BROWSER_HOVER, uri.as_deref().unwrap_or(""));
    }));
    browser.view.connect_query_tooltip(
        glib::clone!(@weak browser => @default-return false, move |_, _, _, _, _| {
            browser.hovering_link.get()
        }),
    );
    browser.view.connect_leave_notify_event(
        glib::clone!(@weak browser => @default-return glib::Propagation::Proceed, move |_, _| {
            browser.hovering_link.set(false);
            browser.emit(worminal_browser_api::WORMINAL_BROWSER_HOVER, "");
            glib::Propagation::Proceed
        }),
    );
    browser
        .location
        .connect_activate(glib::clone!(@weak browser => move |entry| {
            let input = entry.text();
            let text = input.trim();
            if text.is_empty() { return; }
            if glib::Uri::parse_scheme(text).is_some() {
                browser.view.load_uri(text);
            } else {
                browser.view.load_uri(&format!("https://{text}"));
            }
            entry.hide();
            browser.view.grab_focus();
        }));
    browser
        .find
        .connect_changed(glib::clone!(@weak browser => move |_| search(&browser)));
    let controller = browser.view.find_controller().expect("find controller");
    controller.connect_found_text(glib::clone!(@weak browser => move |_, _| {
        if gtk::prelude::WidgetExt::is_visible(&browser.find) { present(&browser, "show"); } completed(&browser);
    }));
    controller.connect_failed_to_find_text(glib::clone!(@weak browser => move |_| {
        completed(&browser);
        if gtk::prelude::WidgetExt::is_visible(&browser.find) && !browser.find.text().is_empty() {
            present(&browser, "clear"); browser.find.style_context().add_class("error");
            browser.find.set_tooltip_text(Some("No matches"));
        }
    }));
    browser
        .view
        .connect_title_notify(glib::clone!(@weak browser => move |_| browser.changed(false)));
    browser
        .view
        .connect_uri_notify(glib::clone!(@weak browser => move |_| browser.changed(true)));
    browser
        .view
        .connect_load_changed(glib::clone!(@weak browser => move |_, event| {
            if event == LoadEvent::Started {
                browser.hovering_link.set(false);
                browser.emit(worminal_browser_api::WORMINAL_BROWSER_HOVER, "");
                browser.notice(None); close(&browser);
            }
            browser.changed(false);
        }));
    browser.view.connect_load_failed(glib::clone!(@weak browser => @default-return true, move |view, _, url, error| {
        // Downloads/media hand off provisionally; alternate HTML would abort their loader.
        if !error.matches(NetworkError::Cancelled)
            && !error.matches(PolicyError::FrameLoadInterruptedByPolicyChange)
            && !error.matches(PluginError::WillHandleLoad) { error_page(view, url, error.message()); }
        true
    }));
    connect_certificate_exception(browser);
    browser
        .view
        .connect_web_process_terminated(glib::clone!(@weak browser => move |_, reason| {
            browser.notice(Some("The page renderer stopped. Press Ctrl+R to reopen this page."));
            eprintln!("worminal: renderer stopped in owner {} ({reason:?})", std::process::id());
        }));
}
fn connect_certificate_exception(browser: &Rc<Browser>) {
    browser
        .trust_certificate
        .connect_clicked(glib::clone!(@weak browser => move |_| {
            let failure = browser.failed_certificate.borrow_mut().take();
            browser.trust_certificate.hide();
            let Some((url, certificate)) = failure else { return; };
            if browser.view.uri().as_deref() != Some(url.as_str()) { return; }
            let Ok(uri) = glib::Uri::parse(&url, glib::UriFlags::NONE) else { return; };
            if let (Some(host), Some(context)) = (uri.host(), browser.view.context()) {
                crate::trust::allow(&browser.profile, &context, &certificate, &host);
                browser.view.load_uri(&url);
                browser.view.grab_focus();
            }
        }));
    browser
        .view
        .connect_uri_notify(glib::clone!(@weak browser => move |view| {
            let current = view.uri();
            let mut failure = browser.failed_certificate.borrow_mut();
            if failure.as_ref().is_some_and(|(url, _)| current.as_deref() != Some(url.as_str())) {
                failure.take();
                drop(failure);
                browser.trust_certificate.hide();
            }
        }));
    browser.view.connect_load_failed_with_tls_errors(glib::clone!(
        @weak browser => @default-return true, move |view, url, certificate, errors| {
            error_page(view, url, &format!(
                "Certificate validation failed ({errors:?}) for {url}. Connection blocked."
            ));
            *browser.failed_certificate.borrow_mut() = Some((url.to_owned(), certificate.clone()));
            browser.trust_certificate.show();
            true
        }
    ));
}
fn error_page(view: &WebView, url: &str, message: &str) {
    let html = include_str!("../../../src/gtk/browser-error.html")
        .replace("{{message}}", &glib::markup_escape_text(message));
    view.load_alternate_html(&html, url, None);
}
pub(crate) fn shortcut(browser: &Browser, value: u32, modifiers: u32) -> bool {
    let value = gtk::gdk::keys::Key::from(value).to_lower();
    let mods =
        Mod::from_bits_truncate(modifiers) & (Mod::CONTROL_MASK | Mod::SHIFT_MASK | Mod::MOD1_MASK);
    if mods == Mod::CONTROL_MASK && value == key::f {
        browser.location.hide();
        browser.find.show();
        search(browser);
        browser.select_find.set(!browser.find.text().is_empty());
        browser.find.grab_focus();
        browser.find.select_region(0, -1);
    } else if gtk::prelude::WidgetExt::is_visible(&browser.find)
        && browser.find.has_focus()
        && [key::Return, key::KP_Enter].contains(&value)
        && (mods.is_empty() || mods == Mod::SHIFT_MASK)
    {
        if !browser.find.text().is_empty() {
            let controller = browser.view.find_controller().expect("find controller");
            if mods.is_empty() {
                controller.search_next();
            } else {
                controller.search_previous();
            }
        }
    } else if mods == Mod::CONTROL_MASK && value == key::k {
        close(browser);
        let uri = browser.url.borrow().clone();
        browser
            .location
            .set_text(if uri == "about:blank" { "" } else { &uri });
        browser.location.show();
        browser.location.grab_focus();
        browser.location.select_region(0, -1);
    } else if mods == Mod::MOD1_MASK && [key::Left, key::Right].contains(&value) {
        if value == key::Left {
            browser.view.go_back();
        } else {
            browser.view.go_forward();
        }
    } else if worminal_browser_api::is_hard_reload(*value, modifiers)
        || (mods == Mod::CONTROL_MASK && value == key::r)
        || (mods.is_empty() && value == key::F5)
    {
        browser.notice(None);
        if browser.view.uri().is_none_or(|uri| uri.is_empty()) {
            // A crashed renderer has no reloadable WebKit URI; changed() retains the recovery target.
            // load_uri synchronously emits URI notifications: release the borrow before entering WebKit.
            let url = browser.url.borrow().clone();
            browser.view.load_uri(&url);
        } else if worminal_browser_api::is_hard_reload(*value, modifiers) {
            browser.view.reload_bypass_cache();
        } else {
            browser.view.reload();
        }
    } else if mods.is_empty() && value == key::F12 {
        if let Some(inspector) = browser.view.inspector() {
            if inspector.web_view().is_some() {
                inspector.close();
            } else {
                inspector.show();
            }
        }
    } else if mods.is_empty()
        && value == key::Escape
        && (gtk::prelude::WidgetExt::is_visible(&browser.find)
            || gtk::prelude::WidgetExt::is_visible(&browser.location)
            || browser.view.is_loading())
    {
        if gtk::prelude::WidgetExt::is_visible(&browser.find) {
            close(browser);
            present(browser, "accept");
        } else if gtk::prelude::WidgetExt::is_visible(&browser.location) {
            browser.location.hide();
        } else {
            browser.view.stop_loading();
        }
        browser.view.grab_focus();
    } else {
        return false;
    }
    true
}
