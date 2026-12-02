#!/usr/bin/env python3
"""Collect and compare pinned GitHub runner compatibility workflow runs.

Uses only Python's standard library and the authenticated GitHub CLI. Raw API
responses and the original log archive stay beside the derived comparison.
"""

import argparse
import difflib
import io
import json
from pathlib import Path
import re
import subprocess
import sys
import time
import uuid
import zipfile

from runner_compat_masking import MARKER as MASKING_MARKER, MASK_CASES, OBSERVATIONS as MASK_OBSERVATIONS

WORKFLOW = "runner-compatibility.yml"
OFFICIAL_VERSION = "2.338.2"
OFFICIAL_COMMIT = "d1eb12d4b115c301201de27d667284e1a80f2ab5"
MARKER = "CHIMERA_COMPAT_OBSERVATION="
SHA = re.compile(r"[0-9a-f]{40}\Z")
# These are runner infrastructure steps, not workflow steps. Their original
# names, conclusions, and logs remain in jobs.json and logs.zip.
INFRASTRUCTURE_STEPS = {"Set up job", "Complete job", "Set up runner", "Cleanup"}
REQUIRED_OBSERVATIONS = {
    "suite", "expressions-hashes", "environment-files", "masking", "soft-failure", "needs",
    "matrix-one", "matrix-two", "reusable-input", "reusable-output",
    "malformed-file-cleanup",
} | {f"lifecycle-{stage}-{failure}" for stage in ("pre", "main", "post") for failure in ("false", "true")}
REQUIRED_BY_VERSION = {
    1: REQUIRED_OBSERVATIONS,
    2: REQUIRED_OBSERVATIONS | {"output-finalization-reached", "output-results"},
    3: REQUIRED_OBSERVATIONS | {"output-finalization-reached", "output-results",
        "expression-values", "expression-contexts", "expression-action",
        "expression-format-cleanup", "expression-format-result", "expression-reusable-context"},
}

REQUIRED_BY_VERSION[4] = REQUIRED_BY_VERSION[3] | {
    "hash-values", "hash-expected", "hash-links", "hash-links-expected", "hash-error-results",
} | {f"hash-error-{stage}-{mode}" for stage in ("prepare", "cleanup")
     for mode in ("traversal", "broken", "unreadable")}

POST_ORDERS = {
    "seq-final": ["seq-fail-two", "seq-fail-one", "seq-failure", "seq-final"],
    "tol-final": ["tol-fail", "tol-success", "tol-final"],
    "prior-final": ["prior-main", "prior-failure", "prior-final"],
    "nested-final": ["nested-fail", "nested-success", "nested-final"],
    "nested-tolerated-final": ["nested-tolerated-fail", "nested-tolerated-final"],
    "pre-first": ["pre-second", "pre-first"],
    "env-final": ["env-final"],
    "timeout-final": ["timeout-two", "timeout-final"],
}
POST_JOB_RESULTS = {"SEQUENCE": "failure", "TOLERATED": "success", "PRIOR": "failure",
                    "NESTED": "failure", "NESTED_TOLERATED": "success", "PRE": "failure",
                    "ENV_FAILURE": "failure", "TIMEOUT": "failure"}
REQUIRED_BY_VERSION[5] = REQUIRED_BY_VERSION[4] | {"post-results"} | {
    "post-cleanup-" + marker for order in POST_ORDERS.values() for marker in order
} | {"post-wait-timeout-one", "post-wait-timeout-two"}


DEPLOYMENT_RESULTS = {"LITERAL": "success", "MISSING": "success", "VALUES": "failure", "POST": "failure"}
DEPLOYMENT_EXPECTED = {
    "literal": {"state": "success", "environment_url": "https://example.invalid/literal"},
    "missing": {"state": "success", "environment_url": ""},
    "output": {"state": "success", "environment_url": "https://example.invalid/release-42"},
    "empty": {"state": "success", "environment_url": ""},
    "malformed": {"state": "failure", "environment_url": ""},
    "object": {"state": "failure", "environment_url": ""},
    "masked": {"state": "success", "environment_url": ""},
    "post": {"state": "failure", "environment_url": "https://example.invalid/post/failure"},
}
REQUIRED_BY_VERSION[6] = REQUIRED_BY_VERSION[5] | {"deployment-results"} | {
    "deployment-" + mode for mode in DEPLOYMENT_EXPECTED
}


COMMAND_RESULTS = {"COMMANDS":"success", "INVALID":"failure", "OPT_IN":"success", "ISOLATION":"success", "CAPS":"success"}
REQUIRED_BY_VERSION[7] = REQUIRED_BY_VERSION[6] | {
    "command-values", "command-node-pre", "command-node-main", "command-node-post",
    "command-opt-in", "command-isolation", "command-caps", "command-results",
} | {"command-invalid-cleanup-" + mode for mode in ("output","echo","file","pattern","insecure")}


REQUIRED_BY_VERSION[8] = REQUIRED_BY_VERSION[7] | {
    "summary-" + mode for mode in ("first", "overwrite", "delete", "empty", "oversize", "processing")
} | {"summary-node-" + marker + "-" + stage
     for marker in ("standalone", "nested") for stage in ("pre", "main", "post")}


from runner_compat_files import OBSERVATIONS as FILE_OBSERVATIONS
REQUIRED_BY_VERSION[9] = REQUIRED_BY_VERSION[8] | FILE_OBSERVATIONS

REQUIRED_BY_VERSION[10] = REQUIRED_BY_VERSION[9] | MASK_OBSERVATIONS


def collect_deployments(repo, commit, engine, comparison_id, output):
    """Keep service evidence for environments unique to this comparison/engine."""
    if not isinstance(comparison_id, str) or not re.fullmatch(r"[0-9a-f]{32}", comparison_id):
        raise CompatibilityError("Invalid deployment comparison identity")
    prefix = f"chimera-compat-{comparison_id}-{engine}-"
    deployments = [deployment for deployment in pages(
        f"repos/{repo}/deployments?sha={commit}", None
    ) if deployment["environment"].startswith(prefix)]
    write_json(output / "deployments.json", deployments)
    statuses = {}
    normalized = {}
    for deployment in deployments:
        mode = deployment["environment"][len(prefix):]
        if mode not in DEPLOYMENT_EXPECTED or mode in normalized:
            raise CompatibilityError("Unexpected or duplicate fixture deployment")
        history = pages(f"repos/{repo}/deployments/{deployment['id']}/statuses", None)
        statuses[str(deployment["id"])] = history
        write_json(output / "deployment-statuses.json", statuses)
        if not history or history[0]["state"] not in {"success", "failure", "error"}:
            raise CompatibilityError(f"Deployment {mode} has no terminal status; collect again after publication")
        normalized[mode] = {"state": history[0]["state"],
                            "environment_url": history[0].get("environment_url") or ""}
    if normalized.keys() != DEPLOYMENT_EXPECTED.keys():
        raise CompatibilityError("Missing fixture deployment records; collect again after publication")
    return normalized


class CompatibilityError(Exception):
    pass


def gh_api(endpoint, payload=None, binary=False):
    command = ["gh", "api", endpoint]
    if payload is not None:
        command += ["--method", "POST", "--input", "-"]
    result = subprocess.run(
        command, input=json.dumps(payload).encode() if payload is not None else None,
        capture_output=True, check=False,
    )
    if result.returncode:
        # Do not print request payloads or signed service URLs on failure.
        raise CompatibilityError(f"GitHub request failed: {endpoint} (exit {result.returncode})")
    if binary:
        return result.stdout
    return json.loads(result.stdout) if result.stdout.strip() else None


def pages(endpoint, field):
    values = []
    page = 1
    while True:
        separator = "&" if "?" in endpoint else "?"
        response = gh_api(f"{endpoint}{separator}per_page=100&page={page}")
        batch = response[field] if field else response
        values.extend(batch)
        if len(batch) < 100:
            return values
        page += 1


def write_json(path, value):
    path.write_text(json.dumps(value, indent=2, sort_keys=True) + "\n")


def read_observations(log_archive):
    observations = {}
    versions = set()
    with zipfile.ZipFile(io.BytesIO(log_archive)) as archive:
        for name in archive.namelist():
            if not name.endswith(".txt"):
                continue
            for line in archive.read(name).decode("utf-8", errors="replace").splitlines():
                match = re.search(r"Current runner version: ['\"]?([0-9.]+)", line)
                if match:
                    versions.add(match.group(1))
                # A script echo in the setup log is not an observation. Fixtures
                # print this marker as a complete line, after the log timestamp.
                line = re.sub(r"^\d{4}-\d\d-\d\dT\S+\s+", "", line)
                if line.startswith(MASKING_MARKER):
                    key, separator, value = line[len(MASKING_MARKER):].partition("=")
                    if not separator or key not in MASK_CASES:
                        raise CompatibilityError(f"Malformed masking observation in {name}")
                elif line.startswith(MARKER):
                    try:
                        record = json.loads(line[len(MARKER):])
                        key = record["case"]
                        value = record["value"]
                    except (ValueError, KeyError, TypeError) as error:
                        raise CompatibilityError(f"Malformed observation in {name}") from error
                else:
                    continue
                if not isinstance(key, str) or not key:
                    raise CompatibilityError(f"Invalid observation identity in {name}")
                # GitHub log archives may include the same line in a combined
                # job log and its per-step log. Conflicting duplicates are errors.
                if key in observations and observations[key] != value:
                    raise CompatibilityError(f"Conflicting observations: {key}")
                observations[key] = value
    return observations, sorted(versions)


def normalize_annotation(annotation):
    return {key: annotation.get(key) for key in (
        "path", "start_line", "end_line", "start_column", "end_column",
        "annotation_level", "title", "message", "raw_details",
    )}


def collect(repo, run_id, output, engine, version, commit):
    output = Path(output)
    output.mkdir(parents=True, exist_ok=True)
    prefix = f"repos/{repo}"
    run = gh_api(f"{prefix}/actions/runs/{run_id}")
    if run["status"] != "completed":
        raise CompatibilityError(f"Run {run_id} is still {run['status']}")
    if run["head_sha"] != commit:
        raise CompatibilityError("Run head differs from the pinned fixture/Chimera commit")
    attempt = run["run_attempt"]
    previous = output / "snapshot.json"
    if previous.exists():
        retained = json.loads(previous.read_text())
        if (retained["repository"], retained["run_id"], retained["attempt"]) != (repo, run_id, attempt):
            raise CompatibilityError("Evidence directory contains another run/attempt; use a new directory")
    # Pin the attempt, so a concurrent rerun cannot mix observations.
    jobs = pages(f"{prefix}/actions/runs/{run_id}/attempts/{attempt}/jobs", "jobs")
    logs = gh_api(f"{prefix}/actions/runs/{run_id}/attempts/{attempt}/logs", binary=True)
    (output / "logs.zip").write_bytes(logs)
    write_json(output / "run.json", run)
    write_json(output / "jobs.json", jobs)
    observations, observed_versions = read_observations(logs)
    annotations = {}
    normalized_jobs = {}
    for job in jobs:
        if job["name"] in normalized_jobs:
            raise CompatibilityError(f"Duplicate job name: {job['name']}")
        steps = [
            {"name": step["name"], "status": step["status"], "conclusion": step["conclusion"]}
            for step in job.get("steps", []) if step["name"] not in INFRASTRUCTURE_STEPS
        ]
        check_id = job.get("check_run_url", "").rstrip("/").rsplit("/", 1)[-1]
        raw_annotations = pages(f"{prefix}/check-runs/{check_id}/annotations", None) if check_id else []
        annotations[job["name"]] = raw_annotations
        normalized_jobs[job["name"]] = {
            "status": job["status"], "conclusion": job["conclusion"], "steps": steps,
            "annotations": sorted(
                (normalize_annotation(x) for x in raw_annotations),
                key=lambda x: json.dumps(x, sort_keys=True),
            ),
        }
    write_json(output / "annotations.json", annotations)
    if engine == "official" and observed_versions != [version]:
        raise CompatibilityError(
            f"Expected official runner {version}; observed versions: {observed_versions}"
        )
    snapshot = {
        "schema": 1, "repository": repo, "fixture_sha": commit,
        "engine": engine, "engine_version": version,
        "reference_source": OFFICIAL_COMMIT if version == OFFICIAL_VERSION else None,
        "observed_runner_versions": observed_versions,
        "run_id": run_id, "attempt": attempt, "run_url": run["html_url"],
        "conclusion": run["conclusion"], "jobs": normalized_jobs,
        "observations": observations,
    }
    suite = observations.get("suite", {})
    if isinstance(suite, dict) and suite.get("version", 1) >= 6:
        snapshot["deployments"] = collect_deployments(
            repo, commit, engine, suite.get("comparison_id"), output)
    write_json(output / "snapshot.json", snapshot)
    return snapshot


def compare(official, chimera, output):
    expected = json.loads(Path(official).read_text())
    actual = json.loads(Path(chimera).read_text())
    for snapshot, engine in [(expected, "official"), (actual, "chimera")]:
        if snapshot.get("schema") != 1 or snapshot.get("engine") != engine:
            raise CompatibilityError(f"Expected a schema 1 {engine} snapshot")
    if expected["fixture_sha"] != actual["fixture_sha"] or expected["repository"] != actual["repository"]:
        raise CompatibilityError("Snapshots must use identical fixture commits and repositories")
    for snapshot in (expected, actual):
        observations = snapshot.get("observations", {})
        suite = observations.get("suite", {})
        if not isinstance(suite, dict) or suite.get("fixture_sha") != snapshot["fixture_sha"]:
            raise CompatibilityError("Fixture input observation does not match the pinned commit")
        version = suite.get("version", 1)
        if version not in REQUIRED_BY_VERSION:
            raise CompatibilityError(f"Unknown fixture suite version: {version}")
        if version >= 6 and not isinstance(snapshot.get("deployments"), dict):
            raise CompatibilityError(f"Missing {snapshot['engine']} deployment service evidence")
        required = set(REQUIRED_BY_VERSION[version])
        if suite.get("live_services"):
            required.add("artifact-oidc")
        if suite.get("containers"):
            required |= {"docker-home", "lifecycle-pre-alpine", "lifecycle-main-alpine", "lifecycle-post-alpine"}
        missing = required - observations.keys()
        if missing:
            raise CompatibilityError(f"Missing {snapshot['engine']} observations: {', '.join(sorted(missing))}")
    if expected.get("observed_runner_versions") != [expected["engine_version"]]:
        raise CompatibilityError("Official runner version was not verified from its setup log")
    for name, conclusion in {"core": "success", "post-failure": "failure", "malformed-file": "failure"}.items():
        if expected["jobs"].get(name, {}).get("conclusion") != conclusion:
            raise CompatibilityError(f"Official fixture {name} did not reach its expected {conclusion} conclusion")
    if expected["observations"]["suite"].get("version", 1) >= 2:
        if expected["jobs"].get("output-finalization-failure", {}).get("conclusion") != "failure":
            raise CompatibilityError("Official output finalization failure fixture did not fail")
    if expected["observations"]["suite"].get("version", 1) >= 3:
        if expected["jobs"].get("expression-format-failure", {}).get("conclusion") != "failure":
            raise CompatibilityError("Official invalid format fixture did not fail")
    if expected["observations"]["suite"].get("version", 1) >= 4:
        if expected["jobs"].get("hashes", {}).get("conclusion") != "success":
            raise CompatibilityError("Official hash values fixture did not succeed")
        for mode in ("traversal", "broken", "unreadable"):
            if expected["jobs"].get(f"hash-errors ({mode})", {}).get("conclusion") != "failure":
                raise CompatibilityError(f"Official hash {mode} fixture did not fail")
            if f"hash-unexpected-{mode}" in expected["observations"]:
                raise CompatibilityError(f"Official hash {mode} fixture unexpectedly executed")
    if expected["observations"]["suite"].get("version", 1) >= 5:
        observations = expected["observations"]
        for marker, order in POST_ORDERS.items():
            value = {"order": order, "state": marker, "stage": "pre" if marker == "pre-first" else "main"}
            if observations["post-cleanup-" + marker] != value:
                raise CompatibilityError(f"Official post cleanup order/state differs for {marker}")
        if observations["post-results"] != POST_JOB_RESULTS:
            raise CompatibilityError("Official post job results differ from expected conclusions")
        for name, conclusion in POST_JOB_RESULTS.items():
            job = "post-" + {"ENV_FAILURE": "env-failure"}.get(name, name.lower().replace("_", "-"))
            if expected["jobs"].get(job, {}).get("conclusion") != conclusion:
                raise CompatibilityError(f"Official {job} did not reach its expected {conclusion} conclusion")
    if expected["observations"]["suite"].get("version", 1) >= 6:
        if expected["deployments"] != DEPLOYMENT_EXPECTED:
            raise CompatibilityError("Official deployment service results differ from expected URLs/states")
        if expected["observations"]["deployment-results"] != DEPLOYMENT_RESULTS:
            raise CompatibilityError("Official deployment finalization job results differ")
        for mode, result in DEPLOYMENT_EXPECTED.items():
            name = (f"deployment-values ({mode})" if mode in {
                "output", "empty", "malformed", "object", "masked"} else f"deployment-{mode}")
            if expected["jobs"].get(name, {}).get("conclusion") != result["state"]:
                raise CompatibilityError(f"Official {name} did not reach its expected conclusion")
    if expected["observations"]["suite"].get("version", 1) >= 7:
        observations = expected["observations"]
        if observations["command-values"] != {"LEGACY":"visible", "OBSERVED":"resumed", "IGNORED":"hidden", "LOCAL_IGNORED":"", "LOCAL_RESUMED":"visible"}:
            raise CompatibilityError("Official command values differ from expected output/stop behavior")
        if observations["command-opt-in"] != "allowed" or observations["command-results"] != COMMAND_RESULTS:
            raise CompatibilityError("Official command opt-in/job results differ from expected behavior")
        for job, conclusion in {"commands":"success", "command-opt-in":"success", "command-isolation":"success", "command-caps":"success"}.items():
            if expected["jobs"].get(job, {}).get("conclusion") != conclusion:
                raise CompatibilityError(f"Official {job} did not reach its expected conclusion")
        for mode in ("output","echo","file","pattern","insecure"):
            if expected["jobs"].get(f"command-invalid ({mode})", {}).get("conclusion") != "failure":
                raise CompatibilityError(f"Official invalid command {mode} did not fail")
    if expected["observations"]["suite"].get("version", 1) >= 7:
        from runner_compat_commands import CommandValidationError, validate
        try:
            validate(expected)
            validate(actual)
        except CommandValidationError as error:
            raise CompatibilityError(str(error)) from error
    if expected["observations"]["suite"].get("version", 1) >= 9:
        from runner_compat_files import FileValidationError, validate
        try:
            validate(expected)
            validate(actual)
        except FileValidationError as error:
            raise CompatibilityError(str(error)) from error
    if expected["observations"]["suite"].get("version", 1) >= 10:
        from runner_compat_masking import MaskValidationError, validate
        try:
            validate(expected)
            validate(actual)
        except MaskValidationError as error:
            raise CompatibilityError(str(error)) from error
    keys = ["conclusion", "jobs", "observations"]
    if expected["observations"]["suite"].get("version", 1) >= 6:
        keys.append("deployments")
    left = {key: expected[key] for key in keys}
    right = {key: actual[key] for key in keys}
    diff = list(difflib.unified_diff(
        json.dumps(left, sort_keys=True, indent=2).splitlines(),
        json.dumps(right, sort_keys=True, indent=2).splitlines(),
        fromfile="official", tofile="chimera", lineterm="",
    ))
    output = Path(output)
    output.mkdir(parents=True, exist_ok=True)
    (output / "differences.diff").write_text("\n".join(diff) + ("\n" if diff else ""))
    unvalidated = [
        "Rendered summaries require GitHub UI/service evidence.",
        "Private shared actions, hooks, renewal faults, registration/JIT, GHES and Windows need dedicated provisioned environments.",
        "Cache service selection, full matcher/masking/Docker coverage require additional fixtures.",
        "Cancellation signal sequencing requires an externally cancelled run.",
    ]
    if expected["observations"]["suite"].get("version", 1) < 6:
        unvalidated.append("Deployment links require the version 6 service evidence fixture.")
    if not expected["observations"]["suite"].get("live_services"):
        unvalidated.append("Artifacts and OIDC require the optional live-services suite.")
    if not expected["observations"]["suite"].get("containers"):
        unvalidated.append("Docker and Alpine require the optional containers suite.")
    report = {
        "equal": not diff, "official_run": expected["run_url"],
        "chimera_run": actual["run_url"], "fixture_sha": expected["fixture_sha"],
        "unvalidated": unvalidated,
    }
    write_json(output / "comparison.json", report)
    return not diff


def dispatch(repo, ref, sha, labels, engine, comparison_id, live_services, containers):
    payload = {
        "ref": ref, "inputs": {
            "runner_labels": json.dumps(labels), "fixture_sha": sha,
            "engine": engine, "comparison_id": comparison_id,
            "live_services": str(live_services).lower(), "containers": str(containers).lower(),
        },
    }
    gh_api(f"repos/{repo}/actions/workflows/{WORKFLOW}/dispatches", payload)


def run_pair(args):
    root = Path(args.output)
    root.mkdir(parents=True, exist_ok=True)
    state_path = root / "dispatch.json"
    # Never repeat an uncertain dispatch. Retain identity before either write.
    if state_path.exists():
        state = json.loads(state_path.read_text())
        options = {
            "repository": args.repo, "ref": args.ref,
            "official_version": args.official_version, "chimera_version": args.chimera_version,
            "live_services": args.live_services, "containers": args.containers,
            "official_labels": args.official_labels, "chimera_labels": args.chimera_labels,
        }
        if any(state[key] != value for key, value in options.items()):
            raise CompatibilityError("Retained dispatch options differ; use its original options to resume")
    else:
        sha = gh_api(f"repos/{args.repo}/commits/{args.ref}")["sha"]
        state = {
            "repository": args.repo, "ref": args.ref, "sha": sha,
            "comparison_id": uuid.uuid4().hex, "dispatches": {},
            "official_version": args.official_version, "chimera_version": args.chimera_version,
            "live_services": args.live_services, "containers": args.containers,
            "official_labels": args.official_labels, "chimera_labels": args.chimera_labels,
            "deadline": time.time() + args.timeout,
        }
        write_json(state_path, state)
    for engine in ("official", "chimera"):
        if engine not in state["dispatches"]:
            # Confirm the branch/tag still names the pinned workflow before writing.
            if gh_api(f"repos/{args.repo}/commits/{args.ref}")["sha"] != state["sha"]:
                raise CompatibilityError("Workflow ref moved; use a new output directory for a new comparison")
            state["dispatches"][engine] = "requested"
            write_json(state_path, state)
            dispatch(args.repo, args.ref, state["sha"], state[f"{engine}_labels"], engine,
                     state["comparison_id"], state["live_services"], state["containers"])
            state["dispatches"][engine] = "sent"
            write_json(state_path, state)
    snapshots = {}
    while time.time() < state["deadline"]:
        runs = pages(f"repos/{args.repo}/actions/workflows/{WORKFLOW}/runs?event=workflow_dispatch&head_sha={state['sha']}", "workflow_runs")
        for engine in ("official", "chimera"):
            title = f"Runner compatibility / {state['comparison_id']} / {engine}"
            matches = [run for run in runs if run["display_title"] == title]
            if len(matches) > 1:
                raise CompatibilityError(f"Ambiguous dispatch for {engine}; inspect the retained comparison ID")
            if matches and matches[0]["status"] == "completed" and engine not in snapshots:
                run = matches[0]
                snapshots[engine] = collect(args.repo, run["id"], root / engine, engine,
                                            state[f"{engine}_version"], state["sha"])
                print(f"Captured {engine}: {run['html_url']}", flush=True)
        if len(snapshots) == 2:
            return compare(root / "official/snapshot.json", root / "chimera/snapshot.json", root)
        time.sleep(10)
    raise CompatibilityError("Comparison deadline expired; inspect retained run IDs/dispatch identity before continuing")


def labels(value):
    parsed = json.loads(value)
    if not isinstance(parsed, list) or not parsed or any(not isinstance(x, str) or not x for x in parsed):
        raise argparse.ArgumentTypeError("Runner labels must be a nonempty JSON array of strings")
    return parsed


def full_sha(value):
    if not SHA.fullmatch(value):
        raise argparse.ArgumentTypeError("Expected a full lowercase commit SHA")
    return value


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    run = commands.add_parser("run", help="Dispatch identical fixtures to two pre-provisioned runner pools")
    run.add_argument("--repo", required=True)
    run.add_argument("--ref", required=True, help="Branch or tag containing the fixture workflow")
    run.add_argument("--official-labels", required=True, type=labels)
    run.add_argument("--chimera-labels", required=True, type=labels)
    run.add_argument("--official-version", default=OFFICIAL_VERSION)
    run.add_argument("--chimera-version", required=True)
    run.add_argument("--live-services", action="store_true")
    run.add_argument("--containers", action="store_true")
    run.add_argument("--timeout", type=int, default=1800)
    run.add_argument("--output", required=True)
    capture = commands.add_parser("collect", help="Retain raw evidence from an existing completed run")
    capture.add_argument("--repo", required=True)
    capture.add_argument("--run-id", required=True, type=int)
    capture.add_argument("--engine", required=True, choices=["official", "chimera"])
    capture.add_argument("--version", required=True)
    capture.add_argument("--commit", required=True, type=full_sha)
    capture.add_argument("--output", required=True)
    comparison = commands.add_parser("compare", help="Compare retained snapshots without network access")
    comparison.add_argument("--official", required=True)
    comparison.add_argument("--chimera", required=True)
    comparison.add_argument("--output", required=True)
    args = parser.parse_args()
    try:
        if args.command == "run":
            success = run_pair(args)
        elif args.command == "collect":
            collect(args.repo, args.run_id, args.output, args.engine, args.version, args.commit)
            success = True
        else:
            success = compare(args.official, args.chimera, args.output)
        return 0 if success else 1
    except (CompatibilityError, OSError, ValueError, zipfile.BadZipFile) as error:
        print(f"runner compatibility: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
