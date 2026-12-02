"""Independent acceptance assertions for the live command/annotation fixtures."""

EXPECTED_RESULTS = {"COMMANDS":"success", "INVALID":"failure", "OPT_IN":"success", "ISOLATION":"success", "CAPS":"success"}

class CommandValidationError(ValueError):
    pass

FILE = "tests/compatibility/data/a.txt"
B_FILE = "tests/compatibility/data/b.txt"


def control_annotations():
    values = {}
    def add(message, level, line, column=None, title="", path=FILE, end_column=None):
        values[message] = {"path":path, "start_line":line, "end_line":line,
                           "start_column":column, "end_column":column if end_column is None else end_column,
                           "annotation_level":level, "title":title}
    add("command notice", "notice", 2, 3, "Mixed, title", end_column=7)
    add("command warning", "warning", 4)
    add("legacy error", "failure", 6, title="Legacy")
    add("masked ***", "warning", 8)
    add("multiline first", "warning", 12)
    add("multiline second", "warning", 13)
    add("single matcher warning", "warning", 3, 2)
    add("fresh step error command", "failure", 10)
    add("nested multiline warning", "warning", 14)
    add("nested single warning", "warning", 3, 2, path=B_FILE)
    for stage in ("pre", "main", "post"):
        add(f"node {stage} notice", "notice", 2, title=f"Node {stage}")
    for stage in ("main", "post"):
        add(f"node {stage} matcher warning", "warning", 2, 3)
    add("node post multiline warning", "warning", 22)
    return values


def validate(snapshot):
    jobs = snapshot["jobs"]
    observations = snapshot["observations"]
    if observations["command-values"] != {"LEGACY":"visible", "OBSERVED":"resumed", "IGNORED":"hidden", "LOCAL_IGNORED":"", "LOCAL_RESUMED":"visible"}:
        raise CommandValidationError("Command output/stop/resume values differ from independent expectations")
    if observations["command-opt-in"] != "allowed" or observations["command-results"] != EXPECTED_RESULTS:
        raise CommandValidationError("Command opt-in or job results differ from independent expectations")
    for stage in ("pre", "main", "post"):
        if observations["command-node-" + stage] is not True:
            raise CommandValidationError("Node command stage observation is missing")
    expected = control_annotations()
    seen = set()
    for annotation in jobs["commands"]["annotations"]:
        message = annotation["message"]
        if message not in expected:
            if not message.startswith("The `set-output` command is deprecated"):
                raise CommandValidationError(f"Unexpected command annotation: {message}")
            continue
        if message in seen:
            raise CommandValidationError(f"Duplicate command annotation: {message}")
        seen.add(message)
        actual = {key: annotation.get(key) for key in expected[message]}
        actual["title"] = actual["title"] or ""
        if actual != expected[message]:
            raise CommandValidationError(f"Command annotation metadata differs for {message}: {actual}")
    if seen != expected.keys():
        raise CommandValidationError(f"Missing command annotations: {sorted(expected.keys() - seen)}")
    caps = jobs["command-caps"]["annotations"]
    if sorted(annotation["message"] for annotation in caps) != sorted(f"cap {number}" for number in range(1,11)):
        raise CommandValidationError("Published warning annotation cap differs from ten")
    isolation = jobs["command-isolation"]["annotations"]
    if len(isolation) != 1 or isolation[0]["message"] != "job isolation error command":
        raise CommandValidationError("Matcher registrations leaked across jobs")
    opt_in = jobs["command-opt-in"]["annotations"]
    if len(opt_in) != 1 or opt_in[0]["message"] != "Can't update NODE_OPTIONS environment variable using ::set-env:: command.":
        raise CommandValidationError("Legacy command restriction diagnostics differ")
    for mode in ("output", "echo", "file", "pattern", "insecure"):
        job = jobs[f"command-invalid ({mode})"]
        annotations = job["annotations"]
        # SetOutputCommandExtension reports deprecation before validating name.
        warnings = [a for a in annotations if a["annotation_level"] == "warning"]
        failures = [a for a in annotations if a["annotation_level"] == "failure"]
        expected_warnings = 1 if mode == "output" else 0
        if (len(warnings) != expected_warnings or
                any(not a["message"].startswith("The `set-output` command is deprecated") for a in warnings)):
            raise CommandValidationError(f"Malformed command deprecation diagnostics differ: {mode}")
        if job["conclusion"] != "failure" or len(failures) != 2 or len(annotations) != 2 + expected_warnings:
            raise CommandValidationError(f"Malformed command result/annotations differ: {mode}")
        if sum(a["message"].startswith("Unable to process command '") for a in annotations) != 1:
            raise CommandValidationError(f"Malformed command primary diagnostic missing: {mode}")
    for name in ("commands", "command-caps", "command-opt-in", "command-isolation"):
        if jobs[name]["conclusion"] != "success":
            raise CommandValidationError(f"Error annotations incorrectly failed job: {name}")
    for name, primary in (
        ("output-finalization-failure", "Fail to evaluate job outputs"),
        ("deployment-values (malformed)", "Failed to evaluate environment url"),
        ("deployment-values (object)", "Failed to evaluate environment url"),
    ):
        annotations = jobs[name]["annotations"]
        if (len(annotations) != 2 or any(a["annotation_level"] != "failure" for a in annotations) or
                sum(a["message"] == primary for a in annotations) != 1):
            raise CommandValidationError(f"Finalization error annotations differ: {name}")
    for name, prefix in (
        ("output-filtering", "Skip output 'secret' since it may contain secret."),
        ("deployment-values (masked)", "Skip setting environment url as environment '"),
    ):
        annotations = jobs[name]["annotations"]
        if (len(annotations) != 1 or annotations[0]["annotation_level"] != "warning" or
                not annotations[0]["message"].startswith(prefix)):
            raise CommandValidationError(f"Finalization warning annotations differ: {name}")
    return {"control_annotations":len(expected), "capped_annotations":len(caps), "invalid_cases":5, "finalization_cases":5}
