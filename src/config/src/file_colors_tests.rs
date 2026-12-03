use super::*;
use serde_json::json;
use worminal_protocol::cell::{ATTR_WIDE, COLOR_COUNT};

const FILE: u32 = 0o100_644;

fn colors(table: Value) -> FileColors {
    FileColors::resolve(&table).unwrap()
}

#[test]
fn styles_read_back_in_canonical_words() {
    for text in [
        "default",
        "bold blue",
        "faint italic underline blink reverse invisible struck bright-cyan on color200",
        "#aadc96 on #000000",
        "on red",
    ] {
        assert_eq!(format(parse(text).unwrap()), text);
    }
    assert_eq!(format(parse("  blue   bold ").unwrap()), "bold blue");
    assert_eq!(format(parse("default on default").unwrap()), "default");
    let style = parse("bold #102030 on bright-black").unwrap();
    assert_eq!(
        style,
        FileStyle {
            attributes: ATTR_BOLD,
            foreground: COLOR_TRUECOLOR | 0x102030,
            background: 8,
        }
    );
    assert!(style.valid());
    for invalid in [
        "pink",
        "red blue",
        "on",
        "on red on blue",
        "color256",
        "#12345",
        "wide",
    ] {
        assert!(parse(invalid).is_err(), "{invalid}");
    }
    assert_eq!(
        ATTRIBUTES.iter().fold(0, |all, (_, bit)| all | bit) & ATTR_WIDE,
        0
    );
    assert!(parse("color255").unwrap().foreground < COLOR_COUNT);
}

#[test]
fn kinds_follow_ls_and_fall_back_to_their_general_kind() {
    let defaults = FileColors::default();
    let style = |mode, broken, name: &str| format(defaults.style(mode, broken, name.as_bytes()));
    assert_eq!(style(0o040_755, false, "src"), "bold blue");
    assert_eq!(style(0o041_777, false, "tmp"), "black on green");
    assert_eq!(style(0o040_777, false, "shared"), "blue on green");
    assert_eq!(style(0o041_755, false, "drop"), "white on blue");
    assert_eq!(style(0o120_777, false, "link"), "bold cyan");
    assert_eq!(style(0o120_777, true, "dangling"), "bold red on black");
    assert_eq!(style(0o010_644, false, "pipe"), "yellow on black");
    assert_eq!(style(0o140_755, false, "socket"), "bold magenta");
    assert_eq!(style(0o060_660, false, "sda"), "bold yellow on black");
    assert_eq!(style(0o104_755, false, "sudo"), "white on red");
    assert_eq!(style(0o102_755, false, "wall"), "black on yellow");
    assert_eq!(style(0o100_755, false, "run.sh"), "bold green");
    assert_eq!(style(FILE, false, "notes"), "default");

    let sparse = colors(json!({
        "sticky": "default", "orphan": "default", "setuid": "default", "executable": "default",
        "suffixes": {".sh": "yellow"},
    }));
    let style = |mode, broken, name: &str| format(sparse.style(mode, broken, name.as_bytes()));
    assert_eq!(
        style(0o041_755, false, "drop"),
        "bold blue",
        "sticky falls back to directory"
    );
    assert_eq!(
        style(0o120_777, true, "dangling"),
        "bold cyan",
        "orphan falls back to link"
    );
    assert_eq!(
        style(0o104_755, false, "run.sh"),
        "yellow",
        "setuid falls through to suffixes"
    );
    assert_eq!(
        style(0o120_777, false, "run.sh"),
        "bold cyan",
        "suffixes style only files"
    );
}

#[test]
fn the_longest_suffix_wins_and_exact_case_breaks_ties() {
    let colors = colors(json!({"suffixes": {
        ".gz": "red", ".tar.gz": "blue", ".z": "green", ".Z": "yellow", "akefile": "faint black",
    }}));
    let style = |name: &str| format(colors.style(FILE, false, name.as_bytes()));
    assert_eq!(style("a.tar.gz"), "blue");
    assert_eq!(style("a.GZ"), "red");
    assert_eq!(style("a.z"), "green");
    assert_eq!(style("a.Z"), "yellow");
    assert_eq!(style("Makefile"), "faint black");
    assert_eq!(style("gz"), "default");
}

#[test]
fn configuration_errors_name_the_key() {
    for (table, key) in [
        (
            json!({"directory": "pink"}),
            "worminal.file_colors.directory",
        ),
        (json!({"directory": 4}), "worminal.file_colors.directory"),
        (json!({"folder": "blue"}), "worminal.file_colors.folder"),
        (
            json!({"suffixes": {".x": "on"}}),
            "worminal.file_colors.suffixes..x",
        ),
        (json!({"suffixes": []}), "worminal.file_colors.suffixes"),
    ] {
        let error = FileColors::resolve(&table).unwrap_err();
        assert!(error.contains(key), "{error}");
    }
    let resolved = FileColors::default();
    assert_eq!(FileColors::resolve(&resolved.to_json()).unwrap(), resolved);
}

#[test]
fn ls_colors_import_as_worminal_styles() {
    let (table, skipped) = import_ls_colors(
        "rs=0:di=01;34:ln=target:mh=00:no=00;37:or=40;31;01:tw=30;42:ex=01;32:\
         *.tar=01;31:*.Z=01;31:*akefile=01;30:*.json=00;38;2;170;220;150:*.png=38;5;208:\
         *.x=1;22;4;24;7;27:*.y=91;104:*README*=1:bad:*.q=1;99:",
    );
    assert_eq!(
        table,
        json!({
            "directory": "bold blue",
            "orphan": "bold red on black",
            "sticky_other_writable": "black on green",
            "executable": "bold green",
            "file": "white",
            "suffixes": {
                ".tar": "bold red", ".Z": "bold red", "akefile": "bold black",
                ".json": "#aadc96", ".png": "color208", ".x": "default", ".y": "bright-red on bright-blue",
            },
        })
    );
    let keys: Vec<&str> = skipped
        .iter()
        .map(|note| note.split(':').next().unwrap())
        .collect();
    assert_eq!(keys, ["rs", "ln", "mh", "*README*", "bad", "*.q"]);
    FileColors::resolve(&table).unwrap();
    let (table, _) = import_ls_colors("no=31:fi=32");
    assert_eq!(table, json!({"file": "green"}), "fi wins over no");
}

#[test]
fn imports_replace_only_earlier_file_colors() {
    let config = "# header\nworminal:\n  file_sidebar: true\n  file_colors:\n    link: red\n    \
                  suffixes: {.old: blue}\nfont: {size: 11}\n";
    let (text, skipped) = import_into(config, "di=01;34:*.tar=01;31:rs=0").unwrap();
    assert_eq!(skipped.len(), 1);
    let flat = crate::sync::parse(&text).unwrap();
    let keys: Vec<String> = flat.keys().map(|path| path.join(".")).collect();
    assert_eq!(
        keys,
        [
            "font.size",
            "worminal.file_colors.directory",
            "worminal.file_colors.suffixes..tar",
            "worminal.file_sidebar"
        ]
    );
    let resolved = crate::Settings::resolve(&serde_yaml_ng::from_str(&text).unwrap()).unwrap();
    assert_eq!(
        format(resolved.file_colors.style(FILE, false, b"a.tar")),
        "bold red"
    );
}
