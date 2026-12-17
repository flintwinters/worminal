#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.12"
# dependencies = [
#   "typer==0.15.2",
#   # Typer 0.15 uses Click's pre-8.2 metavar signature for positional-argument help.
#   "click==8.1.8",
#   "rich>=13,<15",
#   "pillow",
#   "python-xlib",
#   "websocket-client",
# ]
# ///
"""Run ./manage.py --help to explore project operations."""

import subprocess
import sys

sys.dont_write_bytecode = True

import typer

from tools import commands, timing

app = typer.Typer(no_args_is_help=True, add_completion=False, help="Project operations.")
app.callback()(commands.prepare)
app.add_typer(commands.builds, name="build")
app.add_typer(commands.checks, name="check")
app.add_typer(commands.setup, name="setup")
app.add_typer(commands.measure, name="measure")
app.add_typer(commands.inspect, name="inspect")
app.add_typer(commands.updates, name="update")
app.command()(commands.install)
app.command()(commands.uninstall)
app.command()(commands.clean)
app.command()(commands.release)
# Existing systemd timers still use the original spelling.
app.command("auto-update", hidden=True)(commands.auto_update)


if __name__ == "__main__":
    command = sys.argv[1] if len(sys.argv) > 1 and not sys.argv[1].startswith("-") else "manage"
    if any(group.name == command for group in app.registered_groups) and len(sys.argv) > 2:
        if sys.argv[2].replace("-", "").isalnum() and not sys.argv[2].startswith("-"):
            command += "-" + sys.argv[2]
    if command != "measure-timings":
        timing.start(command)
    try:
        with timing.span("manage.py " + " ".join(sys.argv[1:]), "command"):
            app()
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        typer.echo(f"Command failed: {error}", err=True)
        raise SystemExit(1) from error
    except KeyboardInterrupt:
        raise SystemExit(130)
