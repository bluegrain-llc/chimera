# Differential runner validation

The compatibility backlog is tracked in
https://github.com/bluegrain-llc/chimera/issues/22.
The differential harness compares observations from identical workflow fixtures
dispatched to two dedicated runner pools. It requires Python 3.10 or later and
an authenticated GitHub CLI with permission to dispatch workflows and read
runs, job logs, check annotations, and deployments. It adds no Python dependencies.

Provision one pool with the official runner **v2.338.2**, disable automatic
updates, and give it a unique label such as `compat-official-2.338.2`. The source
reference for that version is:

https://github.com/actions/runner/tree/d1eb12d4b115c301201de27d667284e1a80f2ab5

Build the Chimera revision under test, register it in a second pool with a
different label such as `compat-chimera`, and record its full source commit and
binary version. The pools must have equivalent OS/architecture, tools, Python,
shells, repository access, and service configuration. The harness verifies the
official runner version from its setup logs. The Chimera version is supplied by
the operator; verify the deployed binary against that revision separately.

The fixture workflows must exist on the repository's default branch before
GitHub permits workflow dispatch. `--ref` selects a branch/tag; the harness
resolves it to a commit, checks it again before each dispatch, checks each run's
head, and checks out that exact commit inside the fixtures. Test the Chimera
build made from that commit. Both runs receive identical inputs except their
runner labels, engine identity, and workflow run IDs.

The lifecycle probe is a remote action pinned to its initial fixture commit.
The reference runner does not execute `pre` for local actions, so a local probe
would not test all three action stages.

```bash
python3 tools/runner_compat.py run \
  --repo bluegrain-llc/chimera --ref main \
  --official-labels '["self-hosted","compat-official-2.338.2"]' \
  --chimera-labels '["self-hosted","compat-chimera"]' \
  --chimera-version 'FULL_SOURCE_COMMIT / binary-version' \
  --output /path/outside/checkout/compatibility-run
```

The harness retains its dispatch identity **before** making each request. Resume
with the same command and output directory after an interruption. A request
whose response was lost is observed using that identity and is never sent again.
If no matching run appears before the retained deadline, inspect the dispatch
record and GitHub state. Use a new output directory for a deliberately new run.
The deadline is not restarted on resume.

`--containers` enables job/service containers and Alpine Node actions on pools
with Docker. `--live-services` enables artifact upload/download and an OIDC
request. These options change both runs together. Optional jobs remain visibly
skipped when disabled. The fixtures intentionally contain a failing post action
and a malformed environment file, so an official fixture run is expected to
have a failure conclusion. The **comparison**, rather than a successful fixture
conclusion, is the compatibility check.

Each engine directory contains `run.json`, `jobs.json`, `annotations.json`, the
unmodified `logs.zip`, and a derived `snapshot.json`. Version 6 also retains
`deployments.json` and `deployment-statuses.json`, and compares terminal
deployment states and URLs from GitHub's service. Environment names include the
comparison identity and engine so concurrent runs cannot overwrite this evidence. The top-level
`comparison.json` links both runs and lists validation gaps;
`differences.diff` shows mismatches. Missing required observations, malformed
records, conflicting duplicates, wrong versions, and different fixture commits
are errors. Exit codes are 0 for equal captured observations, 1 for mismatches,
and 2 for incomplete evidence or collection errors. CI runs offline tests of
the collector/comparator. Live comparison is an explicit validation command.

Existing runs can be captured separately and compared without further dispatch:

```bash
python3 tools/runner_compat.py collect --repo bluegrain-llc/chimera \
  --run-id OFFICIAL_RUN --engine official --version 2.338.2 \
  --commit FULL_FIXTURE_SHA --output evidence/official
python3 tools/runner_compat.py collect --repo bluegrain-llc/chimera \
  --run-id CHIMERA_RUN --engine chimera --version 'SOURCE_COMMIT / version' \
  --commit FULL_FIXTURE_SHA --output evidence/chimera
python3 tools/runner_compat.py compare \
  --official evidence/official/snapshot.json \
  --chimera evidence/chimera/snapshot.json --output evidence
```

## Comparison boundaries and outstanding coverage

The comparator compares job/step statuses and conclusions, check annotations,
and explicitly recorded workflow observations. It strips only the log timestamp
before parsing observation records. It excludes runner-internal setup/completion
steps from step comparison, and excludes annotation blob links. It does not
rewrite observation strings, paths, values, or error messages to hide differences.
Original infrastructure steps and logs remain available for inspection. Raw logs
use the runner's masking; treat the evidence directory as sensitive because a
masking defect is itself under test. Fixture secrets are synthetic, and the
fixtures never print runtime or OIDC tokens.

Suite version 2 adds filtered/empty/secret outputs, colliding step-output names,
literal expression-looking values, final environment evaluation, and an output
expression failure observed by a dependent job. The comparator still accepts
retained version 1 evidence using that version's required observations.

Suite version 3 adds numeric coercion and NaN comparisons, Unicode ordinal
comparisons, collection identity and indices, lazy function arguments, format
escaping/conversion and a failing format observed by a dependent job. It checks
whole contexts with typed matrix and reusable-workflow input handoffs. The local
composite manifest exercises runner expression parsing directly, including
`case()` and NaN literals. Context observations record selected stable metadata
and type checks; secret values and per-run identities are never printed. Whole
`github` and `secrets` serialization uses synthetic execution tests; live fixtures
check their identity and selected metadata without serializing credentials.

The pinned Linux runner bundles .NET 8.0.33. Its ICU ordinal comparer orders
valid surrogate pairs after BMP characters; this differs from comparing UTF-16
units without recognizing pairs. Reference source:

https://github.com/dotnet/runtime/blob/v8.0.33/src/libraries/System.Private.CoreLib/src/System/Globalization/OrdinalCasing.Icu.cs

Suite version 4 adds independently calculated hash expectations, ordered search
roots, exclusions/reinclusions, implicit directory traversal, hidden files,
character classes and escapes, UTF-16 wildcard width, file boundaries and empty
files. Separate probes check file links, optional directory links, symlink cycles
and workspace boundaries. A matrix exercises invalid traversal, broken links and
unreadable files, with cleanup and a dependent job observing failure. The
unreadable fixture requires non-root Linux pools. Windows coverage remains in #21.

The pinned helper retains the order of independent search roots and walks each
root depth first with sorted directory entries. Parent roots suppress redundant
child roots. This observed behavior takes precedence over the older ADR's global
sorting description. The workspace check is lexical: absolute paths outside the
workspace are ignored, while a matched workspace file link can read its target.
Directory links require `--follow-symbolic-links`; broken links fail by default
and are omitted when following links. The Rust implementation uses the same
pattern order, matching rules and two-stage SHA-256 hashing without adding a
runtime dependency.

Suite version 9 adds fresh identities across all five command files, Linux CRLF
values and PATH ordering, case-insensitive outputs and action state, partial
assignments before parsing errors, empty output names, blocked NODE_OPTIONS,
missing/directory files, detached stale writers, and standalone/embedded Node
pre/main/post handlers. The independent file-command validator checks expected
step/job conclusions and diagnostic messages; runner equality alone is insufficient.
Optional Docker fixtures verify file-command propagation into a job container.
PATH duplicate removal uses ICU4X collation with the worker's `system.culture`,
falling back to the process locale. Native processor fixtures cover canonical
Unicode, ignorable characters, and seven cultures, including Thai space handling
and Japanese width handling. Private/generated step contexts publish neither
outputs nor outcomes. C# fixtures call the real native file manager and context
methods; none run in production. Empty-name environment assignments fail the
current handler after updating global storage. Later steps rebuild their expression
environment from that storage. Successful file assignments override the current
handler's declared environment, while composite outputs and parent failure
conditions retain the parent context. Native and integration cases cover these
context boundaries.
Local Rust integration tests cover scripts, Node actions, Docker actions, and
composite scripts inside a job container, with Docker cases gated in hosted CI.

Suite version 10 checks 17 independently specified synthetic secret forms, a
secret-bearing declared output, downstream `needs`, and masked annotations. The
Rust masker applies all eleven upstream value encoders independently, merges
adjacent and overlapping UTF-16 ranges, and accepts server regex hints. The
shared regex engine keeps problem matchers' ECMAScript mode separate from the
standard .NET dialect used by secret hints, including culture-sensitive casing.
Native fixtures cover 66 masking cases, all 30 BMP Unicode categories, and 25
summary processing cases, including encoded and regex masks. Integration tests
capture live log frames, persisted logs, summary bytes, completion annotations,
and output filtering. Daemon text and JSON diagnostics combine active job masks
before replacement; invalid regex execution suppresses the affected publication.
The optional native probe calls the pinned HostContext, Worker and add-mask
handler directly. No C# implementation is used by the runner.

The C# reference probes are test-only helpers under
`tests/compatibility/native-matchers/`. The optional fixture verification tool
loads the pinned official runner assembly; production builds and normal CI use
recorded fixtures without requiring .NET.

Current fixtures cover declared/renamed outputs and downstream `needs`, mixed
expression types, collection equality, formatting, whole contexts, file hashing and
exclusions, lifecycle state and failed posts, environment-file propagation and
isolation, malformed files, annotation commands, literal/base64 masking, summary
file creation, and server-expanded matrix/reusable-workflow handoffs. Optional
fixtures exercise Docker HOME/service health, Alpine actions, artifacts, and OIDC.
GitHub owns matrix expansion and reusable-workflow scheduling.

An equal comparison proves equality only for the captured observations. The
following remain explicit validation gaps, tracked by the backlog and not
silently counted as passed: rendered summaries beyond the manually verified summary fixtures; additional
problem-matcher configurations and server-generated regex hint patterns;
all Docker options and image health/pull/shell combinations; cache backends and
service versions; external cancellation and signal timing; ownership renewal
faults; runner-group/removal/ephemeral/JIT lifecycle; job/container hooks; and
Windows/GHES environments. Extend fixtures and retained service evidence as
those capabilities are implemented. This initial harness does not close the
full differential-testing issue or claim full runner compatibility.

Action downloads consume supplied `actionsDownloadInfos` or resolve each remote
repository/ref through the job's Launch service. Legacy jobs discover the VSS
action-resolution resource. Both use the job runtime token for resolution and
the returned scoped token for the supplied archive URL, with `github.token` as
the fallback when scoped authentication is absent. A denied resolution or archive
request never falls back to a public API lookup. Archive cache entries use the
resolved repository and full commit SHA; the complete resolution stays fixed for
all stages in a job. HTTP tests cover the private-action contract, credential
fallback, expired/denied credentials, redirects, retries, and cancellation; an
execution test verifies a downloaded subpath action's pre/main/post, log masking,
and secret-output filtering.

A separate private fixture verifies sharing between repositories without granting
the workflow token access to the action repository. Its source action is pinned:

https://github.com/bluegrain-llc/chimera-private-action-fixture/tree/94fa3eed4eccf615e15baac2b8e42a98b5704ee0

The manual-only workflow and retained live runs require organization access:

https://github.com/bluegrain-llc/chimera-private-runner-fixture/blob/c4abc397c3d29639edfe884663c2fe4612901170/.github/workflows/private-actions.yml

https://github.com/bluegrain-llc/chimera-private-runner-fixture/actions/runs/46839932549

https://github.com/bluegrain-llc/chimera-private-runner-fixture/actions/runs/46839936517

These runs used official runner v2.338.2 and Chimera
f4dc37376f5aac0390adcca69b4e3e3d8f595301 with empty action caches. Both workflow
tokens received HTTP 404 for the source repository; both runners downloaded the
shared private subpath action and produced identical pre/main/post state, step
outputs, and downstream job outputs. The temporary fixture runners were removed
after collection. To repeat, register dedicated pools in the workflow repository,
dispatch private-actions.yml once per engine with the same comparison_id and
the appropriate JSON runner_labels, and collect each completed run with the
collect command above. Verify the six private-* observations, the pinned
official version, fixture commit, and successful job conclusions. The core
compare command still expects the full compatibility suite; this focused
fixture does not claim equality for the rest of the backlog.
The retained job records also expose a separate runtime/annotation gap: the
official runner reports that this Node 20 action is forced to Node 24, while
Chimera omits that warning. All private action observations and step conclusions
match; the original annotation difference remains in the collected evidence.

## Post-action validation

Suite version 5 records reverse cleanup ordering, action-specific saved state,
multiple post failures, prior main failure, post-if conditions, nested composites,
and tolerated top-level/embedded cleanup failures. It validates job conclusions
through downstream `needs`. Remote pre actions verify that cleanup is registered
when pre starts, even if main never runs. A separate environment-expression failure
checks that continue-on-error does not suppress errors before a handler starts.
Expected reference order, state and job results are mandatory in the collector;
older retained suite versions remain readable.

The `cancellation_only` dispatch input runs only `post-cancellation`. Use the same
full fixture SHA on both pools and a new 32-character lowercase hexadecimal
`comparison_id`. Its long main action saves state and writes
`RUNNER_TEMP/compat-post-ready-COMPARISON_ID`. After verifying that marker belongs
to this run and that the job is running on the selected pool, cancel that exact
run through GitHub. Collect both completed runs with the commands above. Verify
cancelled run/job conclusions, the cancelled main step, then cleanup order
`cancel-wait`, `cancel-only`, `cancel-final`; success/failure-only cleanup must be
absent. Compare the state and observations as well as job/step conclusions.
This exercises cancellation handoff and cleanup, while process signal escalation
remains tracked by #16. Dedicated runner pools are required; cancellation must
never target an unrelated run.

The post timeout probe uses two 40-second embedded cleanups inside an action with
a one-minute timeout. Both child cleanups share the parent deadline. The second
cleanup is interrupted, the composite post fails, and a separate job-level cleanup
still runs. Continue-on-error expressions are evaluated only for failures, in the
appropriate job/composite input scope. Local tests also verify an expired deadline
starts no further child handler and that cancellation cleanup is awaited.


## Deployment URL finalization

The job handoff's `actionsEnvironment` is preserved separately from environment
variables. URLs are evaluated after post actions, using final step outputs,
workflow environment values, and job status. Literal tokens stay literal;
missing/null declarations are omitted, while expressions yielding an empty value
send an empty URL. Invalid expressions or collection results fail finalization.
Accepted URLs are sent as `environmentUrl` in the Run Service completion request.
A URL matching the secret masker is omitted, and its diagnostic is masked.

Version 6 checks literal, absent, renamed-output, empty, malformed, collection,
masked, and post-action URL cases against actual GitHub deployment status records.
The post fixture deliberately fails cleanup to verify final environment and job
status. The collector requires terminal records for all eight cases and retains
raw responses. It rejects missing or duplicate records; collection can be resumed
if GitHub has not yet published a terminal status.

The reference runner's finalizer leaves an original literal URL token in place
when its value becomes masked during execution. Chimera deliberately omits that
URL as well as secret-bearing expression results. This avoids publishing a
masked value through completion; the unit suite covers both representations.
The live masking fixture uses an expression token and synthetic test data.
