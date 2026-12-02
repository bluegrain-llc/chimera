import copy
import unittest

import runner_compat_summaries as summaries


def snapshot():
    return {"observations":dict.fromkeys(summaries.OBSERVATIONS, True),
            "jobs":{"summaries":{"conclusion":"success", "steps":[{"conclusion":"success"}],
                    "annotations":[{"annotation_level":"failure", "message":summaries.OVERSIZE},
                                   {"annotation_level":"failure", "message":summaries.PROCESSING + " synthetic IO error"}]}}}


class SummaryAcceptanceTests(unittest.TestCase):
    def test_successful_processing_is_distinct_from_rendered_content_verification(self):
        result = summaries.validate(snapshot())
        self.assertEqual(result["observations"], 12)
        self.assertFalse(result["rendered_content_verified"])

    def test_missing_lifecycle_stage_or_nonfresh_file_is_rejected(self):
        for value in (False, None):
            evidence = snapshot()
            evidence["observations"]["summary-node-nested-post"] = value
            with self.assertRaisesRegex(summaries.SummaryValidationError, "observation"):
                summaries.validate(evidence)

    def test_errors_must_be_published_without_failing_steps_or_jobs(self):
        original = snapshot()
        for target in ("job", "step", "annotation", "extra-error"):
            evidence = copy.deepcopy(original)
            job = evidence["jobs"]["summaries"]
            if target == "job":
                job["conclusion"] = "failure"
            elif target == "step":
                job["steps"][0]["conclusion"] = "failure"
            elif target == "annotation":
                job["annotations"].pop()
            else:
                job["annotations"].append({"annotation_level":"failure", "message":"unexpected"})
            with self.assertRaises(summaries.SummaryValidationError):
                summaries.validate(evidence)

    def test_shared_masking_is_required(self):
        evidence = snapshot()
        evidence["observations"]["extra"] = "summary-sensitive-one"
        with self.assertRaisesRegex(summaries.SummaryValidationError, "secret"):
            summaries.validate(evidence)
