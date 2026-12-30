use super::*;
use crate::source::{effective, read};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/alacritty")
}

fn resolve(config: Value) -> Result<Settings, String> {
    Settings::resolve(&config)
}

fn color(settings: &Settings, index: usize) -> &str {
    settings.colors[index].as_deref().unwrap()
}

#[test]
fn defaults_match_alacritty_palette_and_shared_font() {
    let settings = resolve(json!({})).unwrap();
    assert_eq!(settings.colors.len(), COLOR_COUNT);
    for (index, expected) in [
        (0, "#181818"),
        (1, "#ac4242"),
        (15, "#f8f8f8"),
        (258, "#d8d8d8"),
        (259, "#181818"),
        (261, "#0f0f0f"),
        (269, "#8e8e8e"),
    ] {
        assert_eq!(color(&settings, index), expected);
    }
    assert!(
        settings.colors[16].is_none(),
        "unset indexed colors stay synthesized by renderers"
    );
    assert_eq!(
        settings.font_family.as_deref(),
        Some("DejaVu Sans Mono, Atkinson Hyperlegible Mono")
    );
    assert_eq!(
        (
            settings.font_size,
            settings.font_offset_y,
            settings.glyph_offset_y
        ),
        (9.0, -3, 0)
    );
    assert_eq!(
        (settings.history_size, settings.scroll_multiplier),
        (10000, 3)
    );
    assert!(!settings.bold_bright && !settings.update_notifications);
    assert!(settings.group_tabs_by_title, "grouping is on by default");
    assert!(settings.restore_layout, "layouts are restored by default");
    assert!(!settings.file_sidebar, "the file sidebar is off by default");
    assert!(
        !settings.unbookmarked_stars,
        "only bookmarked tabs show a star by default"
    );
    assert!(
        settings.wsl_window_frame,
        "WSL frame styling is on by default"
    );
}

#[test]
fn partial_font_override_keeps_other_shared_defaults() {
    let settings = resolve(json!({"font": {"size": 12}})).unwrap();
    assert_eq!(
        settings.font_family.as_deref(),
        Some("DejaVu Sans Mono, Atkinson Hyperlegible Mono")
    );
    assert_eq!((settings.font_size, settings.font_offset_y), (12.0, -3));
    let settings =
        resolve(json!({"font": {"normal": {"family": "monospace"}, "offset": {"y": 0}}})).unwrap();
    assert_eq!(
        (
            settings.font_family.as_deref(),
            settings.font_offset_y,
            settings.font_size
        ),
        (Some("monospace"), 0, 9.0)
    );
}

#[test]
fn imports_override_by_key_and_missing_imports_are_skipped() {
    let settings = resolve(read(&fixtures().join("main.toml")).unwrap()).unwrap();
    for (index, expected) in [
        (1, "#abcdef"),
        (12, "#aabbcc"),
        (196, "#123456"),
        (256, "#eeeeee"),
        (257, "#454545"),
        (258, "#eeeeee"),
        (259, "#222222"),
        (260, "#fedcba"),
        (261, "#0f0f0f"),
        (263, "#556677"),
        (264, "#a17e4d"),
        (269, "#808080"),
    ] {
        assert_eq!(color(&settings, index), expected, "slot {index}");
    }
    assert_eq!(settings.font_family.as_deref(), Some("Iosevka Term"));
    assert_eq!((settings.history_size, settings.scroll_multiplier), (64, 5));
}

#[test]
fn hex_prefix_and_derived_dim_colors() {
    let settings = resolve(json!({"colors": {"normal": {"red": "0x123456"},
        "primary": {"foreground": "0xabcdef"}}}))
    .unwrap();
    assert_eq!(color(&settings, 1), "#123456");
    assert_eq!(color(&settings, 262), "#0b2238");
    assert_eq!(color(&settings, 269), "#70879d");
}

#[test]
fn unquoted_yaml_hex_colors_are_integers_but_still_colors() {
    let config: Value =
        serde_yaml_ng::from_str("colors:\n  primary:\n    foreground: 0xabcdef\n").unwrap();
    assert_eq!(color(&resolve(config).unwrap(), 258), "#abcdef");
}

#[test]
fn legacy_alacritty_yaml_is_compiled() {
    let settings = resolve(read(&fixtures().join("alacritty.yml")).unwrap()).unwrap();
    assert_eq!(
        settings.font_family.as_deref(),
        Some("Input Mono Condensed")
    );
    assert_eq!(
        (
            settings.font_size,
            settings.font_offset_y,
            settings.glyph_offset_y
        ),
        (6.0, -7, -4)
    );
    assert!(settings.bold_bright);
    assert_eq!(
        (
            color(&settings, 1),
            color(&settings, 258),
            color(&settings, 259)
        ),
        ("#abcdef", "#f9e7c4", "#1d1f21")
    );
}

#[test]
fn worminal_yaml_overrides_alacritty_by_key() {
    let worminal = fixtures().join("worminal.yaml");
    let merged = effective(Some(&fixtures().join("main.toml")), Some(&worminal)).unwrap();
    let settings = resolve(merged).unwrap();
    assert_eq!(settings.font_size, 11.0, "worminal.yaml wins");
    assert_eq!(
        settings.font_family.as_deref(),
        Some("Iosevka Term"),
        "Alacritty fills the rest"
    );
    assert!(settings.update_notifications);
}

#[test]
fn import_cycles_and_bad_types_are_rejected() {
    assert!(read(&fixtures().join("cycle_a.toml"))
        .unwrap_err()
        .contains("cycle"));
    for (config, message) in [
        (json!({"font": {"offset": {"y": 1.5}}}), "font.offset.y"),
        (
            json!({"font": {"glyph_offset": {"y": 1.5}}}),
            "font.glyph_offset.y",
        ),
        (json!({"font": {"size": -1}}), "font.size"),
        (
            json!({"font": {"normal": {"family": ""}}}),
            "font.normal.family",
        ),
        (
            json!({"font": {"normal": {"family": 42}}}),
            "font.normal.family",
        ),
        (
            json!({"scrolling": {"history": 100_001}}),
            "scrolling.history",
        ),
        (
            json!({"scrolling": {"multiplier": 0}}),
            "scrolling.multiplier",
        ),
        (
            json!({"colors": {"normal": {"red": "red; }"}}}),
            "colors.normal.red",
        ),
        (
            json!({"colors": {"indexed_colors": [{"index": 3, "color": "#000000"}]}}),
            "16 through 255",
        ),
        (
            json!({"worminal": {"update_notifications": "yes"}}),
            "worminal.update_notifications",
        ),
        (
            json!({"worminal": {"group_tabs_by_title": 1}}),
            "worminal.group_tabs_by_title",
        ),
    ] {
        let error = resolve(config).unwrap_err();
        assert!(error.contains(message), "{error} should mention {message}");
    }
}

#[test]
fn pin_star_setting_supports_the_legacy_spelling() {
    for key in ["unpinned_stars", "unbookmarked_stars"] {
        let mut worminal = serde_json::Map::new();
        worminal.insert(key.into(), json!(true));
        assert!(
            resolve(json!({"worminal": worminal}))
                .unwrap()
                .unbookmarked_stars
        );
    }
    assert!(
        !resolve(json!({"worminal": {"unpinned_stars": false, "unbookmarked_stars": true}}))
            .unwrap()
            .unbookmarked_stars
    );
}

#[test]
fn legacy_bold_setting_at_root_and_notifications_flag() {
    assert!(
        resolve(json!({"draw_bold_text_with_bright_colors": true}))
            .unwrap()
            .bold_bright
    );
    assert!(
        resolve(json!({"worminal": {"update_notifications": true}}))
            .unwrap()
            .update_notifications
    );
    assert!(
        !resolve(json!({"worminal": {"group_tabs_by_title": false}}))
            .unwrap()
            .group_tabs_by_title
    );
}

mod sync_tests {
    use crate::sync::{merge3, parse, render, Prefer};

    fn flat(text: &str) -> crate::sync::Flat {
        parse(text).unwrap()
    }

    #[test]
    fn independent_changes_on_both_sides_combine() {
        let base = flat("font:\n  size: 9\nscrolling:\n  history: 100\n");
        let local = flat("font:\n  size: 12\nscrolling:\n  history: 100\n");
        let remote = flat("font:\n  size: 9\nscrolling:\n  history: 500\n");
        let merged = merge3(&base, &local, &remote, Prefer::Neither);
        assert!(merged.conflicts.is_empty());
        assert_eq!(merged.local, merged.remote);
        assert_eq!(
            render(&merged.local),
            "font:\n  size: 12\nscrolling:\n  history: 500\n"
        );
        assert_eq!(merged.base, merged.local);
    }

    #[test]
    fn same_change_agrees_and_deletions_propagate_unless_other_side_changed() {
        let base = flat("a: 1\nb: 1\nc: 1\n");
        let local = flat("a: 2\nc: 5\n");
        let remote = flat("a: 2\nb: 1\nc: 1\n");
        let merged = merge3(&base, &local, &remote, Prefer::Neither);
        assert!(merged.conflicts.is_empty());
        assert_eq!(
            render(&merged.remote),
            "a: 2\nc: 5\n",
            "b deleted locally, c changed locally"
        );
        let remote = flat("a: 1\nb: 7\nc: 1\n");
        let merged = merge3(&base, &flat("a: 1\nc: 1\n"), &remote, Prefer::Neither);
        assert_eq!(
            merged.conflicts,
            ["b"],
            "deleted on one side, changed on the other"
        );
    }

    #[test]
    fn conflicts_leave_both_sides_and_base_untouched_until_preferred() {
        let base = flat("font:\n  size: 9\nx: 1\n");
        let local = flat("font:\n  size: 10\nx: 2\n");
        let remote = flat("font:\n  size: 11\nx: 1\n");
        let merged = merge3(&base, &local, &remote, Prefer::Neither);
        assert_eq!(merged.conflicts, ["font.size"]);
        assert_eq!(render(&merged.local), "font:\n  size: 10\nx: 2\n");
        assert_eq!(render(&merged.remote), "font:\n  size: 11\nx: 2\n");
        assert_eq!(render(&merged.base), "font:\n  size: 9\nx: 2\n");
        let merged = merge3(&base, &local, &remote, Prefer::Remote);
        assert!(merged.conflicts.is_empty());
        assert_eq!(render(&merged.local), "font:\n  size: 11\nx: 2\n");
    }

    #[test]
    fn first_sync_without_base_conflicts_only_where_values_differ() {
        let merged = merge3(
            &flat(""),
            &flat("a: 1\nb: 2\n"),
            &flat("a: 1\nb: 3\nc: 4\n"),
            Prefer::Neither,
        );
        assert_eq!(merged.conflicts, ["b"]);
        assert_eq!(render(&merged.local), "a: 1\nb: 2\nc: 4\n");
    }

    #[test]
    fn non_mapping_documents_are_rejected() {
        assert!(parse("- 1\n").is_err());
        assert!(parse("").unwrap().is_empty());
    }
}

#[test]
fn the_example_is_the_default_configuration_and_names_only_known_keys() {
    let example: Value = serde_yaml_ng::from_str(EXAMPLE).unwrap();
    assert_eq!(
        resolve(example.clone()).unwrap(),
        resolve(json!({})).unwrap()
    );
    assert!(
        unknown_keys(&example).is_empty(),
        "{:?}",
        unknown_keys(&example)
    );
}

#[test]
fn sidebar_sort_settings_validate_and_round_trip() {
    for by in ["name", "extension", "modified", "size"] {
        let sort = json!({"by": by, "descending": true, "folders_first": false});
        let config = json!({"worminal": {"file_sort": sort}});
        assert!(unknown_keys(&config).is_empty());
        assert_eq!(resolve(config).unwrap().to_json()["file_sort"], sort);
    }
    for invalid in [
        json!("name"),
        json!({"by": "date"}),
        json!({"descending": 1}),
        json!({"folders_first": "yes"}),
    ] {
        assert!(resolve(json!({"worminal": {"file_sort": invalid}}))
            .unwrap_err()
            .contains("worminal.file_sort"));
    }
}

#[test]
fn unknown_keys_flag_typos_but_not_supported_spellings() {
    let config: Value = serde_yaml_ng::from_str(
        "font: {size: 10, nmal: {family: x}}\nwindow: {opacity: 0.9}\n\
         colors: {normal: {red: '#ff0000', pink: '#ffffff'}, indexed_colors: []}\n\
         general: {import: [], live_config_reload: true}\nworminal: {group_tabs_by_title: false, tabs: 1, \
         file_colors: {link: x, folder: y, suffixes: {.tar: z}}}\n",
    )
    .unwrap();
    assert_eq!(
        unknown_keys(&config),
        [
            "colors.normal.pink",
            "font.nmal",
            "general.live_config_reload",
            "window",
            "worminal.file_colors.folder",
            "worminal.tabs"
        ]
    );
}

#[test]
fn the_reference_lists_every_command_and_setting() {
    let text = help();
    for word in [
        "--paths",
        "--json",
        "--example",
        "sync",
        "font.size",
        "scrolling.history",
        "colors.indexed_colors",
        "worminal.group_tabs_by_title",
        "worminal.unpinned_stars",
        "worminal.restore_layout",
        "worminal.file_sidebar",
        "worminal.file_sort.by",
        "worminal.file_sort.descending",
        "worminal.file_sort.folders_first",
        "worminal.file_colors.suffixes",
        "import-ls-colors",
        "sticky_other_writable",
        "WORMINAL_CONFIG",
        "bookmarks.yaml",
        "{directory: /abs/path",
        "restarts",
    ] {
        assert!(text.contains(word), "help omits {word}");
    }
}

#[test]
fn concurrent_sync_writes_to_one_peer_all_succeed() {
    // Every window links to every master, so several connections exchange with one peer at once.
    let directory =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../build/checks/config-sync-writes");
    let _ = std::fs::remove_dir_all(&directory);
    let path = directory.join("peer.yaml");
    let writers: Vec<_> = (0..4)
        .map(|writer| {
            let path = path.clone();
            std::thread::spawn(move || {
                (0..200).try_for_each(|round| {
                    crate::sync::write_atomic(&path, &format!("{writer}:{round}\n"))
                })
            })
        })
        .collect();
    for writer in writers {
        writer.join().unwrap().expect("a concurrent write failed");
    }
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.ends_with(":199\n"), "torn or stale write: {text:?}");
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn saving_a_key_keeps_the_rest_of_worminal_yaml() {
    // Zoom saves `font.size` on every settled change; it must not disturb neighbouring keys or fail on a new file.
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../build/checks/config-set-key");
    let _ = std::fs::remove_dir_all(&directory);
    let path = directory.join("worminal.yaml");
    crate::sync::set_key_in(&path, &["font", "size"], 13.0.into()).unwrap();
    std::fs::write(
        &path,
        format!(
            "{}worminal:\n  file_sidebar: true\n",
            std::fs::read_to_string(&path).unwrap()
        ),
    )
    .unwrap();
    crate::sync::set_key_in(&path, &["font", "size"], 15.5.into()).unwrap();
    let value: serde_json::Value =
        serde_yaml_ng::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(value["font"]["size"], 15.5);
    assert_eq!(value["worminal"]["file_sidebar"], true);
    std::fs::remove_dir_all(&directory).unwrap();
}
