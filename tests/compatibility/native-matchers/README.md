This probe runs the actual `Runner.Worker` assembly and .NET runtime bundled with
[runner v2.338.2](https://github.com/actions/runner/tree/d1eb12d4b115c301201de27d667284e1a80f2ab5).
It is an optional fixture verification tool; Rust builds and CI use the recorded
fixtures and do not require .NET.

All C# sources in this directory are test helpers. They are built only by the
explicit reference-fixture tool and are outside Chimera's production build.

With an extracted official Linux runner and a .NET 8 SDK, run from the repository:

```sh
python3 tools/check_matcher_fixtures.py \
  --runner-dir /path/to/official-runner \
  --dotnet /path/to/dotnet-sdk/dotnet \
  --output /path/to/new-evidence-directory
```

The output directory must be new. The tool builds outside the checkout, loads the
runner's assemblies through its original dependency manifest and bundled runtime,
and rejects a mismatched assembly or runtime version. It checks regex captures,
configuration validation and conversions, positive timeout selection inputs, and
the case equivalence table and Unicode property ranges. Matcher-file cases use
the official IOUtil loader, including JSON extensions and encoding detection.
Output color cases read the compiled OutputManager prefix and regex, including
its NUL-prefixed behavior. Serializer error text contains JSON input positions;
for rejected configurations the verifier compares the exception type. It retains
the build log, invocation, and versioned verification result.

The regex fixture includes UTF-16 captures from valid supplementary characters.
Lone surrogate input cannot arrive through Chimera's UTF-8 line reader or be
represented by `serde_json`, so that input is excluded from Rust fixtures. This is
source and runtime validation, separate from the live workflow comparisons.

Summary fixtures invoke the real CreateStepSummaryCommand. A DispatchProxy records
its context publication calls and issues; it does not upload to a GitHub service.
The retained fixtures cover payload hashes, step identities, queue selection, file
encodings, size boundaries and scrubbed-file failures.

Environment-file fixtures call the real EnvFileKeyValuePairs iterator, retaining
assignments yielded before an error. Linux newline handling, heredoc termination,
empty names, BOM decoding and malformed input are recorded without reimplementing
the parser in the C# helper.

Output-name fixtures invoke ExecutionContext.SetOutput directly to verify empty
name validation before the native context-name guard.

File-command fixtures run the real FileCommandManager.ProcessFiles with its path,
environment, state and output extensions. A proxy records issues and command
results, while a real ExecutionContext handles environment and output contexts.
Summary processing is checked separately above. These cases retain partial
assignments, empty-name failures, current versus global environment contexts,
declared environment overrides, directory errors and Unicode PATH comparisons.

Secret-mask fixtures invoke the actual HostContext value encoders, SecretMasker,
Worker.InitializeSecretMasker and AddMaskCommandExtension. The probe records
UTF-16 encoder values and UTF-8 publication results for 66 cases, including
culture-sensitive standard .NET regexes, overlapping and zero-width matches,
endpoint credentials and dynamic multiline masks. A separate native regex export
checks all 30 BMP category tables used by the Rust standard-dialect engine.
Summary cases also verify encoded, regex, overlapping and exact multiline masks
against captured payload hashes. These probes use synthetic credentials only.
