"""Offline regression tests for the GitHub release gate."""

import json
import os
import runpy
import unittest
from pathlib import Path
from unittest.mock import patch

gate = runpy.run_path(str(Path(__file__).with_name("check-release.py")))
repo = gate["REPOSITORY"]


class ReleaseTests(unittest.TestCase):
    def run_check(self, *, target=repo, source=repo, tag="v1.2.3", visibility="public",
                  actual=repo, status="ahead", previous="v0.6.1"):
        responses = [
            json.dumps({"packages": [{"name": "audio-recorder", "version": "1.2.3"}]}),
            json.dumps({"visibility": visibility, "full_name": actual, "default_branch": "main"}),
            json.dumps({"status": status}),
            previous,
        ]
        with patch.dict(os.environ, GITHUB_REPOSITORY=source, GITHUB_SHA="abc123"), \
                patch("subprocess.check_output", side_effect=responses) as api:
            gate["check"](tag, target)
            self.assertIn(f"repos/{repo}/compare/abc123...main", api.call_args_list[2].args[0])

    def test_release(self):
        for status in ("ahead", "identical"):
            self.run_check(status=status)

    def test_wrong_repository_or_tag(self):
        for args in ({"source": "fork/audio-recorder"}, {"target": "other/repo"},
                     {"actual": "renamed/repo"}, {"visibility": "private"},
                     {"tag": "v1.2.4"}, {"tag": "v1.2.3-beta"}, {"status": "diverged"},
                     {"status": "behind"}, {"previous": "v1.2.3"}, {"previous": "v1.3.0"}):
            with self.subTest(**args), self.assertRaises(SystemExit):
                self.run_check(**args)


if __name__ == "__main__":
    unittest.main()
