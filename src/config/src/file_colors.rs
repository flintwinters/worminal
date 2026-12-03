//! `worminal.file_colors`: how the file sidebar styles names. Styles are Worminal words such as
//! `bold blue` or `#aadc96 on red` rather than SGR codes; `worminald config import-ls-colors` translates an
//! `LS_COLORS` value into them once, so the daemon never depends on a shell's environment.
use serde_json::{Map, Value};
use worminal_protocol::{
    cell::{
        ATTR_BLINK, ATTR_BOLD, ATTR_FAINT, ATTR_INVISIBLE, ATTR_ITALIC, ATTR_REVERSE, ATTR_STRUCK,
        ATTR_UNDERLINE, COLOR_DEFAULT_BACKGROUND, COLOR_DEFAULT_FOREGROUND, COLOR_TRUECOLOR,
    },
    worp::events::FileStyle,
};

const COLOR_NAMES: [&str; 8] = [
    "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white",
];
const ATTRIBUTES: [(&str, u32); 8] = [
    ("bold", ATTR_BOLD),
    ("faint", ATTR_FAINT),
    ("italic", ATTR_ITALIC),
    ("underline", ATTR_UNDERLINE),
    ("blink", ATTR_BLINK),
    ("reverse", ATTR_REVERSE),
    ("invisible", ATTR_INVISIBLE),
    ("struck", ATTR_STRUCK),
];

/// Each kind's key, its `LS_COLORS` code, and GNU dircolors' default, most specific first within a family.
/// A kind styled `default` falls back to the more general one (`orphan` to `link`, `sticky` to `directory`,
/// `setuid` to `executable` to `file`), as `ls` does.
pub const KINDS: [(&str, &str, &str); 14] = [
    ("directory", "di", "bold blue"),
    ("sticky_other_writable", "tw", "black on green"),
    ("other_writable", "ow", "blue on green"),
    ("sticky", "st", "white on blue"),
    ("link", "ln", "bold cyan"),
    ("orphan", "or", "bold red on black"),
    ("fifo", "pi", "yellow on black"),
    ("socket", "so", "bold magenta"),
    ("block_device", "bd", "bold yellow on black"),
    ("char_device", "cd", "bold yellow on black"),
    ("setuid", "su", "white on red"),
    ("setgid", "sg", "black on yellow"),
    ("executable", "ex", "bold green"),
    ("file", "fi", "default"),
];

fn kind(key: &str) -> usize {
    KINDS
        .iter()
        .position(|(name, ..)| *name == key)
        .expect("a listed kind")
}

/// Resolved `worminal.file_colors`: a style per kind (`default` defers to the general kind) and name
/// suffixes, which style regular files that no more specific kind claims.
#[derive(Clone, Debug, PartialEq)]
pub struct FileColors {
    kinds: [FileStyle; KINDS.len()],
    suffixes: Vec<(String, FileStyle)>,
}

impl Default for FileColors {
    fn default() -> Self {
        Self {
            kinds: KINDS.map(|(.., default)| parse(default).expect("valid default")),
            suffixes: Vec::new(),
        }
    }
}

// POSIX `st_mode` bits, fixed on every Unix the daemon runs on.
const FORMAT: u32 = 0o170_000;
const DIRECTORY: u32 = 0o040_000;
const LINK: u32 = 0o120_000;
const FIFO: u32 = 0o010_000;
const SOCKET: u32 = 0o140_000;
const BLOCK: u32 = 0o060_000;
const CHAR: u32 = 0o020_000;
const SETUID: u32 = 0o4000;
const SETGID: u32 = 0o2000;
const STICKY: u32 = 0o1000;
const OTHER_WRITABLE: u32 = 0o002;
const EXECUTABLE: u32 = 0o111;

impl FileColors {
    /// The style of an entry from its own (`lstat`) mode; `broken` says a link's target is missing.
    pub fn style(&self, mode: u32, broken: bool, name: &[u8]) -> FileStyle {
        let flagged = |bit: u32, key: &'static str| (mode & bit == bit).then_some(key);
        let chain: [Option<&str>; 3] = match mode & FORMAT {
            DIRECTORY => [
                flagged(STICKY | OTHER_WRITABLE, "sticky_other_writable"),
                flagged(OTHER_WRITABLE, "other_writable").or(flagged(STICKY, "sticky")),
                Some("directory"),
            ],
            LINK => [broken.then_some("orphan"), Some("link"), None],
            FIFO => [Some("fifo"), None, None],
            SOCKET => [Some("socket"), None, None],
            BLOCK => [Some("block_device"), None, None],
            CHAR => [Some("char_device"), None, None],
            _ => [
                flagged(SETUID, "setuid").or(flagged(SETGID, "setgid")),
                (mode & EXECUTABLE != 0).then_some("executable"),
                None,
            ],
        };
        let styled =
            |key: &str| Some(self.kinds[kind(key)]).filter(|style| *style != FileStyle::default());
        if let Some(style) = chain.into_iter().flatten().find_map(styled) {
            return style;
        }
        if mode & FORMAT == LINK {
            return FileStyle::default();
        }
        self.suffix(name).unwrap_or(self.kinds[kind("file")])
    }

    /// The longest matching suffix, ignoring ASCII case; an exact-case match wins a tie.
    fn suffix(&self, name: &[u8]) -> Option<FileStyle> {
        self.suffixes
            .iter()
            .filter(|(suffix, _)| {
                name.len() >= suffix.len()
                    && name[name.len() - suffix.len()..].eq_ignore_ascii_case(suffix.as_bytes())
            })
            .max_by_key(|(suffix, _)| (suffix.len(), name.ends_with(suffix.as_bytes())))
            .map(|(_, style)| *style)
    }

    pub fn resolve(table: &Value) -> Result<Self, String> {
        let mut colors = Self::default();
        let Some(table) = table.as_object() else {
            return Ok(colors);
        };
        for (key, value) in table {
            let name = format!("worminal.file_colors.{key}");
            if key == "suffixes" {
                let suffixes = value
                    .as_object()
                    .ok_or_else(|| format!("{name} must be a mapping"))?;
                for (suffix, value) in suffixes {
                    if suffix.is_empty() {
                        return Err(format!("{name} keys must be nonempty"));
                    }
                    colors
                        .suffixes
                        .push((suffix.clone(), style(value, &format!("{name}.{suffix}"))?));
                }
            } else if KINDS.iter().any(|(kind, ..)| kind == key) {
                colors.kinds[kind(key)] = style(value, &name)?;
            } else {
                return Err(format!("{name} is not a file kind or suffixes"));
            }
        }
        Ok(colors)
    }

    /// The `worminal.file_colors` mapping that resolves to these colors, in canonical words.
    pub fn to_json(&self) -> Value {
        let mut table: Map<String, Value> = KINDS
            .iter()
            .zip(self.kinds)
            .map(|((name, ..), style)| ((*name).into(), format(style).into()))
            .collect();
        let suffixes: Map<String, Value> = self
            .suffixes
            .iter()
            .map(|(suffix, style)| (suffix.clone(), format(*style).into()))
            .collect();
        table.insert("suffixes".into(), suffixes.into());
        table.into()
    }
}

fn style(value: &Value, name: &str) -> Result<FileStyle, String> {
    value
        .as_str()
        .ok_or_else(|| format!("{name} must be a style string"))
        .and_then(|text| parse(text).map_err(|error| format!("{name}: {error}")))
}

fn color(word: &str) -> Option<u32> {
    if word == "default" {
        return None;
    }
    let named = |word: &str| COLOR_NAMES.iter().position(|name| *name == word);
    let index = if let Some(digits) = word.strip_prefix('#') {
        return (digits.len() == 6)
            .then(|| u32::from_str_radix(digits, 16).ok())
            .flatten()
            .map(|rgb| COLOR_TRUECOLOR | rgb);
    } else if let Some(name) = word.strip_prefix("bright-") {
        named(name).map(|index| index + 8)
    } else if let Some(number) = word.strip_prefix("color") {
        number.parse().ok().filter(|index| *index < 256)
    } else {
        named(word)
    };
    index.map(|index| index as u32)
}

/// `[ATTRIBUTE...] [COLOR] [on COLOR]`, where a color is `default`, black..white, `bright-<name>`,
/// `color0`..`color255` or `#rrggbb`. `default` alone is unstyled.
pub fn parse(text: &str) -> Result<FileStyle, String> {
    let invalid = |word: &str| format!("'{word}' is not an attribute or color in '{text}'");
    let mut style = FileStyle::default();
    let (mut foreground, mut background) = (false, false);
    let mut words = text.split_whitespace();
    while let Some(word) = words.next() {
        if let Some((_, bit)) = ATTRIBUTES.iter().find(|(name, _)| *name == word) {
            style.attributes |= bit;
            continue;
        }
        let (slot, seen, default, word) = if word == "on" {
            let word = words
                .next()
                .ok_or_else(|| format!("'on' needs a color in '{text}'"))?;
            (
                &mut style.background,
                &mut background,
                COLOR_DEFAULT_BACKGROUND,
                word,
            )
        } else {
            (
                &mut style.foreground,
                &mut foreground,
                COLOR_DEFAULT_FOREGROUND,
                word,
            )
        };
        if std::mem::replace(seen, true) {
            return Err(invalid(word));
        }
        *slot = match color(word) {
            Some(value) => value,
            None if word == "default" => default,
            None => return Err(invalid(word)),
        };
    }
    Ok(style)
}

fn color_word(value: u32) -> String {
    match value {
        COLOR_DEFAULT_FOREGROUND | COLOR_DEFAULT_BACKGROUND => "default".into(),
        0..8 => COLOR_NAMES[value as usize].into(),
        8..16 => format!("bright-{}", COLOR_NAMES[value as usize - 8]),
        16..256 => format!("color{value}"),
        _ => format!("#{:06x}", value & 0xff_ffff),
    }
}

/// The canonical words for a style; `parse` reads them back unchanged.
pub fn format(style: FileStyle) -> String {
    let mut words: Vec<String> = ATTRIBUTES
        .iter()
        .filter(|(_, bit)| style.attributes & bit != 0)
        .map(|(name, _)| (*name).into())
        .collect();
    if style.foreground != COLOR_DEFAULT_FOREGROUND {
        words.push(color_word(style.foreground));
    }
    if style.background != COLOR_DEFAULT_BACKGROUND {
        words.extend(["on".into(), color_word(style.background)]);
    }
    if words.is_empty() {
        "default".into()
    } else {
        words.join(" ")
    }
}

/// An SGR parameter string (`01;38;2;170;220;150`) as a style.
fn sgr(text: &str) -> Result<FileStyle, String> {
    let invalid = || format!("unsupported SGR '{text}'");
    let mut style = FileStyle::default();
    let codes: Vec<u32> = text
        .split(';')
        .filter(|code| !code.is_empty())
        .map(|code| code.parse().map_err(|_| invalid()))
        .collect::<Result<_, _>>()?;
    let mut codes = codes.into_iter();
    while let Some(code) = codes.next() {
        let attribute = |index: usize| ATTRIBUTES[index].1;
        match code {
            0 => style = FileStyle::default(),
            1 => style.attributes |= ATTR_BOLD,
            2 => style.attributes |= ATTR_FAINT,
            3 => style.attributes |= ATTR_ITALIC,
            4 => style.attributes |= ATTR_UNDERLINE,
            5 | 6 => style.attributes |= ATTR_BLINK,
            7 => style.attributes |= ATTR_REVERSE,
            8 => style.attributes |= ATTR_INVISIBLE,
            9 => style.attributes |= ATTR_STRUCK,
            22 => style.attributes &= !(attribute(0) | attribute(1)),
            23..=25 => style.attributes &= !attribute(code as usize - 21),
            27..=29 => style.attributes &= !attribute(code as usize - 22),
            30..=37 => style.foreground = code - 30,
            39 => style.foreground = COLOR_DEFAULT_FOREGROUND,
            40..=47 => style.background = code - 40,
            49 => style.background = COLOR_DEFAULT_BACKGROUND,
            90..=97 => style.foreground = code - 82,
            100..=107 => style.background = code - 92,
            38 | 48 => {
                let value = match codes.next() {
                    Some(5) => codes.next().filter(|index| *index < 256),
                    Some(2) => {
                        let rgb: Vec<u32> = codes.by_ref().take(3).collect();
                        (rgb.len() == 3 && rgb.iter().all(|part| *part < 256))
                            .then(|| COLOR_TRUECOLOR | rgb[0] << 16 | rgb[1] << 8 | rgb[2])
                    }
                    _ => None,
                }
                .ok_or_else(invalid)?;
                if code == 38 {
                    style.foreground = value;
                } else {
                    style.background = value;
                }
            }
            _ => return Err(invalid()),
        }
    }
    Ok(style)
}

/// Translate `LS_COLORS` into a `worminal.file_colors` mapping, with a note for each entry it cannot carry
/// (codes for long listings or terminals, capabilities, `ln=target`, multiply linked files).
pub fn import_ls_colors(text: &str) -> (Value, Vec<String>) {
    let mut kinds = Map::new();
    let mut suffixes = Map::new();
    let mut normal = None;
    let mut skipped = Vec::new();
    for entry in text.split(':').filter(|entry| !entry.is_empty()) {
        let Some((key, value)) = entry.split_once('=') else {
            skipped.push(format!("{entry}: not KEY=VALUE"));
            continue;
        };
        let style = match sgr(value) {
            Ok(style) => format(style),
            Err(error) => {
                skipped.push(format!("{key}: {error}"));
                continue;
            }
        };
        if let Some(suffix) = key.strip_prefix('*') {
            if suffix.is_empty() || suffix.contains('*') {
                skipped.push(format!("{key}: only '*SUFFIX' patterns are supported"));
            } else {
                suffixes.insert(suffix.into(), Value::String(style));
            }
        } else if key == "no" {
            normal = Some(style);
        } else if let Some((name, ..)) = KINDS.iter().find(|(_, code, _)| *code == key) {
            kinds.insert((*name).into(), Value::String(style));
        } else {
            skipped.push(format!("{key}: no file sidebar equivalent"));
        }
    }
    if let Some(normal) = normal.filter(|_| !kinds.contains_key("file")) {
        kinds.insert("file".into(), Value::String(normal));
    }
    if !suffixes.is_empty() {
        kinds.insert("suffixes".into(), Value::Object(suffixes));
    }
    (Value::Object(kinds), skipped)
}

/// `worminal.yaml` text with its `worminal.file_colors` replaced by `ls_colors`, plus the import's notes.
/// Other settings keep their values; like every rewrite through `sync::render`, comments are not kept.
pub fn import_into(config: &str, ls_colors: &str) -> Result<(String, Vec<String>), String> {
    let (table, skipped) = import_ls_colors(ls_colors);
    FileColors::resolve(&table)?;
    let prefix = ["worminal".to_owned(), "file_colors".to_owned()];
    let mut flat = crate::sync::parse(config)?;
    flat.retain(|path, _| !path.starts_with(&prefix));
    flat.extend(crate::sync::flatten(
        &serde_json::json!({"worminal": {"file_colors": table}}),
    ));
    Ok((crate::sync::render(&flat), skipped))
}

#[cfg(test)]
#[path = "file_colors_tests.rs"]
mod tests;
