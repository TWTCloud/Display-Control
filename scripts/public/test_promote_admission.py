"""Exercise rename boundaries without GitHub, registry, token or git access."""

import copy
import importlib.util
import json
import os
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

SPEC = importlib.util.spec_from_file_location("public_promotion", Path(__file__).with_name("promote.py"))
PROMOTE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(PROMOTE)
CONFIG = json.loads((Path(__file__).resolve().parents[2] / "release/public-promotions.json").read_text())
SHA = "a" * 40


class AdmissionTests(unittest.TestCase):
    def invoke(self, name="TWTCloud/twt-cast", *, repo_id=1488884945,
               private=False, event_name="workflow_dispatch", ref="refs/heads/main",
               workflow_sha=SHA, workflow_name=None):
        event = {"repository": {"id": repo_id, "full_name": name,
                                "private": private, "default_branch": "main"}}
        env = {"GITHUB_EVENT_PATH": "synthetic-event.json", "GITHUB_EVENT_NAME": event_name,
               "GITHUB_REPOSITORY": name, "GITHUB_REF": ref, "GITHUB_SHA": SHA,
               "GITHUB_WORKFLOW_SHA": workflow_sha, "RUNNER_ENVIRONMENT": "github-hosted",
               "RUNNER_OS": "Linux", "RUNNER_ARCH": "X64",
               "GITHUB_WORKFLOW_REF": (workflow_name or name) +
                   "/.github/workflows/public-promote.yml@refs/heads/main"}

        def fake_path(name):
            data = event if name == "synthetic-event.json" else copy.deepcopy(CONFIG)
            return Mock(read_text=lambda: json.dumps(data))

        with patch.dict(os.environ, env, clear=True), patch.object(PROMOTE, "Path", side_effect=fake_path), \
                patch.object(PROMOTE.subprocess, "check_output", return_value=SHA + "\n"):
            return PROMOTE.admission("v0.8.3-beta1")

    def test_both_names_of_the_received_id_are_accepted(self):
        for name in ("TWTCloud/twt-cast", "TWTCloud/Display-Control", "TWTCloud/Display-Control-Public"):
            with self.subTest(name=name):
                self.assertEqual(self.invoke(name)[2]["id"], 1488884945)

    def test_another_repository_id_is_refused_even_under_an_admitted_name(self):
        with self.assertRaises(RuntimeError):
            self.invoke(repo_id=1)

    def test_another_name_is_refused_even_with_the_received_id(self):
        with self.assertRaises(RuntimeError):
            self.invoke("TWTCloud/unrelated")

    def test_private_visibility_is_refused(self):
        with self.assertRaises(RuntimeError):
            self.invoke(private=True)

    def test_pull_request_is_refused(self):
        with self.assertRaises(RuntimeError):
            self.invoke(event_name="pull_request")

    def test_non_default_branch_is_refused(self):
        with self.assertRaises(RuntimeError):
            self.invoke(ref="refs/heads/another")

    def test_another_workflow_revision_is_refused(self):
        with self.assertRaises(RuntimeError):
            self.invoke(workflow_sha="b" * 40)

    def test_mixed_old_and_new_workflow_names_are_refused(self):
        with self.assertRaises(RuntimeError):
            self.invoke(workflow_name="TWTCloud/Display-Control-Public")


if __name__ == "__main__":
    unittest.main()
