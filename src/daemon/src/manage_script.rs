//! The commands a listed directory's `manage.py` declares, for the file sidebar's command buttons. The script is
//! read, never run: asking it (`--help`) would execute arbitrary project code and can take seconds. Typer and
//! Click command decorators, direct Typer registrations and argparse subparsers are recognized; anything else
//! (Django's dispatcher, generated commands) declares nothing, and the sidebar shows no buttons.
use std::{fs, io::Read, path::Path};
use worminal_protocol::worp::events::{valid_command_name, MAX_FILE_COMMANDS};

/// The script's name; a change to the file inside a watched directory refreshes the listing.
pub(crate) const NAME: &str = "manage.py";
/// Larger files are not scripts worth reading on every listing.
const MAX_BYTES: u64 = 1 << 20;

/// The commands of `directory/manage.py`, in declaration order; none when it is absent or unreadable.
pub(crate) fn commands(directory: &Path) -> Vec<Vec<u8>> {
    let path = directory.join(NAME);
    let mut source = Vec::new();
    let read = fs::metadata(&path)
        .ok()
        .filter(fs::Metadata::is_file)
        .and_then(|_| fs::File::open(&path).ok())
        .and_then(|file| file.take(MAX_BYTES).read_to_end(&mut source).ok());
    if read.is_none() {
        return Vec::new();
    }
    parse(&String::from_utf8_lossy(&source))
}

/// The commands `source` declares. A decorator without an explicit name takes its function's, lowercased with
/// underscores as dashes, as Typer and Click derive it. Hidden commands, duplicates, and names a shell could
/// misread are dropped.
pub(crate) fn parse(source: &str) -> Vec<Vec<u8>> {
    // A group can be attached after its commands are declared. Collect child receivers first
    // so a leaf never becomes a standalone action just because its definition came first.
    let children: std::collections::HashSet<_> = source
        .lines()
        .filter_map(|line| group(line.trim_start()))
        .map(|(child, _)| child)
        .collect();
    let mut names: Vec<Vec<u8>> = Vec::new();
    let mut add = |name: String| {
        let name = name.into_bytes();
        if valid_command_name(&name) && !names.contains(&name) && names.len() < MAX_FILE_COMMANDS {
            names.push(name);
        }
    };
    // A decorator waiting for its function: whether it hides the command, and the name it gives, if any.
    let mut pending: Option<(bool, Option<String>)> = None;
    let mut lines = source.lines();
    while let Some(line) = lines.next() {
        let line = line.trim_start();
        let declaration = line.strip_prefix('@').unwrap_or(line);
        if declaration
            .split_once('.')
            .is_some_and(|(receiver, _)| children.contains(receiver))
        {
            pending = None;
            continue;
        }
        if let Some((_, args)) = group(line) {
            if let Some(name) = explicit_name(args).filter(|_| !hidden(args)) {
                add(name);
            }
        } else if let Some(rest) = line.strip_prefix('@') {
            let Some(arguments) = decorated_command(rest) else {
                continue;
            };
            // Arguments may continue over the following lines until their parentheses balance.
            let mut arguments = arguments.to_owned();
            while depth(&arguments) > 0 {
                let Some(next) = lines.next() else { break };
                arguments.push(' ');
                arguments.push_str(next.trim());
            }
            pending = Some((hidden(&arguments), explicit_name(&arguments)));
        } else if let Some(function) = line
            .strip_prefix("async def ")
            .or_else(|| line.strip_prefix("def "))
        {
            if let Some((false, explicit)) = pending.take() {
                let derived = || {
                    let end = function.find('(').unwrap_or(function.len());
                    derived_name(function[..end].trim())
                };
                add(explicit.unwrap_or_else(derived));
            }
        } else if let Some(name) = direct_command(line) {
            add(name);
        } else if let Some(position) = line.find("add_parser(") {
            if let Some(name) = string_literal(&line[position + "add_parser(".len()..]) {
                add(name);
            }
        } else if !line.is_empty() && !line.starts_with('#') {
            // Code between a decorator and a `def` means the decorator was not a command's.
            pending = None;
        }
    }
    names
}

fn derived_name(function: &str) -> String {
    function.to_lowercase().replace('_', "-")
}

fn identifier(value: &str) -> bool {
    !value.is_empty() && value.chars().all(|c| c.is_alphanumeric() || c == '_')
}

fn group(line: &str) -> Option<(&str, &str)> {
    let (receiver, args) = line.split_once(".add_typer")?;
    let (child, _) = args.strip_prefix('(')?.split_once(',')?;
    identifier(receiver).then_some((child.trim(), args))
}

// Applying the decorator directly registers an imported function without a local def.
fn direct_command(line: &str) -> Option<String> {
    let (options, function) = decorated_command(line)?.split_once(")(")?;
    let path = function.strip_suffix(')')?;
    if hidden(options) || !path.split('.').all(identifier) {
        return None;
    }
    let name = path.rsplit('.').next()?;
    Some(explicit_name(options).unwrap_or_else(|| derived_name(name)))
}

/// The parenthesized argument text of a `<receiver>.command` decorator, or `None` for any other decorator. A
/// bare `@cli.command` has none.
fn decorated_command(decorator: &str) -> Option<&str> {
    let position = decorator.find(".command")?;
    let (receiver, rest) = (
        &decorator[..position],
        &decorator[position + ".command".len()..],
    );
    if receiver.is_empty()
        || !receiver
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '.')
    {
        return None;
    }
    let rest = rest.trim_end();
    (rest.is_empty() || rest.starts_with('(')).then_some(rest)
}

/// Unclosed parentheses in `text`.
fn depth(text: &str) -> usize {
    text.matches('(')
        .count()
        .saturating_sub(text.matches(')').count())
}

fn hidden(arguments: &str) -> bool {
    arguments.replace(' ', "").contains("hidden=True")
}

/// The command's name given as the first positional argument or as `name=`.
fn explicit_name(arguments: &str) -> Option<String> {
    let arguments = arguments.strip_prefix('(')?.trim_start();
    string_literal(arguments).or_else(|| {
        let position = arguments.find("name=")?;
        string_literal(&arguments[position + "name=".len()..])
    })
}

/// A plain single- or double-quoted literal at the start of `text`.
fn string_literal(text: &str) -> Option<String> {
    let text = text.trim_start();
    let quote = text.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let body = &text[1..];
    Some(body[..body.find(quote)?].to_owned())
}

#[cfg(test)]
mod tests {
    use super::parse;

    fn names(source: &str) -> Vec<String> {
        parse(source)
            .into_iter()
            .map(|name| String::from_utf8(name).unwrap())
            .collect()
    }

    #[test]
    fn typer_and_click_decorators_name_commands_explicitly_or_by_their_function() {
        let source = r#"
@app.command("check-site")
def check_site(browser: bool = typer.Option(False)):
    pass

@app.command()
def build(portable: bool = PORTABLE):
    pass

@cli.command
@click.option("--force")
async def Upgrade_Device(force):
    pass

@app.command(
    name="multi-line",
    help="Spans (several) lines.",
)
def ignored():
    pass

@app.command(hidden=True)
def secret():
    pass

@app.command("check-site")
def duplicate():
    pass
"#;
        assert_eq!(
            names(source),
            ["check-site", "build", "upgrade-device", "multi-line"]
        );
    }

    #[test]
    fn grouped_registrations_expose_only_root_operations() {
        let source = r#"
@tests.command()
def detailed(): pass
app.add_typer(tests, name="check")
app.add_typer(tools.builds, name="build")
app.command()(tools.clean)
app.command("ship")(tools.release)
app.command("legacy", hidden=True)(tools.old)
tests.command()(tools.lint)
"#;
        assert_eq!(names(source), ["check", "build", "clean", "ship"]);
    }

    #[test]
    fn project_manage_script_exposes_its_root_operations() {
        let source = include_str!("../../../manage.py");
        assert_eq!(
            names(source),
            [
                "build",
                "check",
                "setup",
                "measure",
                "inspect",
                "update",
                "install",
                "uninstall",
                "clean",
                "release"
            ]
        );
    }

    #[test]
    fn argparse_subparsers_are_commands_and_other_code_is_not() {
        let source = r#"
sub = parser.add_subparsers()
sub.add_parser("migrate", help="x")
sub.add_parser('db:shell')
@functools.cache
def helper():
    pass
@app.command("orphan")
x = 1
def later():
    pass
"#;
        assert_eq!(names(source), ["migrate", "db:shell"]);
    }

    #[test]
    fn names_a_shell_could_misread_are_dropped() {
        let source = r#"
@app.command("a;rm -rf ~")
def a(): pass
@app.command("--help")
def b(): pass
@app.command("$(id)")
def c(): pass
@app.command("ok")
def d(): pass
"#;
        assert_eq!(names(source), ["ok"]);
    }
}
