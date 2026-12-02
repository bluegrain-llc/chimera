"""Check live summary processing evidence independently of runner equality.

This validates logs, annotations, and conclusions only. Rendered summary content
must be captured separately from GitHub's signed-in UI or a service readback.
"""

MODES = ("first", "overwrite", "delete", "empty", "oversize", "processing")
OBSERVATIONS = {"summary-" + mode for mode in MODES} | {
    "summary-node-" + marker + "-" + stage
    for marker in ("standalone", "nested") for stage in ("pre", "main", "post")
}
OVERSIZE = ("$GITHUB_STEP_SUMMARY upload aborted, supports content up to a size of 1024k, "
            "got 1024k. For more information see: https://docs.github.com/actions/using-workflows/"
            "workflow-commands-for-github-actions#adding-a-markdown-summary")
PROCESSING = "Failed to create step summary using 'GITHUB_STEP_SUMMARY':"


class SummaryValidationError(ValueError):
    pass


def validate(snapshot):
    observations = snapshot["observations"]
    if any(observations.get(case) is not True for case in OBSERVATIONS):
        raise SummaryValidationError("Missing summary lifecycle or fresh-file observation")
    job = snapshot["jobs"]["summaries"]
    if job["conclusion"] != "success" or any(step["conclusion"] != "success" for step in job["steps"]):
        raise SummaryValidationError("Summary processing errors must preserve successful step/job conclusions")
    failures = [annotation["message"] for annotation in job["annotations"]
                if annotation["annotation_level"] == "failure"]
    if (len(failures) != 2 or failures.count(OVERSIZE) != 1 or
            sum(message.startswith(PROCESSING) for message in failures) != 1):
        raise SummaryValidationError("Summary size/processing errors must reach GitHub annotations")
    if any(secret in str(snapshot) for secret in ("summary-sensitive-one", "summary-sensitive-two")):
        raise SummaryValidationError("Summary fixture secret appeared in collected evidence")
    return {"observations": len(OBSERVATIONS), "processing_annotations": 2,
            "rendered_content_verified": False}
