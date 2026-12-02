#!/usr/bin/env python3
"""Compare matcher fixtures to the pinned official runner's installed assemblies."""

import argparse
import base64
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
    if version.get("probeVersion") != 3:
        raise RuntimeError("Native probe capabilities were not verified")
    counts = {}
    for kind in ["regex", "config", "timeout", "file"]:
        path = ROOT / "tests/fixtures" / f"matcher_{kind}_native.json"
        fixture = json.loads(path.read_text())
        requests = []
        for case in fixture["cases"]:
            if kind == "regex":
                requests.append({"op": "regex", "pattern": case["pattern"], "line": case["line"]})
            elif kind == "config":
                requests.append({"op": "matcher", "config": case["config"], "lines": ["abc"]})
            elif kind == "file":
                requests.append({"op": "configFile", "bytes": case["bytes"]})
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
    colors = [
        ("\x1b[31mwarning\x1b[0m", "\x1b[31mwarning\x1b[0m"),
        ("3[31m", "3[31m"),
        ("\x1b[0m 3[31mwarning", "\x1b[0m 3[31mwarning"),
        ("\0" + "33[31mwarning", "warning"),
        ("\x1b[0m \0" + "33[31mwarning", "\x1b[0m warning"),
    ]
    responses = invoke(command, [{"op": "outputColor", "line": line} for line, _ in colors])
    if responses != [{"ok": True, "result": expected} for _, expected in colors]:
        raise RuntimeError(f"Native output color stripping changed: {responses}")
    counts["output_color"] = len(colors)
    summary_cases = json.loads((ROOT / "tests/fixtures/summary_file_native.json").read_text())["cases"]
    requests = []
    for case in summary_cases:
        payload = case.get("bytes")
        if payload is None:
            text = case.get("text", "")
            if "repeat" in case:
                text = case["repeat"]["text"] * case["repeat"]["count"]
            payload = base64.b64encode(text.encode()).decode()
        requests.append({"op":"summaryFile", "bytes":payload,
                         **{key:case[key] for key in ("mode", "masks", "regexes", "results", "embedded") if key in case}})
    responses = invoke(command, requests)
    for case, response in zip(summary_cases, responses):
        if response != {"ok":True, "result":case["expected"]}:
            raise RuntimeError(f"Native summary processing changed: {case['name']}; observed: {response}")
    counts["summary"] = len(summary_cases)
    env_cases = json.loads((ROOT / "tests/fixtures/env_file_native.json").read_text())["cases"]
    requests = [{"op":"envFile", "mode":case.get("mode", "file"),
                 "bytes":case.get("bytes", base64.b64encode(case.get("text", "").encode()).decode())}
                for case in env_cases]
    for case, response in zip(env_cases, invoke(command, requests)):
        if response != {"ok":True, "result":case["expected"]}:
            raise RuntimeError(f"Native env-file parsing changed: {case['name']}; observed: {response}")
    counts["env_file"] = len(env_cases)
    output_cases = json.loads((ROOT / "tests/fixtures/env_output_name_native.json").read_text())["cases"]
    responses = invoke(command, [{"op":"outputName", "name":case["name"]} for case in output_cases])
    for case, response in zip(output_cases, responses):
        if response != case["expected"]:
            raise RuntimeError(f"Native output name validation changed: {response}")
    counts["output_name"] = len(output_cases)
    command_cases = json.loads((ROOT / "tests/fixtures/file_commands_native.json").read_text())["cases"]
    responses = invoke(command, [{"op":"fileCommands", **case["input"]} for case in command_cases])
    for case, response in zip(command_cases, responses):
        if response != {"ok":True, "result":case["expected"]}:
            raise RuntimeError(f"Native file command processing changed: {case['name']}; observed: {response}")
    counts["file_commands"] = len(command_cases)
    mask_cases = json.loads((ROOT / "tests/fixtures/secret_masker_native.json").read_text())["cases"]
    responses = invoke(command, [{"op":"secretMask", **case["input"]} for case in mask_cases])
    for case, response in zip(mask_cases, responses):
        if response != case["expected"]:
            raise RuntimeError(f"Native secret masking changed: {case['name']}; observed: {response}")
    counts["secret_masker"] = len(mask_cases)
    source = re.sub(r"\s+", "", (ROOT / "src/job/regex/unicode_categories.rs").read_text())
    categories = {name: [[int(start), int(end)] for start, end in re.findall(r"\((\d+),(\d+)\)", ranges)]
                  for name, ranges in re.findall(r'\("([^"]+)",&\[(.*?)\],?\)', source)}
    actual_categories = invoke(command, [{"op":"regexCategories", "names":list(categories)}])[0]
    if len(categories) != 30 or actual_categories != {"ok":True, "result":categories}:
        raise RuntimeError("Native regex Unicode categories changed")
    counts["regex_categories"] = len(categories)
    folded = invoke(command, [{"op": "casefold"}])[0]
    if not folded["ok"]:
        raise RuntimeError(f"Unable to export case equivalences: {folded}")
    source = (ROOT / "src/job/regex/case_folding.rs").read_text()
    actual = [[int(number) for number in group.split(",")] for group in re.findall(r"^\s*&\[([0-9, ]+)\],$", source, re.M)]
    if actual != folded["result"]:
        raise RuntimeError("Native case equivalence table changed")
    properties = invoke(command, [{"op": "blocks"}])[0]
    if not properties["ok"]:
        raise RuntimeError(f"Unable to export Unicode properties: {properties}")
    source = re.sub(r"\s+", "", (ROOT / "src/job/regex/unicode_blocks.rs").read_text())
    recorded = {name: [(int(start), int(end)) for start, end in re.findall(r"\((\d+),(\d+)\)", ranges)]
                for name, ranges in re.findall(r'\("([^"]+)",&\[(.*?)\],?\)', source)}
    for row in properties["result"]:
        units = row["units"]
        ranges = [(units[index], units[index + 1] if index + 1 < len(units) else 65536)
                  for index in range(0, len(units), 2)]
        if recorded.get(row["name"]) != ranges:
            raise RuntimeError(f"Native property ranges changed: {row['name']}")
    if len(recorded) != len(properties["result"]):
        raise RuntimeError("Native property set changed")
    return {"source": SOURCE, **version, "cases": counts, "case_equivalence_groups": len(actual), "unicode_properties": len(recorded)}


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
            [str(args.dotnet.resolve()), "build", str(project), "--disable-build-servers",
             "-p:UseSharedCompilation=false", "-o", str(build),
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
