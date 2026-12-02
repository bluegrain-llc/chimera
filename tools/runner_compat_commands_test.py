import copy
import unittest

import runner_compat_commands as commands


def snapshot():
    annotations = [{**value,"message":message} for message,value in commands.control_annotations().items()]
    jobs = {"commands":{"conclusion":"success","annotations":annotations},
            "command-caps":{"conclusion":"success","annotations":[{"message":f"cap {n}"} for n in range(1,11)]},
            "command-isolation":{"conclusion":"success","annotations":[{"message":"job isolation error command"}]},
            "command-opt-in":{"conclusion":"success","annotations":[{"message":"Can't update NODE_OPTIONS environment variable using ::set-env:: command."}]}}
    for mode in ("output","echo","file","pattern","insecure"):
        jobs[f"command-invalid ({mode})"]={"conclusion":"failure","annotations":[
            {"annotation_level":"failure","message":"Unable to process command 'x' successfully."},
            {"annotation_level":"failure","message":"detail"}]}
    jobs["command-invalid (output)"]["annotations"].append({
        "annotation_level":"warning", "message":"The `set-output` command is deprecated and will be disabled soon."})
    for name, primary in (
        ("output-finalization-failure", "Fail to evaluate job outputs"),
        ("deployment-values (malformed)", "Failed to evaluate environment url"),
        ("deployment-values (object)", "Failed to evaluate environment url"),
    ):
        jobs[name] = {"annotations":[{"annotation_level":"failure", "message":message} for message in [primary,"detail"]]}
    for name, message in (
        ("output-filtering", "Skip output 'secret' since it may contain secret."),
        ("deployment-values (masked)", "Skip setting environment url as environment 'preview' may contain secret."),
    ):
        jobs[name] = {"annotations":[{"annotation_level":"warning", "message":message}]}
    return {"jobs":jobs,"observations":{
        "command-values":{"LEGACY":"visible","OBSERVED":"resumed","IGNORED":"hidden", "LOCAL_IGNORED":"", "LOCAL_RESUMED":"visible"},
        "command-opt-in":"allowed","command-results":copy.deepcopy(commands.EXPECTED_RESULTS),
        **{"command-node-"+stage:True for stage in ("pre","main","post")}}}


class CommandAcceptanceTests(unittest.TestCase):
    def test_complete_synthetic_evidence_is_accepted(self):
        self.assertEqual(commands.validate(snapshot()), {"control_annotations":16,"capped_annotations":10,"invalid_cases":5,"finalization_cases":5})

    def test_missing_transport_fails_even_when_job_conclusions_match(self):
        value = snapshot()
        value["jobs"]["commands"]["annotations"] = []
        with self.assertRaisesRegex(commands.CommandValidationError,"Missing command annotations"):
            commands.validate(value)

    def test_wrong_location_is_not_hidden_by_a_matching_message(self):
        value = snapshot()
        value["jobs"]["commands"]["annotations"][0]["end_column"] = 3
        with self.assertRaisesRegex(commands.CommandValidationError,"metadata differs"):
            commands.validate(value)

    def test_removed_or_unshared_matcher_state_must_not_publish_annotations(self):
        value = snapshot()
        value["jobs"]["commands"]["annotations"].append({"message":"removed multiline warning"})
        with self.assertRaisesRegex(commands.CommandValidationError,"Unexpected command annotation"):
            commands.validate(value)

    def test_job_scoped_registration_must_not_leak(self):
        value = snapshot()
        value["jobs"]["command-isolation"]["annotations"].append({"message":"isolated matcher warning"})
        with self.assertRaisesRegex(commands.CommandValidationError,"leaked across jobs"):
            commands.validate(value)

    def test_annotation_cap_is_required(self):
        value = snapshot()
        value["jobs"]["command-caps"]["annotations"].append({"message":"cap 11"})
        with self.assertRaisesRegex(commands.CommandValidationError,"cap differs"):
            commands.validate(value)

    def test_command_failures_need_annotations_and_a_failed_job(self):
        value = snapshot()
        value["jobs"]["command-invalid (file)"]["conclusion"]="success"
        with self.assertRaisesRegex(commands.CommandValidationError,"Malformed command result"):
            commands.validate(value)

    def test_node_cleanup_must_reach_the_observation(self):
        value = snapshot()
        value["observations"]["command-node-post"] = False
        with self.assertRaisesRegex(commands.CommandValidationError,"stage observation"):
            commands.validate(value)

    def test_invalid_output_preserves_deprecation_before_validation(self):
        value = snapshot()
        value["jobs"]["command-invalid (output)"]["annotations"].pop()
        with self.assertRaisesRegex(commands.CommandValidationError,"deprecation diagnostics"):
            commands.validate(value)

    def test_unexpected_warning_is_rejected_for_invalid_commands(self):
        value = snapshot()
        value["jobs"]["command-invalid (echo)"]["annotations"].append({
            "annotation_level":"warning", "message":"unexpected warning"})
        with self.assertRaisesRegex(commands.CommandValidationError,"deprecation diagnostics"):
            commands.validate(value)

    def test_finalization_diagnostics_must_reach_github_annotations(self):
        value = snapshot()
        value["jobs"]["deployment-values (object)"]["annotations"] = []
        with self.assertRaisesRegex(commands.CommandValidationError,"Finalization error annotations"):
            commands.validate(value)
