"""Native agent commands against a private workspace, never a desktop session."""
from contextlib import contextmanager
import json
import os
from pathlib import Path
import tempfile
import subprocess
import time
import unittest
from unittest.mock import patch

import test_preview_workspace as workspace
from workspace_protocol import number, send, wait_kind


def number_at(data, index):
    return int.from_bytes(data[4 * index:4 * index + 4], 'big')


class AgentApiFixture:
    """A private workspace answering `worminald api` commands; mixed into test cases."""
    config = None  # The daemon's worminal.yaml text, when a test needs one.

    def setUp(self):
        state = tempfile.TemporaryDirectory(prefix='agent-state-', dir=workspace.CHECKS)
        self.addCleanup(state.cleanup)
        # Device membership lives under XDG_CONFIG_HOME; enrollment checks must not touch the user's.
        environment = patch.dict(os.environ, {'XDG_STATE_HOME': state.name,
                                              'XDG_CONFIG_HOME': os.path.join(state.name, 'config')})
        environment.start()
        self.addCleanup(environment.stop)
        if self.config:
            config = Path(state.name, 'config/worminal/worminal.yaml')
            config.parent.mkdir(parents=True)
            config.write_text(self.config)
        self.fixture = workspace.PreviewWorkspaceTest(methodName='runTest')
        self.fixture.setUp()
        self.addCleanup(self.fixture.doCleanups)

    def api(self, *args, success=True):
        result = subprocess.run([str(workspace.DAEMON), 'api', *map(str, args)],
                                env=self.fixture.env, capture_output=True, text=True, timeout=5)
        self.assertEqual(result.returncode, 0 if success else 1, result.stderr + result.stdout)
        value = json.loads(result.stdout)
        self.assertEqual(value['ok'], success)
        return value

    def await_read(self, tab, predicate):
        deadline = time.monotonic() + 3
        while True:
            value = self.api('read', tab)
            if predicate(value):
                return value
            self.assertLess(time.monotonic(), deadline, value)
            time.sleep(.01)


class AgentApiTest(AgentApiFixture, unittest.TestCase):
    def test_diagnostics_error_codes_and_self_operands(self):
        doctor = self.api('doctor', '--json')
        self.assertTrue(doctor['diagnostics']['compatible'])
        self.assertEqual(doctor['diagnostics']['shell_markers'], [])
        self.assertTrue(doctor['diagnostics']['socket'].startswith('@'))
        self.assertEqual(self.api('read', 999, success=False)['code'], 'tab_not_found')
        self.assertEqual(self.api('read', 0, success=False)['code'], 'invalid_arguments')
        tab = self.api('open', '--', '/bin/sh', '-c',
                       '"$WORMINAL_DAEMON" api read self; exec cat')['id']
        observed = self.await_read(tab, lambda v: '"text_source"' in ''.join(v['lines']))
        text = ''.join(observed['lines'])
        reply = json.loads(text[text.index('{'):])
        self.assertEqual(reply['id'], tab)
        self.assertEqual(self.api('--master', 'invalid', 'read', 'self', success=False)['code'],
                         'invalid_arguments')
        with self.ssh_transport():
            self.assertTrue(self.api('--master', 'fixture-host', 'doctor', '--json')['diagnostics']['compatible'])
        environment = {**self.fixture.env, 'WORMINAL_SHARED_SOCKET_SCOPE': self.fixture.scope + '-absent'}
        result = subprocess.run([str(workspace.DAEMON), 'api', 'doctor', '--json'],
                                env=environment, capture_output=True, text=True, timeout=5)
        value = json.loads(result.stdout)
        self.assertEqual((result.returncode, value['code']), (1, 'unavailable'))
        self.assertIsNone(value['diagnostics']['compatible'])

    def test_atomic_paste_then_key_checks_guard_and_preserves_order(self):
        script = ('import os,tty; tty.setraw(0); '
                  'os.write(1,b"\\x1b[?2004hREADY"); '
                  'exec("while True:\\n b=os.read(0,65536)\\n os.write(1,b.hex().encode()+b\\"\\\\r\\\\n\\")")')
        # Use the existing byte observer, collecting across reads because PTYs may split writes.
        tab = self.api('open', '--', '/usr/bin/python3', '-c', script)['id']
        before = self.await_read(tab, lambda v: 'READY' in ''.join(v['lines']))
        guard = before['state']['input_guard']
        reply = self.api('type', tab, '--guard', guard, '--then', 'Enter', 'hello')
        self.assertEqual(reply['queued_bytes'], 18)  # bracketed envelope + text + CR
        self.await_read(tab, lambda v: '1b5b3230307e68656c6c6f1b5b3230317e0d' in ''.join(v['lines']))
        rejected = self.api('type', tab, '--guard', 'stale', '--then', 'Enter', 'BAD', success=False)
        self.assertEqual(rejected['code'], 'stale_guard')
        self.api('type', tab, '--then', 'Unknown', 'BAD', success=False)
        self.assertNotIn('424144', ''.join(self.api('read', tab)['lines']))

    def test_incremental_output_and_command_scoped_reads(self):
        tab = self.fixture.launch('stty raw -echo; printf READY; exec cat')
        baseline = self.api('read', tab)
        self.assertEqual(self.api('read', tab, '--since', baseline['output_cursor'])['lines'], [])
        self.api('type', tab, 'new')
        fresh = self.await_read(tab, lambda v: 'READYnew' in ''.join(v['lines']))
        delta = self.api('read', tab, '--since', baseline['output_cursor'])
        self.assertEqual(delta['lines'], ['READYnew'])
        self.assertTrue(delta['replace_last_line'])
        self.assertFalse(delta['gap'])
        foreign = self.api('read', tab, '--since', 'foreign')
        self.assertTrue(foreign['gap'])
        send(self.fixture.peer, 23, tab, number(42) + number(5), version=2)
        wait_kind(self.fixture.peer, 10, tab, version=2)
        self.assertTrue(self.api('read', tab, '--since', fresh['output_cursor'])['gap'])
        # Feed shell markers in a single write: parser effect boundaries must capture before later prompts.
        command = self.fixture.start_tab('printf "\\033]133;C\\007alpha\\r\\nbeta\\033]133;D;7\\007PROMPT"; exec cat')
        observed = self.await_read(command, lambda v: 'PROMPT' in ''.join(v['lines']))
        output = self.api('read', command, '--command', 1)
        self.assertEqual(output['lines'], ['alpha', 'beta'])
        self.assertEqual((output['completed'], output['exit_status'], output['gap']), (True, 7, False))
        complete = self.api('wait', '--command', observed['state']['shell']['completed_command_ref'], '--timeout', 0)
        self.assertTrue(complete['completed'])
        self.assertFalse(complete['timed_out'])
        self.assertEqual(complete['exit_status'], 7)
        self.assertEqual(self.api('wait', '--command', f'old:{command}:1', '--timeout', 0,
                                  success=False)['code'], 'daemon_changed')
        self.assertEqual(self.api('wait', '--command', f"{observed['daemon_id']}:{tab}:1", '--timeout', 0,
                                  success=False)['code'], 'shell_integration_unavailable')
        self.assertEqual(self.api('read', command, '--command', 99, success=False)['code'], 'command_unavailable')
        future = self.api('wait', '--command', f"{observed['daemon_id']}:{command}:2", '--timeout', 0)
        self.assertTrue(future['timed_out'])
        with self.ssh_transport():
            self.assertEqual(self.api('--master', 'fixture-host', 'read', command, '--command', 1), output)
            self.assertTrue(self.api('--master', 'fixture-host', 'wait', '--command', observed['state']['shell']['completed_command_ref'], '--timeout', 0)['completed'])

    def test_command_wait_defers_without_blocking_and_keeps_older_status(self):
        tab = self.fixture.start_tab('printf "\\033]133;C\\007RUNNING"; read line; '
                                  'printf "DONE\\033]133;D;7\\007"; exec cat')
        baseline = self.await_read(tab, lambda v: v['state']['shell']['phase'] == 'running')
        active = self.api('read', tab, '--command', 1)
        self.assertFalse(active['completed'])
        process = subprocess.Popen([str(workspace.DAEMON), 'api', 'wait', '--command', baseline['state']['shell']['command_ref'], '--timeout', '2'],
                                   env=self.fixture.env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        try:
            self.assertTrue(self.api('list')['ok'])  # waiting cannot block service dispatch
            self.api('key', tab, 'Enter')
            stdout, stderr = process.communicate(timeout=4)
            self.assertEqual(process.returncode, 0, stdout + stderr)
            self.assertEqual((json.loads(stdout)['completed'], json.loads(stdout)['exit_status']), (True, 7))
        finally:
            if process.poll() is None:
                process.kill()
                process.communicate()
        many = self.fixture.launch('i=1; while [ "$i" -le 17 ]; do '
            'printf "\\033]133;C\\007%s\\033]133;D;%s\\007" "$i" "$i"; i=$((i+1)); done; '
            'printf READY; exec cat')
        observed = self.await_read(many, lambda v: 'READY' in ''.join(v['lines']))
        self.assertEqual(self.api('read', many, '--command', 1, success=False)['code'], 'command_unavailable')
        older = self.api('wait', '--command', f"{observed['daemon_id']}:{many}:2", '--timeout', 0)
        self.assertEqual(older['exit_status'], 2)
        self.assertEqual(self.api('read', many, '--command', 2)['lines'], ['2'])
        self.assertEqual(self.api('wait', '--command', f"{observed['daemon_id']}:{many}:1", '--timeout', 0,
                                  success=False)['code'], 'command_unavailable')

    def test_history_batch_reads_and_state_preserve_view(self):
        tab = self.fixture.launch("printf 'first\\r\\nsecond\\r\\nthird\\r\\nfourth\\r\\nfifth READY'; exec cat")
        before = self.await_read(tab, lambda v: 'fifth' in ''.join(v['lines']))
        self.assertNotIn('first', before['lines'])
        result = self.api('read', tab, '--tail', 20)['results'][0]
        self.assertIn('first', result['lines'])
        self.assertFalse(result['truncated'])
        tail = self.api('read', tab, '--tail', 2)['results'][0]
        self.assertEqual(len(tail['lines']), 2)
        self.assertTrue(tail['truncated'])
        self.assertEqual(self.api('read', tab), before)
        state = before['state']
        self.assertTrue(state['controlled'])
        self.assertIsNotNone(state['foreground'])
        self.assertIsNotNone(state['input_guard'])
        batch = self.api('read', tab, 999, success=False)
        self.assertTrue(batch['results'][0]['ok'])
        self.assertFalse(batch['results'][1]['ok'])
        with self.ssh_transport():
            self.assertEqual(self.api('--master', 'fixture-host', 'read', tab, '--tail', 20),
                             self.api('read', tab, '--tail', 20))

    def test_wait_is_passive_times_out_wakes_and_reports_closed_tabs(self):
        tab = self.fixture.launch('stty raw -echo; printf READY; exec cat')
        baseline = self.api('read', tab)
        timeout = self.api('wait', tab, '--after', baseline['revision'], '--timeout', 0)
        self.assertTrue(timeout['timed_out'])
        self.assertFalse(timeout['changed'])
        with self.ssh_transport():
            process = subprocess.Popen([str(workspace.DAEMON), 'api', '--master', 'fixture-host',
                'wait', str(tab), '--after', baseline['revision'], '--timeout', '2'],
                env=self.fixture.env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
            try:
                self.api('type', tab, 'wake')
                stdout, stderr = process.communicate(timeout=4)
                self.assertEqual(process.returncode, 0, stderr + stdout)
                reply = json.loads(stdout)
                self.assertTrue(reply['changed'])
                self.assertFalse(reply['timed_out'])
                self.assertEqual(reply['state']['controlled'], baseline['state']['controlled'])
            finally:
                if process.poll() is None:
                    process.kill()
                    process.communicate()
        # Remote stdio forwarding must also extend its local socket timeout beyond the default 3s.
        with self.ssh_transport():
            fresh_remote = self.api('read', tab)
            result = subprocess.run([str(workspace.DAEMON), 'api', '--master', 'fixture-host',
                'wait', str(tab), '--after', fresh_remote['revision'], '--timeout', '4'],
                env=self.fixture.env, capture_output=True, text=True, timeout=7)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertTrue(json.loads(result.stdout)['timed_out'])
        fresh = self.api('read', tab)
        started = time.monotonic()
        self.assertTrue(self.api('wait', tab, '--after', fresh['revision'], '--timeout', 1)['timed_out'])
        self.assertGreaterEqual(time.monotonic() - started, .9)
        self.api('close', tab)
        self.api('wait', tab, '--after', fresh['revision'], '--timeout', 0, success=False)

    def test_guarded_input_checks_workspace_tab_and_exec_identity(self):
        tab = self.fixture.launch('stty raw -echo; printf READY; exec cat')
        guard = self.api('read', tab)['state']['input_guard']
        self.api('type', tab, '--guard', guard, 'guarded')
        self.await_read(tab, lambda v: 'guarded' in ''.join(v['lines']))
        self.api('type', tab, '--guard', 'other-workspace:' + guard, 'BAD', success=False)
        other = self.api('open', '--', '/bin/cat')['id']
        self.api('key', other, '--guard', guard, 'Enter', success=False)
        self.assertNotIn('BAD', ''.join(self.api('read', tab)['lines']))
        changing = self.api('open', '--', '/bin/sh', '-c',
            'printf BEFORE; read line; exec /bin/cat')['id']
        before = self.await_read(changing, lambda v: 'BEFORE' in ''.join(v['lines']))
        self.api('key', changing, 'Enter')
        self.await_read(changing, lambda v: v['state']['input_guard'] != before['state']['input_guard'])
        self.api('type', changing, '--guard', before['state']['input_guard'], 'BAD', success=False)

    def test_named_keys_use_target_mode_and_stdin_is_bounded_bracketed_paste(self):
        # Hex output makes exact PTY bytes observable without feeding escape sequences back to the parser.
        script = ('import os,tty; tty.setraw(0); '
                  'os.write(1,b"\\x1b[?1h\\x1b[?2004hREADY"); '
                  'exec("while True:\\n b=os.read(0,65536)\\n os.write(1,b.hex().encode()+b\\"\\\\r\\\\n\\")")')
        tab = self.api('open', '--', '/usr/bin/python3', '-c', script)['id']
        self.await_read(tab, lambda v: 'READY' in ''.join(v['lines']))
        self.api('key', tab, 'Up', 'Ctrl-Left', 'F5')
        self.await_read(tab, lambda v: '1b4f411b5b313b35441b5b31357e' in ''.join(v['lines']))
        result = subprocess.run([str(workspace.DAEMON), 'api', 'type', str(tab), '--stdin'],
            input='one\ntwo', text=True, capture_output=True, env=self.fixture.env, timeout=5)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.await_read(tab, lambda v: '1b5b3230307e6f6e650a74776f1b5b3230317e' in ''.join(v['lines']))
        ordinary = self.fixture.launch('stty raw -echo; printf READY; exec cat')
        for payload in ('one\ntwo', 'x' * 65537, '\x1b', '\x00'):
            result = subprocess.run([str(workspace.DAEMON), 'api', 'type', str(ordinary), '--stdin'],
                input=payload, text=True, capture_output=True, env=self.fixture.env, timeout=5)
            self.assertEqual(result.returncode, 1, result.stdout)
        self.assertNotIn('one', ''.join(self.api('read', ordinary)['lines']))

    def test_optional_shell_source_reports_real_exit_status_and_is_discoverable(self):
        import shutil
        for shell in ('bash', 'zsh'):
            executable = shutil.which(shell)
            if executable is None:
                continue
            with self.subTest(shell=shell):
                argv = [executable, '--noprofile', '--norc', '-i'] if shell == 'bash' else [executable, '-f', '-i']
                tab = self.api('open', '--', '/usr/bin/env', 'HISTFILE=/dev/null', 'INPUTRC=/dev/null', *argv)['id']
                setup = f'eval "$("$WORMINAL_DAEMON" api help shell-{shell})"'
                self.api('type', tab, setup)
                self.api('key', tab, 'Enter')
                self.await_read(tab, lambda v: v['state']['shell']['phase'] == 'input')
                # A second source must not install duplicate execution hooks.
                self.api('type', tab, setup)
                self.api('key', tab, 'Enter')
                initial = self.await_read(tab, lambda v: v['state']['shell']['exit_status'] == 0)
                self.api('type', tab, 'false')
                self.api('key', tab, 'Enter')
                failed = self.await_read(tab, lambda v: v['state']['shell']['exit_status'] == 1)
                self.assertEqual(failed['state']['shell']['command_id'], initial['state']['shell']['command_id'] + 1)
                self.api('type', tab, 'printf "WORMINAL_STATUS=%s\\n" "$?"')
                self.api('key', tab, 'Enter')
                reported = self.await_read(tab, lambda v: 'WORMINAL_STATUS=1' in '\n'.join(v['lines'])
                                           and v['state']['shell']['phase'] == 'input')
                self.api('type', tab, 'cd /; true')
                self.api('key', tab, 'Enter')
                finished = self.await_read(tab, lambda v: v['state']['shell']['exit_status'] == 0 and v['directory'] == '/')
                self.assertEqual(finished['state']['shell']['command_id'], reported['state']['shell']['command_id'] + 1)
                self.api('close', tab)
        help_text = subprocess.check_output([str(workspace.DAEMON), 'api', 'help'], text=True)
        for topic in ('keys', 'observe', 'shell-bash', 'shell-zsh'):
            self.assertIn('api help ' + topic, help_text)
        observe = subprocess.check_output([str(workspace.DAEMON), 'api', 'help', 'observe'], text=True)
        for word in ('--tail', '--after', '--guard', '--stdin', 'command_id', 'exit_status'):
            self.assertIn(word, observe)

    def test_shell_markers_are_explicit_and_status_survives_prompt(self):
        script = 'printf "\\033]133;C\\007\\033]133;D;7\\007\\033]133;A\\007\\033]133;B\\007READY"; exec cat'
        tab = self.fixture.launch(script)
        state = self.await_read(tab, lambda v: 'READY' in ''.join(v['lines']))['state']['shell']
        command_ref = state.pop('command_ref')
        self.assertTrue(command_ref)
        self.assertEqual(state.pop('completed_command_ref'), command_ref)
        self.assertEqual(state, {'phase': 'input', 'command_id': 1, 'exit_status': 7,
                                 'completed_command_id': 1, 'completed_exit_status': 7})
        plain = self.api('open', '--', '/bin/cat')['id']
        self.assertIsNone(self.api('read', plain)['state']['shell']['phase'])

    def test_read_and_input_preserve_live_view_and_geometry(self):
        tab = self.fixture.launch('stty raw -echo; printf READY; exec cat')
        record = self.api('list')['tabs'][0]
        self.assertEqual(record['id'], tab)
        self.assertEqual(record['kind'], 'terminal')
        self.assertGreater(record['shell_pid'], 0)
        before = self.api('read', tab)
        self.assertEqual((before['columns'], before['rows']), (40, 4))
        self.assertIn('READY', '\n'.join(before['lines']))
        self.assertEqual(self.api('type', tab, 'hello 世界')['queued_bytes'], len('hello 世界'.encode()))
        self.api('key', tab, 'Enter')
        # The original graphical protocol connection still receives frames: one-shot
        # agent clients must not steal its controller and then detach it on exit.
        wait_kind(self.fixture.peer, 10, tab, version=2)
        deadline = time.monotonic() + 2
        while True:
            after = self.api('read', tab)
            if 'hello 世界' in '\n'.join(after['lines']):
                break
            self.assertLess(time.monotonic(), deadline, after)
            time.sleep(.01)
        self.assertEqual((after['columns'], after['rows']), (40, 4))
        # A protocol resize from the original controller must remain authorized.
        send(self.fixture.peer, 23, tab, number(42) + number(5), version=2)
        wait_kind(self.fixture.peer, 10, tab, version=2)
        resized = self.api('read', tab)
        self.assertEqual((resized['columns'], resized['rows']), (42, 5))

    def test_open_terminal_and_close_preserve_other_tabs_and_literal_argv(self):
        existing=self.fixture.launch('stty raw -echo; printf READY; exec cat')
        with tempfile.TemporaryDirectory(prefix='api-cwd-',dir=workspace.CHECKS) as directory:
            value=self.api('open','--cwd',directory,'--title','agent terminal','--columns','61','--rows','8',
                           '--','/bin/sh','-c','printf "%s\\n" "$1"; exec cat','literal argv','literal ; $HOME')
            tab=value['id'];pid=value['tab']['shell_pid']
            self.assertTrue(value['created']);self.assertGreater(pid,0)
            self.assertEqual(value['tab']['directory'],directory)
            self.assertEqual(value['tab']['title'],'agent terminal')
            deadline=time.monotonic()+3
            while 'literal ; $HOME' not in '\n'.join(self.api('read',tab)['lines']):
                self.assertLess(time.monotonic(),deadline)
                time.sleep(.01)
            self.assertEqual((self.api('read',tab)['columns'],self.api('read',tab)['rows']),(61,8))
            self.assertEqual([row['id'] for row in self.api('list')['tabs']],[existing,tab])
            self.assertTrue(self.api('close',tab)['closed'])
            self.assertEqual([row['id'] for row in self.api('list')['tabs']],[existing])
            deadline=time.monotonic()+3
            while Path(f'/proc/{pid}').exists():
                self.assertLess(time.monotonic(),deadline,'Closing did not terminate the owned process')
                time.sleep(.01)
            self.api('close',tab,success=False)
            self.assertTrue(self.api('read',existing)['ok'])

    def test_open_browser_and_lifecycle_over_ssh(self):
        with self.ssh_transport():
            value=self.api('--master','fixture-host','open','--browser','https://example.test/path')
            self.assertEqual(value['tab']['kind'],'browser')
            self.assertEqual(value['tab']['url'],'https://example.test/path')
            self.assertEqual(value['tab']['shell_pid'],0)
            self.api('--master','fixture-host','close',value['id'])
        self.assertEqual(self.api('list')['tabs'],[])

    def test_default_shell_and_fast_command_have_explicit_creation_receipts(self):
        default=self.api('open')
        self.assertEqual(default['tab']['kind'],'terminal')
        self.assertGreater(default['tab']['shell_pid'],0)
        self.api('close',default['id'])
        fast=self.api('open','--','/bin/true')
        self.assertTrue(fast['created'])
        self.assertTrue(self.api('list')['ok'])

    def test_invalid_open_has_no_orphan_tab_and_does_not_stop_service(self):
        for args in [('open','--cwd','relative'),('open','--rows','0'),('open','--browser','relative.html')]:
            self.api(*args,success=False)
            self.assertEqual(self.api('list')['tabs'],[])
        # The daemon never enters the directory or program itself (either may be on a stalled mount), so
        # these open, and the tab closes once its child fails to enter them.
        for args in [('open','--','/no/such/worp-program'),('open','--cwd','/no/such/worp-directory')]:
            self.api(*args)
            deadline=time.monotonic()+3
            while self.api('list')['tabs']:
                self.assertLess(time.monotonic(),deadline,'A failed launch left an orphan tab')
                time.sleep(.01)
        opened=self.api('open','--','/bin/cat')
        self.api('close',opened['id'])

    def test_explicit_errors_leave_workspace_unchanged(self):
        self.api('read', 999, success=False)
        self.api('key', 1, 'Unknown', success=False)
        self.api('type', 1, 'oops\n', success=False)
        self.api('read', 0, success=False)
        self.assertEqual(self.api('list')['tabs'], [])
        send(self.fixture.peer, 17, payload=workspace.string('https://example.invalid'), version=2)
        tab, _ = wait_kind(self.fixture.peer, 20, version=2)
        self.api('read', tab, success=False)
        self.api('type', tab, 'text', success=False)
        self.assertEqual(len(self.api('list')['tabs']), 1)

    def test_help_and_missing_service_have_no_startup_side_effects(self):
        environment = {**self.fixture.env, 'WORMINAL_SHARED_SOCKET_SCOPE': self.fixture.scope + '-absent'}
        for args in (['--help'], ['api'], ['api', 'help']):
            result = subprocess.run([str(workspace.DAEMON), *args], env=environment,
                                    capture_output=True, text=True, timeout=5)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn('api', result.stdout)
        result = subprocess.run([str(workspace.DAEMON), 'api', 'list'], env=environment,
                                capture_output=True, text=True, timeout=5)
        self.assertEqual(result.returncode, 1)
        self.assertFalse(json.loads(result.stdout)['ok'])

    def test_tabs_expose_their_daemon_so_agents_can_self_discover(self):
        """WORMINAL_DAEMON marks a Worminal tab and names the worminald that serves it, even for explicit argv."""
        tab = self.api('open', '--', '/bin/sh', '-c', 'printf "D=%s\\n" "$WORMINAL_DAEMON"; exec cat')['id']
        deadline = time.monotonic() + 3
        while f'D={Path(workspace.DAEMON).resolve()}' not in '\n'.join(self.api('read', tab)['lines']):
            self.assertLess(time.monotonic(), deadline)
            time.sleep(.01)
        self.assertIn('WORMINAL_DAEMON', subprocess.run(
            [str(workspace.DAEMON), '--help'], capture_output=True, text=True, timeout=5).stdout)

    def test_self_identifies_only_the_tab_running_the_caller(self):
        """Ancestry of the caller, matched with each shell_pid, names the tab; outsiders get an error."""
        other = self.api('open', '--', '/bin/cat')['id']
        tab = self.api('open', '--', '/bin/sh', '-c', '"$WORMINAL_DAEMON" api self; exec cat')['id']
        deadline = time.monotonic() + 3
        while True:
            text = ''.join(self.api('read', tab)['lines'])
            if text.endswith('}'):
                break
            self.assertLess(time.monotonic(), deadline)
            time.sleep(.01)
        reply = json.loads(text[text.index('{'):])
        self.assertEqual((reply['ok'], reply['id'], reply['tab']['id']), (True, tab, tab))
        self.assertNotEqual(tab, other)
        self.assertIn('not running in a tab', self.api('self', success=False)['error'])
        self.assertIn('--master', self.api('--master', 'nobody@invalid', 'self', success=False)['error'])

    def test_fuzzy_help_search_without_a_daemon(self):
        environment = {**self.fixture.env, 'WORMINAL_SHARED_SOCKET_SCOPE': self.fixture.scope + '-absent'}
        def search(*terms):
            return subprocess.run([str(workspace.DAEMON), 'api', 'help', 'search', *terms],
                                  env=environment, capture_output=True, text=True, timeout=5)
        for terms in [('brackted', 'paste'), ('BRACKETED paste',)]:
            result = search(*terms)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn('worminald api help observe', result.stdout)
            self.assertIn('bracketed paste', result.stdout)
        for terms, usage in [(('--close-master',), '--close-master HOST'),
                             (('close', 'master'), '--close-master HOST'),
                             (('close', 'connecttion'), '--close-master HOST'),
                             (('detach', 'master'), '--detach-master [HOST]')]:
            result = search(*terms)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn('worminald --help\n', result.stdout)
            self.assertIn(usage, result.stdout)
        result = search('zzzzzzzzzz')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('No matching API help', result.stdout)
        for terms in [(), ('   ',), ('x' * 257,), tuple(['word'] * 17)]:
            result = search(*terms)
            self.assertEqual(result.returncode, 2)
            self.assertIn('Usage:', result.stderr)
            self.assertEqual(result.stdout, '')

    def test_help_topics_document_every_reply_key_without_a_daemon(self):
        """An agent with only the executable must learn the reply shapes from `api help schema`."""
        environment = {**self.fixture.env, 'WORMINAL_SHARED_SOCKET_SCOPE': self.fixture.scope + '-absent'}
        def help_text(*topic):
            result = subprocess.run([str(workspace.DAEMON), 'api', 'help', *topic], env=environment,
                                    capture_output=True, text=True, timeout=5)
            self.assertEqual(result.returncode, 0, result.stderr)
            return result.stdout
        index = help_text()
        for topic in ('schema', 'session'):
            self.assertIn(f'worminald api help {topic}', index)
        self.assertIn('api help schema', subprocess.run(
            [str(workspace.DAEMON), '--help'], env=environment, capture_output=True, text=True,
            timeout=5).stdout)
        unknown = subprocess.run([str(workspace.DAEMON), 'api', 'help', 'nonsense'], env=environment,
                                 capture_output=True, text=True, timeout=5)
        self.assertEqual(unknown.returncode, 2)
        self.assertIn('worminald api help schema', unknown.stderr)
        schema = help_text('schema')
        tab = self.fixture.launch('stty raw -echo; printf READY; exec cat')
        replies = [self.api('list'), self.api('read', tab), self.api('type', tab, 'x'),
                   self.api('key', tab, 'Enter'), self.api('devices'), self.api('open', '--', '/bin/cat'),
                   self.api('enroll', 'schema-node', 'schema@example.test'),
                   self.api('forget', 'schema-node'), self.api('read', 999, success=False),
                   self.api('self', success=False)]
        replies.append(self.api('close', replies[5]['id']))
        replies.append(self.api('read', tab, '--tail', 20))
        revision = self.api('read', tab)['revision']
        replies.append(self.api('wait', tab, '--after', revision, '--timeout', 0))
        def keys(value):
            if isinstance(value, dict):
                for key, item in value.items():
                    yield key
                    yield from keys(item)
            elif isinstance(value, list):
                for item in value:
                    yield from keys(item)
        for key in {key for reply in replies for key in keys(reply)}:
            self.assertIn(f'"{key}"', schema, f'api help schema does not document {key!r}')
        session = help_text('session')
        for word in ('ATTACH', 'CATALOG', 'FOCUS', 'FRAME_FINISH', 'MOVE', 'WORP', 'PANES'):
            self.assertIn(word, session)

    @contextmanager
    def session(self, *arguments, env=None):
        process = subprocess.Popen([str(workspace.DAEMON), *(arguments or ('api', '--session'))],
                                   env=env or self.fixture.env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                   stderr=subprocess.PIPE, bufsize=0)
        class Pipe:
            def sendall(self, data):
                process.stdin.write(data)
                process.stdin.flush()
            def recv(self, count):
                import select
                if not select.select([process.stdout], [], [], 5)[0]:
                    raise AssertionError('Worp session response timed out')
                return os.read(process.stdout.fileno(), count)
        try:
            yield Pipe()
        finally:
            process.terminate()
            process.wait(timeout=5)
            for stream in (process.stdin, process.stdout, process.stderr):
                stream.close()

    def test_persistent_worp_session_uses_same_tab_input_resize_and_lifecycle(self):
        existing = self.fixture.launch('stty raw -echo; printf READY; exec cat')
        with self.session() as session:
            send(session, 19, version=2)  # Subscribe to the existing catalog.
            wait_kind(session, 7, version=2)
            send(session, 4, existing, number(43) + number(6), version=2)
            wait_kind(session, 10, existing, version=2)
            self.assertEqual(self.api('read', existing)['columns'], 43)
            # Unary input preserves this subscribed controller's resize authority.
            self.api('type', existing, 'shared contract')
            wait_kind(session, 10, existing, version=2)
            send(session, 23, existing, number(44) + number(7), version=2)
            wait_kind(session, 10, existing, version=2)
            self.assertEqual(self.api('read', existing)['columns'], 44)
            send(session, 17, payload=workspace.string('https://first.test/'), version=2)
            browser, _ = wait_kind(session, 20, version=2)
            self.assertEqual(self.api('list')['tabs'][-1]['id'], browser)
            send(session, 18, browser, workspace.string('https://next.test/'), version=2)
            wait_kind(session, 7, version=2)
            deadline = time.monotonic() + 2
            while self.api('list')['tabs'][-1]['url'] != 'https://next.test/':
                self.assertLess(time.monotonic(), deadline)
            send(session, 5, browser, version=2)
            deadline = time.monotonic() + 2
            while len(self.api('list')['tabs']) != 1:
                self.assertLess(time.monotonic(), deadline)
            self.assertTrue(self.api('read', existing)['ok'])

    def test_attach_starts_the_daemon_and_encodes_semantic_keys_with_live_modes(self):
        """attach is the frontend stream; KEY bytes follow the application's mode, not the view's."""
        env = {**self.fixture.env, 'WORMINAL_SHARED_SOCKET_SCOPE': self.fixture.scope + '-attach'}
        absent = subprocess.run([str(workspace.DAEMON), 'attach', '--existing'], env=env,
                                stdin=subprocess.DEVNULL, capture_output=True, timeout=5)
        self.assertNotEqual(absent.returncode, 0)
        usage = subprocess.run([str(workspace.DAEMON), 'attach', '--bogus'], env=env,
                               capture_output=True, text=True, timeout=5)
        self.assertEqual(usage.returncode, 2)
        self.assertIn('--existing', usage.stderr)
        def api(*args, success=True):
            result = subprocess.run([str(workspace.DAEMON), 'api', *map(str, args)], env=env,
                                    capture_output=True, text=True, timeout=5)
            value = json.loads(result.stdout)
            self.assertEqual(value['ok'], success, result.stderr + result.stdout)
            return value
        def stop():
            subprocess.run([str(workspace.DAEMON), '--stop'], env=env, timeout=5)
            deadline = time.monotonic() + 5
            while api('doctor', '--json', success=False).get('code') != 'unavailable':
                self.assertLess(time.monotonic(), deadline, 'attached daemon did not stop')
                time.sleep(.02)
        script = ('import os,tty; tty.setraw(0); os.write(1,b"\\x1b[?1hREADY"); '
                  'exec("while True:\\n b=os.read(0,64)\\n os.write(1,b.hex().encode()+b\\"\\\\r\\\\n\\")")')
        with self.session('attach', env=env) as session:
            self.addCleanup(stop)
            send(session, 19, version=2)
            wait_kind(session, 7, version=2)
            tab = api('open', '--', '/usr/bin/python3', '-c', script)['id']
            deadline = time.monotonic() + 3
            while 'READY' not in ''.join(api('read', tab)['lines']):
                self.assertLess(time.monotonic(), deadline)
                time.sleep(.01)
            # Up under application cursor mode, then Ctrl-C, as an alternative frontend sends them.
            send(session, 39, tab, number(0xff52) + number(0) + number(0) + number(0), version=2)
            send(session, 39, tab, number(0x63) + number(4) + number(ord('c')) + number(0), version=2)
            deadline = time.monotonic() + 3
            while '03' not in ''.join(api('read', tab)['lines']):
                self.assertLess(time.monotonic(), deadline)
                time.sleep(.01)
            self.assertIn('1b4f41', ''.join(api('read', tab)['lines']))

    def test_closing_a_tab_selects_its_left_neighbour_and_the_first_selects_its_right(self):
        """The catalog's fallback id is what views select after a close."""
        tabs = [self.api('open', '--', '/bin/cat')['id'] for _ in range(4)]
        with self.session() as session:
            send(session, 19, version=2)
            wait_kind(session, 7, version=2)
            for closed, fallback in ((tabs[2], tabs[1]), (tabs[0], tabs[1]), (tabs[3], tabs[1])):
                self.api('close', closed)
                _, catalog = wait_kind(session, 7, version=2)
                self.assertEqual((number_at(catalog, 1), number_at(catalog, 2)), (closed, fallback))

    @contextmanager
    def ssh_transport(self):
        with tempfile.TemporaryDirectory(prefix='worp-ssh-', dir=workspace.CHECKS) as directory:
            log = Path(directory) / 'calls'
            shim = Path(directory) / 'ssh'
            shim.write_text('#!/usr/bin/python3\nimport os,sys\n'
                            'assert sys.argv[-3:] == ["worminald", "api", "--stdio"]\n'
                            f'with open({str(log)!r}, "a") as out: out.write(sys.argv[-4]+"\\n")\n'
                            'if "offline-host" in sys.argv: sys.exit(255)\n'
                            'assert "fixture-host" in sys.argv\n'
                            f'os.execv({str(workspace.DAEMON)!r}, '
                            f'[{str(workspace.DAEMON)!r}, "api", "--stdio"])\n')
            shim.chmod(0o700)
            previous = self.fixture.env.get('PATH', '')
            self.fixture.env['PATH'] = directory + os.pathsep + previous
            try:
                yield log
            finally:
                self.fixture.env['PATH'] = previous

    def test_worp_ssh_transport_uses_stdio_and_preserves_literal_input(self):
        tab = self.fixture.launch('stty raw -echo; printf READY; exec cat')
        with self.ssh_transport():
            value = self.api('--master', 'fixture-host', 'list')
            self.assertEqual(value['tabs'][0]['id'], tab)
            # Text travels in the Worp request, never in SSH's shell command.
            text = 'literal $HOME; "quoted"'
            self.api('--master', 'fixture-host', 'type', tab, text)
            self.api('--master', 'fixture-host', 'key', tab, 'Enter')
            value = self.api('--master', 'fixture-host', 'read', tab)
            self.assertIn(text, '\n'.join(value['lines']))
            # Remote forwarding also must not create a workspace during discovery.
            scope = self.fixture.env['WORMINAL_SHARED_SOCKET_SCOPE']
            self.fixture.env['WORMINAL_SHARED_SOCKET_SCOPE'] = scope + '-absent'
            try:
                self.api('--master', 'fixture-host', 'list', success=False)
            finally:
                self.fixture.env['WORMINAL_SHARED_SOCKET_SCOPE'] = scope

    def test_explicit_registry_on_a_shared_authority_and_caller_availability(self):
        with self.ssh_transport() as log:
            def authority(*args, **kwargs):
                return self.api('--master', 'fixture-host', *args, **kwargs)
            self.assertEqual(authority('devices', '--no-check')['devices'], [])
            enrolled = authority('enroll', 'bench', 'fixture-host')
            self.assertTrue(enrolled['changed'])
            self.assertFalse(authority('enroll', 'bench', 'fixture-host')['changed'])
            authority('enroll', 'bench', 'another-host', success=False)
            authority('enroll', 'alias', 'fixture-host', success=False)
            authority('enroll', 'offline', 'offline-host')
            calls = log.read_text().splitlines()
            self.assertNotIn('offline-host', calls, 'enrollment must never contact the endpoint')
            value = self.api('devices', '--no-check')
            self.assertEqual(log.read_text().splitlines(), calls, 'membership inspection must not probe')
            self.assertTrue(all(row['availability'] == 'unchecked' for row in value['devices']))
            value = authority('devices')
            rows = {row['name']: row for row in value['devices']}
            self.assertEqual(rows['bench']['availability'], 'reachable')
            self.assertEqual(rows['offline']['availability'], 'unavailable')
            self.assertIsInstance(rows['offline']['checked_at_unix_ms'], int)
            self.assertEqual(value['availability_vantage'], 'caller')
            self.assertEqual(value['registry_authority'], 'fixture-host')
            self.assertEqual(len(self.api('devices', '--no-check')['devices']), 2)
            self.assertTrue(authority('forget', 'offline')['removed'])
            self.assertFalse(authority('forget', 'offline')['removed'])
            self.api('enroll', '../escape', 'host', success=False)
            self.api('enroll', 'node', 'ssh://host', success=False)

    def test_registry_survives_daemon_restart_without_auto_enrollment(self):
        self.assertEqual(self.api('devices', '--no-check')['devices'], [])
        self.api('enroll', 'bench', 'fixture-host')
        self.fixture.peer.close()
        self.fixture.stop()
        self.fixture.daemon = subprocess.Popen([str(workspace.DAEMON), '--serve'], env=self.fixture.env,
                                               stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
        self.fixture.peer = self.fixture.connect()
        self.addCleanup(self.fixture.peer.close)
        rows = self.api('devices', '--no-check')['devices']
        self.assertEqual([(row['name'], row['endpoint']) for row in rows], [('bench', 'fixture-host')])
