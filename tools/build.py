"""Native build, analysis, and installation; invoked through manage.py."""

import json
import tomllib
import os
import platform
import struct
from pathlib import Path
import shlex
import shutil
import subprocess
import threading
from concurrent.futures import ThreadPoolExecutor
from functools import partial

from tools import timing
from tools.paths import runtime_binary
from tools.test_runner import available_cpus


ROOT = Path(__file__).resolve().parent.parent
HEADLESS_INSTALL = json.loads((ROOT / "assets/headless-install.json").read_text())
VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"]["version"]
RUST_BROWSER_MODULE = next(line.split('"')[1]
                          for line in (ROOT / "src/gtk/rust_browser_module.h").read_text().splitlines()
                          if line.startswith("#define WORMINAL_RUST_BROWSER_FILE "))
RUST_FRONTEND_MODULE = next(line.split('"')[1]
                           for line in (ROOT / "src/gtk/rust_frontend_module.h").read_text().splitlines()
                           if line.startswith("#define WORMINAL_RUST_FRONTEND_FILE "))
RUST_FRONTEND_SYMBOL = next(line.split('"')[1]
                           for line in (ROOT / "src/gtk/rust_frontend_module.h").read_text().splitlines()
                           if line.startswith("#define WORMINAL_RUST_FRONTEND_SYMBOL "))
ENGINE_DEFAULTS = "terminal/engine_defaults.c"
ENGINE = ("terminal/engine.c", ENGINE_DEFAULTS, "terminal/engine_parser.c",
          "terminal/engine_events.c", "terminal/engine_sync.c", "terminal/engine_snapshot.c",
          "terminal/engine_view_selection.c", "terminal/engine_output.c")
CPPFLAGS = ("-I.", "-Isrc", "-Isrc/terminal", "-Isrc/workspace",
            f'-DVERSION="{VERSION}"', "-D_XOPEN_SOURCE=600")
PACKAGES = ()
PROBES = {"latency_echo": (), "gtk_memory": ("gtk+-3.0",), "x11_memory": ("cairo-xlib", "pangocairo")}
# Version sync copies the installed daemon between devices (docs/remote-install.md), so it must run on any
# Linux with the same CPU. A dynamically linked daemon built against a newer glibc fails to load on an older
# peer (Ubuntu glibc 2.44 -> Debian 2.36 did), so portable builds link the daemon statically against musl. GUI
# binaries stay dynamic: they need the host's GTK/WebKit and are never copied between distributions by sync.
DAEMON_TARGET = f"{platform.machine()}-unknown-linux-musl"
MUSL_CC = "musl-gcc"


def musl_missing():
    """What the static daemon's toolchain lacks, or None when musl-gcc and the Rust musl target are installed."""
    if not shutil.which(MUSL_CC):
        return f"{MUSL_CC} (Debian/Ubuntu package musl-tools)"
    try:
        sysroot = subprocess.run([*words("RUSTC", "rustc"), "--print", "sysroot"], cwd=ROOT, check=True,
                                 capture_output=True, text=True).stdout.strip()
    except (OSError, subprocess.CalledProcessError):
        return "rustc"
    if not (Path(sysroot) / "lib/rustlib" / DAEMON_TARGET).is_dir():
        return f"the Rust target (rustup target add {DAEMON_TARGET})"
    return None


def portable():
    """True when WORMINAL_PORTABLE=1 asks for a daemon linked statically against musl, as releases must be.

    The default native daemon links this host's glibc, so it builds without musl but version sync can only copy it to
    peers whose glibc is at least as new; the receiving run check refuses it elsewhere.
    """
    return os.environ.get("WORMINAL_PORTABLE", "") not in ("", "0")


def engine_archive(triple=None):
    """The C engine archive for a Rust target; src/engine-sys/build.rs selects the same path."""
    return f"build/{triple}/libworminal_engine.a" if triple else "build/libworminal_engine.a"


def require_static(path):
    """Refuse a daemon that needs a program interpreter (ld.so), i.e. one bound to this host's libc."""
    data = Path(path).read_bytes()
    if data[:4] != b"\x7fELF" or data[4] != 2:
        raise RuntimeError(f"{path}: expected a 64-bit ELF executable")
    phoff, = struct.unpack_from("<Q", data, 0x20)
    size, count = struct.unpack_from("<HH", data, 0x36)
    if any(struct.unpack_from("<I", data, phoff + index * size)[0] == 3 for index in range(count)):  # PT_INTERP
        raise RuntimeError(f"{path} is dynamically linked; the daemon must be static to sync across devices")


def words(name, default=""):
    return shlex.split(os.environ.get(name, default))


def describe(command):
    """The artifact a compiler or cargo command produces, else its first words."""
    if "-o" in command[:-1]:
        return Path(command[command.index("-o") + 1]).name.removesuffix(".pending")
    return " ".join(str(part) for part in command[:8])


def invoke(command):
    with timing.span(describe(command), "compile"):
        subprocess.run(command, cwd=ROOT, check=True)


def pkg_flags(option, packages=PACKAGES):
    if not packages:
        return []
    return shlex.split(subprocess.check_output(
        [*words("PKG_CONFIG", "pkg-config"), option, *packages], cwd=ROOT, text=True))


GRAPHICS_PACKAGES = ("gtk+-3.0", "webkit2gtk-4.1", "pangocairo")


def headless():
    """True when the build target has no graphics stack: WORMINAL_HEADLESS=1/0 overrides pkg-config probing.

    Headless targets run only the daemon, which links no GTK/WebKit; views connect from elsewhere via --master.
    """
    forced = os.environ.get("WORMINAL_HEADLESS")
    if forced is not None:
        return forced not in ("", "0")
    try:
        subprocess.run([*words("PKG_CONFIG", "pkg-config"), "--exists", *GRAPHICS_PACKAGES],
                       cwd=ROOT, check=True, capture_output=True)
    except (OSError, subprocess.CalledProcessError):
        return True
    return False


def compile_flags():
    return [*pkg_flags("--cflags"), *CPPFLAGS, *words("CPPFLAGS"), *words("CFLAGS", "-O3")]


def link_flags():
    return ["-lm", "-lrt", "-lutil", *pkg_flags("--libs"), *words("LDFLAGS")]


# Every step may run on its own thread; only this many compiler or linker processes run at once.
COMPILERS = threading.BoundedSemaphore(available_cpus())


def concurrently(calls):
    """Run independent build steps together. All finish, then the first failure is raised."""
    calls = list(calls)
    with ThreadPoolExecutor(max_workers=max(1, len(calls))) as workers:
        futures = [workers.submit(call) for call in calls]
    for future in futures:
        future.result()


def step(output, command, dependencies, *, depfile=False):
    """Publish successful outputs only; include command changes and compiler-discovered headers in freshness."""
    output = ROOT / output
    record = output.with_suffix(output.suffix + ".command.json")
    dep = output.with_suffix(output.suffix + ".d")
    dependencies = [ROOT / path for path in dependencies]
    if depfile and dep.exists():
        # GCC escapes whitespace in Make-format dependency paths; shlex decodes those escapes.
        dependencies += [ROOT / path for path in shlex.split(dep.read_text().replace("\\\n", "").split(":", 1)[1])]
    if (output.exists() and record.exists() and (not depfile or dep.exists())
            and json.loads(record.read_text()) == command
            and all(path.exists() and path.stat().st_mtime_ns <= output.stat().st_mtime_ns
                    for path in dependencies)):
        return
    output.parent.mkdir(parents=True, exist_ok=True)
    temporary = output.with_name(output.name + ".pending")
    pending_dep = dep.with_name(dep.name + ".pending")
    args = ([str(temporary) if part == "{output}" else part for part in command]
            if "{output}" in command else [*command, "-o", str(temporary)])
    if depfile:
        args += ["-MMD", "-MF", str(pending_dep), "-MT", str(output)]
    print(f"Build: {output.relative_to(ROOT)}", flush=True)
    try:
        with COMPILERS:
            invoke(args)
        temporary.replace(output)
        if depfile:
            pending_dep.replace(dep)
        record.write_text(json.dumps(command))
    finally:
        temporary.unlink(missing_ok=True)
        pending_dep.unlink(missing_ok=True)


class Builder:
    def __init__(self):
        self.cc = words("CC", "cc")
        self.cflags = compile_flags()
        self.libs = link_flags()
        self.daemon_triple = DAEMON_TARGET if portable() else None
        self.heap_profile = os.environ.get("WORMINAL_HEAP_PROFILE") == "1"
        if self.heap_profile and self.daemon_triple:
            raise ValueError("Heap profiling needs native jemalloc.")

    def program(self, output, sources, *, variant="default", flags=(), libs=None, link_dependencies=()):
        objects = [f"build/obj/{variant}/{Path(source).with_suffix('.o')}" for source in sources]
        concurrently(partial(step, obj, [*self.cc, *self.cflags, *flags, "-c", source], [source], depfile=True)
                     for obj, source in zip(objects, sources))
        step(output, [*self.cc, *objects, *(self.libs if libs is None else libs)],
             [*objects, *link_dependencies])

    def rust_artifact(self, package, binary=None, *, library=False, triple=None):
        if package in ("worminal-daemon", "worminal-frontend"):
            self.target(engine_archive(triple))
        invoke(["cargo", "build", "--locked", "--release", "--quiet", "-p", package,
                *(["--features", "heap-profile"] if self.heap_profile and package == "worminal-daemon" else []),
                *(["--target", triple] if triple else []),
                *(["--lib"] if library else ["--bin", binary] if binary else [])])
        artifact = f"lib{package.replace('-', '_')}.so" if library else binary or package
        return ROOT / "build/cargo" / (triple or "") / "release" / artifact

    def rust_program(self, output, package, binary=None, *, triple=None):
        self.publish_rust(output, self.rust_artifact(package, binary, triple=triple))

    def rust_library(self, output, package):
        self.publish_rust(output, self.rust_artifact(package, library=True))

    def publish_rust(self, output, source):
        destination = runtime_binary(output, prefix=ROOT / "build") if "/" not in output else ROOT / output
        destination.parent.mkdir(parents=True, exist_ok=True)
        if destination.exists() and destination.read_bytes() == source.read_bytes():
            return
        temporary = destination.with_name(destination.name + ".pending")
        try:
            shutil.copyfile(source, temporary)
            temporary.chmod(0o755)
            temporary.replace(destination)
            destination.with_suffix(".command.json").unlink(missing_ok=True)
        finally:
            temporary.unlink(missing_ok=True)

    def independent(self, target):
        """C-only targets whose outputs and inputs no other target shares, so they can build alongside any other."""
        return (target in ("build/engine_test", "build/browser_cpu.so", "build/gui-peer.so")
                or target.startswith("build/") and target.removeprefix("build/") in PROBES)

    def target(self, target):
        if target == "worminal-rust":
            self.target("build/lib/worminal/" + RUST_BROWSER_MODULE)
            self.target("build/lib/worminal/" + RUST_FRONTEND_MODULE)
            self.rust_program(target, "worminal-launcher", "worminal-rust-launcher")
        elif target == "build/lib/worminal/" + RUST_FRONTEND_MODULE:
            self.rust_library(target, "worminal-frontend")
        elif target == "build/lib/worminal/" + RUST_BROWSER_MODULE:
            self.rust_library(target, "worminal-browser")
        elif target in (engine_archive(), engine_archive(DAEMON_TARGET)):
            musl = target != engine_archive()
            if musl and (missing := musl_missing()):
                raise RuntimeError(f"The portable daemon needs {missing}; "
                                   "build without --portable for a native one")
            cc = [MUSL_CC] if musl else self.cc
            objects = [f"build/obj/engine{'-musl' if musl else ''}/{Path(source).with_suffix('.o')}"
                       for source in ENGINE]
            concurrently(partial(step, obj, [*cc, *CPPFLAGS, *words("CPPFLAGS"), *words("CFLAGS", "-O3"),
                                             "-ffunction-sections", "-fdata-sections",
                                             "-c", f"src/{source}"], [f"src/{source}"], depfile=True)
                         for obj, source in zip(objects, ENGINE))
            step(target, [*words("AR", "ar"), "rcs", "{output}", *objects], objects)
        elif target == "build/engine_test":
            self.program(target, ["tests/engine.c", *(f"src/{s}" for s in ENGINE)],
                         variant="engine-test", flags=["-O1", "-g", "-fsanitize=address,undefined"],
                         libs=["-fsanitize=address,undefined", "-lm", "-Wl,--wrap=malloc,--wrap=calloc,--wrap=realloc"])
        elif target == "build/browser_cpu.so":
            self.program(target, ["tests/browser_cpu.c"], variant="browser-cpu", flags=["-fPIC"],
                         libs=["-shared", "-lrt"])
        elif target == "build/gui-peer.so":
            self.program(target, ["tests/gui_peer.c"], variant="gui-peer", flags=["-fPIC"], libs=["-shared", "-ldl"])
        elif target == "worminal":
            self.target("build/lib/worminal/" + RUST_BROWSER_MODULE)
            self.target("build/lib/worminal/" + RUST_FRONTEND_MODULE)
            self.rust_program(target, "worminal-launcher")
        elif target == "worminald":
            self.rust_program(target, "worminal-daemon", triple=self.daemon_triple)
            if self.daemon_triple:
                require_static(runtime_binary(target, prefix=ROOT / "build"))
            else:
                print("Built a native daemon: version sync can only copy it to peers with at least this host's "
                      "glibc. Build with --portable (needs the musl toolchain) for a release.")
        elif target.removeprefix("build/") in PROBES and target.startswith("build/"):
            name = target.removeprefix("build/")
            packages = PROBES[name]
            step(target, [*self.cc, "-O2", *pkg_flags("--cflags", packages), f"tests/{name}.c",
                          *pkg_flags("--libs", packages)], [f"tests/{name}.c"])
        else:
            raise ValueError(f"Unknown build target: {target}")


def run_all(builder, targets):
    for target in targets:
        builder.target(target)


def build_targets(*targets):
    builder = Builder()
    core = ("worminald",) if headless() else ("worminal", "worminald")
    targets = list(dict.fromkeys((*core, *targets)))
    # Cargo and shared C outputs stay in order on one lane; it runs beside
    # the independent C targets. Rust build steps need the engine archive, so it exists before either lane starts.
    builder.target("build/libworminal_engine.a")
    lane = [target for target in targets if not builder.independent(target)]
    concurrently([partial(run_all, builder, lane), *(partial(builder.target, target) for target in targets
                                                      if builder.independent(target))])


def analyze():
    build_targets()
    tidy = [*words("CLANG_TIDY", "clang-tidy"), "-quiet", "--config-file=tools/clang-tidy.yaml"]
    invoke([*tidy, *(f"src/{source}" for source in ENGINE), "--", *compile_flags()])
    invoke(["cargo", "check", "--locked", "--workspace", "--all-targets"])


def clean():
    # Preserve diagnostics and user-owned virtualenvs; compiled output and caches are disposable.
    directory = ROOT / 'build'
    if directory.exists():
        for child in directory.iterdir():
            if child.name in ('checks', 'venv'):
                continue
            if child.is_dir() and not child.is_symlink():
                shutil.rmtree(child)
            else:
                child.unlink()
    for name in ("worminal", "worminald", "worminal-x11", "worminald-x11", "worminal-preview", "worminald-preview",
                 "worminal-rust"):
        for suffix in ("", ".command.json", ".pending"):
            (ROOT / (name + suffix)).unlink(missing_ok=True)
    # Pre-Python builds left these objects outside the owned build directory.
    for name in ("st.o", "x.o"):
        (ROOT / name).unlink(missing_ok=True)


def installation_files(prefix=None, *, headless_only=None):
    prefix = Path(prefix if prefix is not None else os.environ.get("PREFIX", Path.home() / ".local"))
    manprefix = Path(os.environ.get("MANPREFIX", str(prefix / HEADLESS_INSTALL["man_dir"])))
    if not prefix.is_absolute() or not manprefix.is_absolute():
        raise ValueError("PREFIX and MANPREFIX must be absolute paths")
    staging = Path(os.environ.get("DESTDIR", "/"))
    if (headless() if headless_only is None else headless_only):
        bases = {"prefix": prefix, "man": manprefix}
        return [(ROOT / item["source"], staging / str(bases[item["base"]] / item["path"]).lstrip("/"), item["mode"])
                for item in HEADLESS_INSTALL["files"]]
    # Publish modules before a launcher that may immediately need them.
    files = [("build/lib/worminal/" + RUST_BROWSER_MODULE, prefix / "lib/worminal" / RUST_BROWSER_MODULE, 0o755),
             ("build/lib/worminal/" + RUST_FRONTEND_MODULE, prefix / "lib/worminal" / RUST_FRONTEND_MODULE, 0o755)]
    files += [("build/bin/" + name, prefix / "bin" / name, 0o755)
              for name in ("worminal", "worminald")]
    files += [("docs/man/worminal.1", manprefix / "man1/worminal.1", 0o644),
              ("assets/worminal.desktop", prefix / "share/applications/worminal.desktop", 0o644),
              ("assets/worminal-image.desktop", prefix / "share/applications/worminal-image.desktop", 0o644),
              ("assets/worminal.svg", prefix / "share/icons/hicolor/scalable/apps/worminal.svg", 0o644)]
    return [(ROOT / source, staging / str(destination).lstrip("/"), mode) for source, destination, mode in files]


def retired_installation_files(prefix=None):
    # Retired filenames are cleanup ownership, never build or recovery targets. Profiles are user data.
    prefix = Path(prefix if prefix is not None else os.environ.get("PREFIX", Path.home() / ".local"))
    staging = Path(os.environ.get("DESTDIR", "/"))
    root = staging / str(prefix).lstrip("/")
    paths = [root / "bin" / name for name in ("worminal-x11", "worminald-x11")]
    modules = root / "lib/worminal"
    paths += [modules / "frontend.so", modules / "browser.so"]
    paths += [path for path in modules.glob("browser-v*.so")
              if path.name.removeprefix("browser-v").removesuffix(".so").isdigit()]
    return paths


def install(prefix=None, *, skip_build=False):
    files = installation_files(prefix)
    # Build before sudo (the theme itself is read at runtime).
    if not skip_build:
        build_targets()
    for source, destination, mode in files:
        destination.parent.mkdir(parents=True, exist_ok=True)
        temporary = destination.with_name(destination.name + ".pending")
        try:
            if source.suffix == ".1":
                temporary.write_text(source.read_text().replace("VERSION", VERSION))
            else:
                shutil.copyfile(source, temporary)
            temporary.chmod(mode)
            # Running clients may still map the old executable or browser module.
            temporary.replace(destination)
        finally:
            temporary.unlink(missing_ok=True)
    for path in retired_installation_files(prefix):
        path.unlink(missing_ok=True)
    print("Installed headless daemon and manual (no graphics stack detected, or WORMINAL_HEADLESS set)."
          if headless() else
          "Installed Rust binaries/modules, manual, desktop launcher, and icon; retired C artifacts removed.")


def uninstall(prefix=None):
    for _, destination, _ in installation_files(prefix):
        destination.unlink(missing_ok=True)
    print("Removed installed Worminal files.")
