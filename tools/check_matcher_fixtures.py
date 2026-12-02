#!/usr/bin/env python3
"""Compare matcher fixtures to the pinned official runner's installed assemblies."""

import argparse
import json
from pathlib import Path
import re
import shutil
import subprocess

ROOT = Path(__file__).resolve().parents[1]
SOURCE = "https://github.com/actions/runner/tree/d1eb12d4b115c301201de27d667284e1a80f2ab5"


def invoke(command, requests):
    result = subprocess.run(
        command,
        input="".join(json.dumps(request, ensure_ascii=True) + "\n" for request in requests),
        capture_output=True,
        encoding="utf-8",
        check=True,
    )
    values = [json.loads(line) for line in result.stdout.splitlines()]
    if len(values) != len(requests):
        raise RuntimeError("Native probe returned an incomplete response")
    return values


def check_fixtures(command):
    version = invoke(command, [{"op": "version"}])[0]["result"]
    if version["runtime"] != ".NET 8.0.33" or "Version=2.338.2.0" not in version["worker"]:
        raise RuntimeError(f"Expected runner v2.338.2 and its .NET 8.0.33 runtime: {version}")
    counts = {}
    for kind in ["regex", "config", "timeout"]:
        path = ROOT / "tests/fixtures" / f"matcher_{kind}_native.json"
        fixture = json.loads(path.read_text())
        requests = []
        for case in fixture["cases"]:
            if kind == "regex":
                requests.append({"op": "regex", "pattern": case["pattern"], "line": case["line"]})
            elif kind == "config":
                requests.append({"op": "matcher", "config": case["config"], "lines": ["abc"]})
            else:
                requests.append({"op": "timespan", "value": case["value"]})
        responses = invoke(command, requests)
        for case, response in zip(fixture["cases"], responses):
            expected = case["expected"]
            if kind == "timeout":
                matched = response.get("ok") and response.get("result") == expected
            elif expected["ok"]:
                matched = response == expected
            else:
                # Serializer exception messages embed the input's formatting.
                matched = response.get("ok") is False and response.get("error") == expected["error"]
            if not matched:
                raise RuntimeError(f"Native {kind} result changed: {case}; observed: {response}")
        counts[kind] = len(requests)
    folded = invoke(command, [{"op": "casefold"}])[0]
    if not folded["ok"]:
        raise RuntimeError(f"Unable to export case equivalences: {folded}")
    source = (ROOT / "src/job/matchers/case_folding.rs").read_text()
    actual = [[int(number) for number in group.split(",")] for group in re.findall(r"^\s*&\[([0-9, ]+)\],$", source, re.M)]
    if actual != folded["result"]:
        raise RuntimeError("Native case equivalence table changed")
    return {"source": SOURCE, **version, "cases": counts, "case_equivalence_groups": len(actual)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runner-dir", type=Path, required=True, help="Extracted official Linux runner v2.338.2")
    parser.add_argument("--dotnet", type=Path, required=True, help=".NET 8 SDK executable; the probe uses the runner's bundled runtime")
    parser.add_argument("--output", type=Path, required=True, help="New external directory for build output and evidence")
    args = parser.parse_args()
    runner_bin = args.runner_dir.resolve() / "bin"
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    build = output / "build"
    project = ROOT / "tests/compatibility/native-matchers/MatcherProbe.csproj"
    with (output / "build.log").open("w") as log:
        subprocess.run(
            [str(args.dotnet.resolve()), "build", str(project), "-o", str(build),
             f"-p:RunnerBin={runner_bin}", f"-p:BaseIntermediateOutputPath={output / 'obj'}/"],
            stdout=log, stderr=subprocess.STDOUT, check=True,
        )
    native = output / "native"
    native.mkdir()
    for entry in runner_bin.iterdir():
        (native / entry.name).symlink_to(entry, target_is_directory=entry.is_dir())
    shutil.copy2(build / "MatcherProbe.dll", native / "MatcherProbe.dll")
    shutil.copy2(runner_bin / "Runner.Worker.runtimeconfig.json", native / "MatcherProbe.runtimeconfig.json")
    command = [str(args.dotnet.resolve()), "exec", "--runtimeconfig", str(native / "MatcherProbe.runtimeconfig.json"),
               "--depsfile", str(native / "Runner.Worker.deps.json"), str(native / "MatcherProbe.dll")]
    (output / "command.json").write_text(json.dumps(command, indent=2) + "\n")
    result = check_fixtures(command)
    (output / "verified.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
