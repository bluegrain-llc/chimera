import argparse
import copy
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
import zipfile

import runner_compat as compat


def archive(*lines):
    output = io.BytesIO()
    with zipfile.ZipFile(output, "w") as logs:
        logs.writestr("job/1_probe.txt", "\n".join(lines))
    return output.getvalue()


def snapshot(engine):
    result = {
        "schema": 1, "engine": engine, "repository": "owner/repo", "fixture_sha": "a" * 40,
        "engine_version": "2.338.2" if engine == "official" else "0.5.3",
        "observed_runner_versions": ["2.338.2"] if engine == "official" else [],
        "run_url": f"https://github.com/owner/repo/actions/runs/{engine}",
        "conclusion": "failure", "jobs": {
            "core": {"conclusion": "success"}, "post-failure": {"conclusion": "failure"},
            "malformed-file": {"conclusion": "failure"},
        },
        "observations": {key: "value" for key in compat.REQUIRED_OBSERVATIONS},
    }
    result["observations"]["suite"] = {"fixture_sha": "a" * 40, "containers": False, "live_services": False}
    return result


class EvidenceTests(unittest.TestCase):
    def test_extracts_only_complete_observation_lines_and_version(self):
        observations, versions = compat.read_observations(archive(
            "2026-12-02T04:00:00.000Z Current runner version: '2.338.2'",
            "2026-12-02T04:00:01.000Z echo 'CHIMERA_COMPAT_OBSERVATION=not-json'",
            '2026-12-02T04:00:02.000Z CHIMERA_COMPAT_OBSERVATION={"case":"probe","value":{"literal":"***"}}',
        ))
        self.assertEqual(observations, {"probe": {"literal": "***"}})
        self.assertEqual(versions, ["2.338.2"])

    def test_duplicate_logs_must_agree(self):
        first = 'CHIMERA_COMPAT_OBSERVATION={"case":"probe","value":1}'
        self.assertEqual(compat.read_observations(archive(first, first))[0], {"probe": 1})
        with self.assertRaisesRegex(compat.CompatibilityError, "Conflicting"):
            compat.read_observations(archive(first, first.replace('1}', '2}')))

    def test_malformed_observation_does_not_disappear(self):
        with self.assertRaisesRegex(compat.CompatibilityError, "Malformed"):
            compat.read_observations(archive(compat.MARKER + "not-json"))

    def test_annotation_normalization_preserves_observable_properties(self):
        annotation = {"path": "src/test.rs", "start_line": 3, "title": "warning", "message": "hello", "blob_href": "unstable"}
        normalized = compat.normalize_annotation(annotation)
        self.assertNotIn("blob_href", normalized)
        self.assertEqual(normalized["start_line"], 3)
        self.assertEqual(normalized["message"], "hello")

    @patch.object(compat, "gh_api")
    def test_paginates_past_first_hundred_jobs_and_annotations(self, api):
        api.side_effect = [{"jobs": list(range(100))}, {"jobs": [100]}]
        self.assertEqual(compat.pages("jobs?filter=all", "jobs"), list(range(101)))
        self.assertEqual(api.call_args_list[1].args[0], "jobs?filter=all&per_page=100&page=2")
        api.side_effect = [list(range(100)), [100]]
        self.assertEqual(compat.pages("annotations", None), list(range(101)))

    @patch.object(compat, "gh_api")
    def test_collection_keeps_raw_evidence_and_pins_attempt(self, api):
        run = {"status": "completed", "head_sha": "a" * 40, "run_attempt": 2,
               "html_url": "https://github.com/owner/repo/actions/runs/4", "conclusion": "success"}
        jobs = [{"name": "core", "status": "completed", "conclusion": "success", "steps": [], "check_run_url": "https://api.github.com/repos/owner/repo/check-runs/9"}]
        logs = archive("Current runner version: '2.338.2'", 'CHIMERA_COMPAT_OBSERVATION={"case":"probe","value":true}')
        api.side_effect = [run, {"jobs": jobs}, logs, []]
        with tempfile.TemporaryDirectory() as directory:
            result = compat.collect("owner/repo", 4, directory, "official", "2.338.2", "a" * 40)
            self.assertEqual(result["attempt"], 2)
            self.assertEqual((Path(directory) / "logs.zip").read_bytes(), logs)
            self.assertEqual(json.loads((Path(directory) / "jobs.json").read_text()), jobs)
        self.assertIn("/attempts/2/jobs", api.call_args_list[1].args[0])
        self.assertIn("/attempts/2/logs", api.call_args_list[2].args[0])

    @patch.object(compat, "gh_api")
    def test_collection_rejects_moved_fixture_commit(self, api):
        api.return_value = {"status": "completed", "head_sha": "b" * 40}
        with tempfile.TemporaryDirectory() as directory:
            with self.assertRaisesRegex(compat.CompatibilityError, "pinned"):
                compat.collect("owner/repo", 4, directory, "official", "2.338.2", "a" * 40)
        self.assertEqual(api.call_count, 1)


class ComparisonTests(unittest.TestCase):
    def compare(self, left, right):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            compat.write_json(root / "official.json", left)
            compat.write_json(root / "chimera.json", right)
            result = compat.compare(root / "official.json", root / "chimera.json", root)
            return result, json.loads((root / "comparison.json").read_text()), (root / "differences.diff").read_text()

    def test_identical_observations_pass_and_retain_validation_gaps(self):
        equal, report, diff = self.compare(snapshot("official"), snapshot("chimera"))
        self.assertTrue(equal)
        self.assertEqual(diff, "")
        self.assertTrue(report["unvalidated"])

    def test_different_values_and_types_produce_a_readable_failure(self):
        actual = snapshot("chimera")
        actual["observations"]["needs"] = False
        equal, report, diff = self.compare(snapshot("official"), actual)
        self.assertFalse(equal)
        self.assertFalse(report["equal"])
        self.assertIn('"needs": false', diff)

    def test_missing_observations_cannot_pass_even_when_both_runs_agree(self):
        left, right = snapshot("official"), snapshot("chimera")
        left["observations"].pop("needs")
        right["observations"].pop("needs")
        with self.assertRaisesRegex(compat.CompatibilityError, "Missing official.*needs"):
            self.compare(left, right)

    def test_different_fixture_heads_cannot_be_compared(self):
        actual = snapshot("chimera")
        actual["fixture_sha"] = "b" * 40
        with self.assertRaisesRegex(compat.CompatibilityError, "identical fixture"):
            self.compare(snapshot("official"), actual)

    def test_enabled_service_fixture_requires_its_observation(self):
        expected, actual = snapshot("official"), snapshot("chimera")
        expected["observations"]["suite"]["live_services"] = True
        actual["observations"]["suite"]["live_services"] = True
        with self.assertRaisesRegex(compat.CompatibilityError, "artifact-oidc"):
            self.compare(expected, actual)
        for value in (expected, actual):
            value["observations"]["artifact-oidc"] = {"artifact": True, "oidc": True}
        equal, report, _ = self.compare(expected, actual)
        self.assertTrue(equal)
        self.assertFalse(any("optional live-services" in gap for gap in report["unvalidated"]))

    def test_new_suite_requires_output_cases_without_invalidating_old_evidence(self):
        expected, actual = snapshot("official"), snapshot("chimera")
        expected["observations"]["suite"]["version"] = 2
        actual["observations"]["suite"]["version"] = 2
        with self.assertRaisesRegex(compat.CompatibilityError, "output-results"):
            self.compare(expected, actual)
        for value in (expected, actual):
            value["observations"]["output-results"] = {}
            value["observations"]["output-finalization-reached"] = True
            value["jobs"]["output-finalization-failure"] = {"conclusion": "failure"}
        self.assertTrue(self.compare(expected, actual)[0])

    def test_expression_suite_requires_observations_and_a_failing_invalid_format(self):
        expected, actual = snapshot("official"), snapshot("chimera")
        for value in (expected, actual):
            value["observations"]["suite"]["version"] = 3
        with self.assertRaisesRegex(compat.CompatibilityError, "expression-values"):
            self.compare(expected, actual)
        for value in (expected, actual):
            value["observations"].update({key: True for key in compat.REQUIRED_BY_VERSION[3]
                                          if key not in value["observations"]})
            value["jobs"]["output-finalization-failure"] = {"conclusion": "failure"}
            value["jobs"]["expression-format-failure"] = {"conclusion": "success"}
        with self.assertRaisesRegex(compat.CompatibilityError, "invalid format"):
            self.compare(expected, actual)
        for value in (expected, actual):
            value["jobs"]["expression-format-failure"]["conclusion"] = "failure"
        self.assertTrue(self.compare(expected, actual)[0])

    def test_hash_suite_requires_success_and_expected_failures(self):
        expected, actual = snapshot("official"), snapshot("chimera")
        for value in (expected, actual):
            value["observations"]["suite"]["version"] = 4
        with self.assertRaisesRegex(compat.CompatibilityError, "hash-values"):
            self.compare(expected, actual)
        for value in (expected, actual):
            value["observations"].update({key: True for key in compat.REQUIRED_BY_VERSION[4]
                                          if key not in value["observations"]})
            value["jobs"].update({"output-finalization-failure": {"conclusion": "failure"},
                                  "expression-format-failure": {"conclusion": "failure"},
                                  "hashes": {"conclusion": "success"}})
            for mode in ("traversal", "broken", "unreadable"):
                value["jobs"][f"hash-errors ({mode})"] = {"conclusion": "failure"}
        self.assertTrue(self.compare(expected, actual)[0])
        expected["jobs"]["hash-errors (broken)"]["conclusion"] = "success"
        with self.assertRaisesRegex(compat.CompatibilityError, "broken fixture did not fail"):
            self.compare(expected, actual)
        expected["jobs"]["hash-errors (broken)"]["conclusion"] = "failure"
        expected["observations"]["hash-unexpected-broken"] = ""
        with self.assertRaisesRegex(compat.CompatibilityError, "unexpectedly executed"):
            self.compare(expected, actual)

    def test_post_suite_requires_order_state_and_job_conclusions(self):
        expected, actual = snapshot("official"), snapshot("chimera")
        for value in (expected, actual):
            value["observations"]["suite"]["version"] = 5
            value["observations"].update({key: True for key in compat.REQUIRED_BY_VERSION[5]
                                          if key not in value["observations"]})
            value["jobs"].update({"output-finalization-failure": {"conclusion": "failure"},
                                  "expression-format-failure": {"conclusion": "failure"},
                                  "hashes": {"conclusion": "success"}})
            for mode in ("traversal", "broken", "unreadable"):
                value["jobs"][f"hash-errors ({mode})"] = {"conclusion": "failure"}
            for marker, order in compat.POST_ORDERS.items():
                value["observations"]["post-cleanup-" + marker] = {
                    "order": order, "state": marker, "stage": "pre" if marker == "pre-first" else "main"}
            value["observations"]["post-results"] = compat.POST_JOB_RESULTS.copy()
            for name, conclusion in compat.POST_JOB_RESULTS.items():
                job = "post-" + {"ENV_FAILURE": "env-failure"}.get(name, name.lower().replace("_", "-"))
                value["jobs"][job] = {"conclusion": conclusion}
        self.assertTrue(self.compare(expected, actual)[0])
        expected["observations"]["post-cleanup-seq-final"]["order"] = []
        with self.assertRaisesRegex(compat.CompatibilityError, "cleanup order/state"):
            self.compare(expected, actual)
        expected["observations"]["post-cleanup-seq-final"] = copy.deepcopy(actual["observations"]["post-cleanup-seq-final"])
        expected["observations"]["post-results"]["SEQUENCE"] = "success"
        with self.assertRaisesRegex(compat.CompatibilityError, "post job results"):
            self.compare(expected, actual)

    def test_unverified_official_version_cannot_pass(self):
        expected = snapshot("official")
        expected["observed_runner_versions"] = ["2.338.3"]
        with self.assertRaisesRegex(compat.CompatibilityError, "not verified"):
            self.compare(expected, snapshot("chimera"))

    def test_broken_reference_fixture_cannot_pass_even_when_chimera_agrees(self):
        expected, actual = snapshot("official"), snapshot("chimera")
        expected["jobs"]["post-failure"]["conclusion"] = "success"
        actual["jobs"]["post-failure"]["conclusion"] = "success"
        with self.assertRaisesRegex(compat.CompatibilityError, "Official fixture post-failure"):
            self.compare(expected, actual)


class RecoveryTests(unittest.TestCase):
    @patch.object(compat, "gh_api")
    @patch.object(compat, "dispatch")
    def test_uncertain_dispatch_is_recorded_before_write_and_never_retried(self, dispatch, api):
        api.return_value = {"sha": "a" * 40}
        dispatch.side_effect = compat.CompatibilityError("connection lost")
        with tempfile.TemporaryDirectory() as directory:
            args = argparse.Namespace(repo="owner/repo", ref="main", output=directory,
                                      official_labels=["official"], chimera_labels=["chimera"],
                                      official_version="2.338.2", chimera_version="0.5.3",
                                      containers=False, live_services=False, timeout=-1)
            with self.assertRaisesRegex(compat.CompatibilityError, "connection lost"):
                compat.run_pair(args)
            retained = json.loads((Path(directory) / "dispatch.json").read_text())
            self.assertEqual(retained["dispatches"], {"official": "requested"})
            dispatch.side_effect = None
            with self.assertRaisesRegex(compat.CompatibilityError, "deadline"):
                compat.run_pair(args)
            # Only the unattempted Chimera dispatch is sent on resume.
            self.assertEqual(dispatch.call_count, 2)
            self.assertEqual(dispatch.call_args.args[4], "chimera")
            changed = copy.copy(args)
            changed.official_version = "2.338.3"
            with self.assertRaisesRegex(compat.CompatibilityError, "options differ"):
                compat.run_pair(changed)


class DeploymentTests(unittest.TestCase):
    def test_version_six_requires_service_evidence_and_independent_reference_expectations(self):
        import copy
        expected, actual = snapshot("official"), snapshot("chimera")
        for value in (expected, actual):
            value["observations"].update({key: True for key in compat.REQUIRED_BY_VERSION[6]
                                          if key not in value["observations"]})
            value["observations"]["suite"]["version"] = 6
            value["observations"]["deployment-results"] = compat.DEPLOYMENT_RESULTS.copy()
            value["jobs"].update({"output-finalization-failure": {"conclusion": "failure"},
                                  "expression-format-failure": {"conclusion": "failure"},
                                  "hashes": {"conclusion": "success"}})
            for mode in ("traversal", "broken", "unreadable"):
                value["jobs"][f"hash-errors ({mode})"] = {"conclusion": "failure"}
            for marker, order in compat.POST_ORDERS.items():
                value["observations"]["post-cleanup-" + marker] = {
                    "order": order, "state": marker, "stage": "pre" if marker == "pre-first" else "main"}
            value["observations"]["post-results"] = compat.POST_JOB_RESULTS.copy()
            for name, conclusion in compat.POST_JOB_RESULTS.items():
                job = "post-" + {"ENV_FAILURE": "env-failure"}.get(name, name.lower().replace("_", "-"))
                value["jobs"][job] = {"conclusion": conclusion}
            value["deployments"] = copy.deepcopy(compat.DEPLOYMENT_EXPECTED)
            for mode, result in compat.DEPLOYMENT_EXPECTED.items():
                name = (f"deployment-values ({mode})" if mode in {
                    "output", "empty", "malformed", "object", "masked"} else f"deployment-{mode}")
                value["jobs"][name] = {"conclusion": result["state"]}
        compare = ComparisonTests().compare
        self.assertTrue(compare(expected, actual)[0])
        actual["deployments"]["output"]["environment_url"] = "https://example.invalid/wrong"
        self.assertFalse(compare(expected, actual)[0])
        expected["deployments"]["output"]["environment_url"] = "https://example.invalid/wrong"
        with self.assertRaisesRegex(compat.CompatibilityError, "Official deployment service"):
            compare(expected, actual)
        actual.pop("deployments")
        with self.assertRaisesRegex(compat.CompatibilityError, "Missing chimera deployment service"):
            compare(expected, actual)

    @patch.object(compat, "pages")
    def test_collects_only_owned_deployment_urls_and_retains_service_responses(self, pages):
        identity = "c" * 32
        prefix = f"chimera-compat-{identity}-official-"
        records = [{"id": index, "environment": prefix + mode}
                   for index, mode in enumerate(compat.DEPLOYMENT_EXPECTED)]
        pages.side_effect = [records + [{"id": 99, "environment": "someone-else"}]] + [
            [value] for value in compat.DEPLOYMENT_EXPECTED.values()]
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory)
            actual = compat.collect_deployments("owner/repo", "a" * 40, "official", identity, output)
            self.assertEqual(actual, compat.DEPLOYMENT_EXPECTED)
            self.assertEqual(json.loads((output / "deployments.json").read_text()), records)
            self.assertEqual(len(json.loads((output / "deployment-statuses.json").read_text())), 8)
        self.assertEqual(pages.call_count, 9)

    @patch.object(compat, "pages")
    def test_missing_or_duplicate_or_unfinished_deployments_cannot_pass(self, pages):
        identity = "c" * 32
        record = {"id": 1, "environment": f"chimera-compat-{identity}-official-literal"}
        for responses in [
            [[]], [[record], [{"state": "queued"}]],
            [[record, record], [compat.DEPLOYMENT_EXPECTED['literal']]],
        ]:
            pages.side_effect = responses
            with tempfile.TemporaryDirectory() as directory:
                with self.assertRaises(compat.CompatibilityError):
                    compat.collect_deployments("owner/repo", "a" * 40, "official", identity, Path(directory))

    @patch.object(compat, "pages")
    def test_invalid_comparison_identity_is_rejected_before_reading_deployments(self, pages):
        with tempfile.TemporaryDirectory() as directory:
            with self.assertRaises(compat.CompatibilityError):
                compat.collect_deployments("owner/repo", "a" * 40, "official", None, Path(directory))
        pages.assert_not_called()


if __name__ == "__main__":
    unittest.main()
