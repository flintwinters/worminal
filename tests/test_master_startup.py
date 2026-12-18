"""Exercise the shipped launcher/module boundary through an isolated SSH bridge."""
from runtime import CHECKS

from runtime import runtime_binary


import os
from pathlib import Path
import select
import signal
import json
import subprocess
import time
from tempfile import TemporaryDirectory
import unittest

from workspace_protocol import master_scope, scoped_service_pid
from x11 import isolated_display


ROOT = Path(__file__).resolve().parent.parent


class MasterStartupTest(unittest.TestCase):
    def test_master_launcher_accepts_keyboard_input(self):
        executable = Path(os.environ.get("WORMINAL_TEST_EXECUTABLE", runtime_binary("worminal")))
        with isolated_display() as env, TemporaryDirectory(prefix="master-sync-", dir=CHECKS) as directory:
            master = env.get("WORMINAL_TEST_REAL_MASTER")
            if master:
                self.addCleanup(subprocess.run,
                    ["/usr/bin/ssh", "-T", "-oBatchMode=yes", "-oConnectTimeout=5", master,
                     f"env WORMINAL_SHARED_SOCKET_SCOPE={env['WORMINAL_SHARED_SOCKET_SCOPE']} worminald --stop"],
                    stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=15)
            env.update(GDK_BACKEND="x11", NO_AT_BRIDGE="1", GTK_USE_PORTAL="0",
                       WORMINAL_TEST_DAEMON=env.get("WORMINAL_TEST_DAEMON", str(runtime_binary("worminald"))),
                       PATH=str(ROOT / "tests/fixtures/preview-master") + os.pathsep + env["PATH"])
            if not master:
                gate = Path(directory) / "sync.blocked"
                gate.touch()
                env["WORMINAL_TEST_MASTER_SYNC_GATE"] = str(gate)
            env.pop("DBUS_SESSION_BUS_ADDRESS", None)
            log_path = CHECKS / "master-startup.log"
            with log_path.open("wb") as log:
                process = subprocess.Popen(
                    [str(executable), "--master", "preview-test", "-T", "Master startup check",
                     "-o", "-", "-e", "/bin/sh", "-c",
                     "stty raw -echo; printf MASTER_READY; "
                     "dd bs=1 count=1 2>/dev/null; printf MASTER_DONE"],
                    env=env, stdout=subprocess.PIPE, stderr=log, start_new_session=True)
                output = b""

                def expect(marker):
                    nonlocal output
                    deadline = time.monotonic() + 10
                    while marker not in output and time.monotonic() < deadline:
                        ready, _, _ = select.select([process.stdout], [], [],
                                                    max(0, deadline - time.monotonic()))
                        if ready:
                            chunk = os.read(process.stdout.fileno(), 4096)
                            if not chunk:
                                break
                            output += chunk
                    if marker not in output:
                        tail = log_path.read_bytes()[-2000:].decode(errors="replace")
                        self.fail(f"{marker!r} not in launcher output {output!r}; status={process.poll()}; "
                                  f"state={env.get('XDG_STATE_HOME')}; log {log_path} tail:\n{tail}")

                try:
                    expect(b"MASTER_READY")
                    if not master:
                        # Regression: the fake SSH master must run its own daemon. Served by the viewer's
                        # daemon, its shell was also a local tab; the window claimed it from the bridge and
                        # the master released the mirror before its first output, losing `-o -` output
                        # whenever the window won the race (reliably on tmpfs state, rarely elsewhere).
                        scope = env["WORMINAL_SHARED_SOCKET_SCOPE"]
                        viewer, remote = (scoped_service_pid(s) for s in (scope, master_scope(scope)))
                        self.assertTrue(viewer and remote and viewer != remote,
                                        f"viewer daemon {viewer} and master daemon {remote} must be distinct")
                    window = subprocess.check_output(
                        ["xdotool", "search", "--sync", "--onlyvisible", "--pid", str(process.pid)],
                        env=env, text=True, timeout=10).splitlines()[0]
                    subprocess.run(["xdotool", "windowfocus", "--sync", window,
                                    "key", "--clearmodifiers", "x"],
                                   env=env, check=True, timeout=5, stdout=log, stderr=log)
                    expect(b"xMASTER_DONE")
                    if not master:
                        deadline = time.monotonic() + 5
                        while not gate.with_suffix(".started").exists() and time.monotonic() < deadline:
                            time.sleep(.02)
                        self.assertTrue(gate.with_suffix(".started").exists(),
                                        "The bridge did not start background synchronization")
                        self.assertTrue(gate.exists(), "Remote input must work with synchronization blocked")
                    self.assertEqual(process.wait(timeout=10), 0)
                finally:
                    if not master:
                        gate.unlink(missing_ok=True)
                    # Reap every helper even if startup hangs before a window exists.
                    try:
                        os.killpg(process.pid, signal.SIGTERM)
                    except ProcessLookupError:
                        pass
                    try:
                        process.communicate(timeout=5)
                    except subprocess.TimeoutExpired:
                        os.killpg(process.pid, signal.SIGKILL)
                        process.communicate(timeout=5)

    def test_password_prompt_cancel_and_retry_in_existing_window(self):
        from preview import profile
        from workspace_protocol import stop_workspace
        from runtime import window

        if os.environ.get('WORMINAL_TEST_REAL_MASTER'):
            self.skipTest('Authentication fixture uses a local private daemon')
        executable = Path(os.environ.get('WORMINAL_TEST_EXECUTABLE', runtime_binary('worminal')))
        with isolated_display() as display, profile(display) as env, \
                TemporaryDirectory(prefix='master-password-', dir=CHECKS) as directory:
            base = Path(directory)
            attempts, accepted = base/'attempts', base/'accepted'
            daemon = str(runtime_binary('worminald'))
            ssh = base/'ssh'
            ssh.write_text('#!/usr/bin/python3\nimport os,sys,subprocess\n'
                'from pathlib import Path\n'
                'if "-oBatchMode=yes" in sys.argv: sys.exit(255)\n'
                f'with open({str(attempts)!r},"a") as f: f.write("attempt\\n")\n'
                'if os.environ.get("SSH_ASKPASS_REQUIRE")!="force": sys.exit(255)\n'
                'reply=subprocess.run([os.environ["SSH_ASKPASS"],"fixture password:"],capture_output=True)\n'
                'if reply.returncode or reply.stdout!=b"fixture-secret\\n": sys.exit(255)\n'
                f'Path({str(accepted)!r}).touch()\n'
                f'sys.path.insert(0,{str(ROOT / "tests/fixtures")!r})\n'
                'from master_ssh import run\n'
                f'run({daemon!r})\n')
            ssh.chmod(0o700)
            env.update(GDK_BACKEND='x11', PATH=str(base)+os.pathsep+env['PATH'])
            env.pop('DBUS_SESSION_BUS_ADDRESS', None)
            log_path = CHECKS/'master-password.log'
            with log_path.open('wb') as log:
                app = subprocess.Popen([str(executable), '--master', 'password-fixture',
                                        '-T', 'Password fixture', '-e', '/bin/cat'],
                                       env=env, stdout=log, stderr=log)
                def wait(predicate, description):
                    deadline = time.monotonic()+10
                    while time.monotonic()<deadline:
                        result = predicate()
                        if result: return result
                        self.assertIsNone(app.poll(), log_path.read_text(errors='replace'))
                        time.sleep(.03)
                    self.fail(f'Timed out: {description}; see {log_path}')
                def prompts():
                    result = subprocess.run(['xdotool','search','--onlyvisible','--name',
                                             '^Worminal SSH authentication$'],
                                            env=env,capture_output=True,text=True)
                    return result.stdout.splitlines()
                def key(wid, *keys):
                    subprocess.run(['xdotool','windowfocus','--sync',wid,'key','--clearmodifiers',*keys],
                                   env=env,check=True,stdout=log,stderr=log)
                def connected():
                    result = subprocess.run([daemon, 'api', 'list'], env=env,
                                            capture_output=True, text=True, timeout=3)
                    return result.returncode == 0 and bool(json.loads(result.stdout).get('tabs'))
                try:
                    prompt = wait(prompts, 'initial password dialog')[0]
                    key(prompt, 'Escape')
                    wait(lambda: attempts.exists() and len(attempts.read_text().splitlines())>=2,
                         'background retry')
                    time.sleep(2)
                    self.assertFalse(prompts(), 'Cancelled authentication reopened a password dialog')
                    self.assertLessEqual(len(attempts.read_text().splitlines()), 5,
                                         'Failed SSH connections retry without backoff')
                    self.assertFalse(accepted.exists())
                    owner_window = window(env, app)
                    retry = subprocess.run([str(executable), '--master', 'password-fixture',
                                            '-e', '/bin/cat'], env=env,stdout=log,stderr=log,timeout=10)
                    self.assertEqual(retry.returncode,0)
                    prompt = wait(prompts, 'explicit password retry')[0]
                    subprocess.run(['xdotool','windowfocus','--sync',prompt,'type','--clearmodifiers',
                                    'fixture-secret'],env=env,check=True,stdout=log,stderr=log)
                    key(prompt, 'Return')
                    wait(accepted.exists, 'password delivered privately to SSH')
                    wait(lambda: not prompts(), 'password dialog closes')
                    wait(connected, 'master tab setup finishes')
                    self.assertEqual(window(env,app),owner_window,'Authentication replaced the window')
                    self.assertNotIn('fixture-secret',log_path.read_text(errors='replace'))
                finally:
                    app.terminate()
                    app.wait(timeout=5)
                    stop_workspace(env)
