"""Project commands remain discoverable and default workflows run only on explicit selection."""
import unittest
from unittest.mock import patch

from typer.testing import CliRunner

import manage
from tools import commands


class ProjectCommands(unittest.TestCase):
    def invoke(self, *args):
        result = CliRunner().invoke(manage.app, list(args))
        self.assertEqual(result.exit_code, 0, result.output)
        return result.output

    def test_root_and_group_help(self):
        root = self.invoke("--help")
        for group in manage.app.registered_groups:
            self.assertIn(group.name, root)
            self.assertIn("--help", self.invoke(group.name, "--help"))
        self.assertNotIn("auto-update", root)
        self.assertNotIn("window-activation", root)
        self.assertIn("window-activation", self.invoke("check", "--help"))

    def test_default_build_and_target_are_independent(self):
        with patch.object(commands.native_build, "build_targets") as build, patch("tools.site.build") as site:
            self.invoke("build", "site")
            site.assert_called_once_with()
            build.assert_not_called()
            self.invoke("build")
            build.assert_called_once_with()

    def test_check_defaults_and_target(self):
        with patch.object(commands, "run_checks", return_value=0) as suite, patch.object(
                commands, "run_perf_check", return_value=0) as perf:
            self.invoke("check", "perf")
            perf.assert_called_once()
            suite.assert_not_called()
            self.invoke("check", "--jobs", "2")
            suite.assert_called_once_with(None, 2)

    def test_installed_timer_and_new_schedule_do_not_publish_the_checkout(self):
        with patch("tools.auto_update.publish") as publish, patch("tools.auto_update.update", return_value=0) as update:
            self.invoke("auto-update")
            self.invoke("update", "auto")
            self.assertEqual(update.call_count, 2)
            publish.assert_not_called()
