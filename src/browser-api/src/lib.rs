//! Browser module declarations generated from rust_browser_module.h.
#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]
include!(concat!(env!("OUT_DIR"), "/browser.rs"));

/// Ctrl+Shift+R, Ctrl+F5 and Shift+F5 reload past the cache. The browser module performs the reload; the
/// frontend asks first so an SSH proxy tab restarts its tunnel before WebKit issues any request.
pub fn is_hard_reload(keyval: u32, state: u32) -> bool {
    const SHIFT: u32 = 1;
    const CONTROL: u32 = 4;
    const ALT: u32 = 8;
    const R: u32 = 0x72;
    const UPPER_R: u32 = 0x52;
    const F5: u32 = 0xffc2;
    match state & (SHIFT | CONTROL | ALT) {
        mods if mods == SHIFT | CONTROL => keyval == R || keyval == UPPER_R || keyval == F5,
        mods if mods == SHIFT || mods == CONTROL => keyval == F5,
        _ => false,
    }
}

/// The scale a browser tab's content takes at the window's zoom step, which also offsets terminal font points.
pub fn zoom_scale(zoom: f64) -> f64 {
    (1.0 + zoom / 10.0).max(0.25)
}

#[cfg(test)]
mod tests {
    use super::is_hard_reload;

    #[test]
    fn only_cache_bypassing_reload_chords_are_hard() {
        let (shift, control, alt) = (1, 4, 8);
        assert!(is_hard_reload(0x72, shift | control));
        assert!(is_hard_reload(0x52, shift | control));
        assert!(is_hard_reload(0xffc2, shift));
        assert!(is_hard_reload(0xffc2, control));
        assert!(!is_hard_reload(0xffc2, 0));
        assert!(!is_hard_reload(0x72, control));
        assert!(!is_hard_reload(0x72, shift | control | alt));
    }
}
