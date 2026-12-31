# Pepper Vault checks

Open each PR as a draft. Run local checks, then mark it ready for review once.
From this product directory run `bash scripts/check.sh` with the name of a workspace:
`core`, `desktop`, `launcher` or `receiver` for the product, `storage` or `isolation` for
the prototypes. Use Python 3.10+ with
`jsonschema` from the repository build requirements for evidence and unit tests.
Run `python3 -m unittest discover -s scripts` to exercise the gates.

Each workspace pins Rust and commits a separate lockfile. The dependency
gate evaluates SPDX expressions against the exact identifiers and permitted
`WITH` pairs in [dependencies.py](../scripts/dependencies.py). All terms of
`AND` must pass. One alternative suffices for `OR` or legacy `/`. Parentheses
override precedence. Missing and malformed expressions fail.
It checks every external package version against OSV before compilation.
Unavailable advisory data and unsupported sources fail the check.
Workspace packages require GPL-3.0-only.

The gate prints advisory IDs. Only RustSec `unmaintained` and `notice` entries
are nonblocking for the affected crate. Every other advisory, including
`unsound` and unknown kinds, fails unless the stream includes a
reviewed exception in the `advisory-exceptions.json` of its workspace.
Use a JSON array with one entry per exact OSV ID, crate name and version.
Give a nonblank reason explaining the exception. For example, a synthetic
test fixture could use the following entry.

```json
[
  {
    "id": "TEST-1",
    "package": "demo",
    "version": "1.0.0",
    "reason": "Only the disabled export feature is affected."
  }
]
```

Duplicate, malformed and unused entries fail. Remove an exception when
the dependency changes or the advisory no longer applies.

| Change | Draft or push to main | Ready PR |
| --- | --- | --- |
| One workspace | Linux for that stream | All its declared platforms |
| Shared product files or Vault workflow | Linux for each stream | All declared combinations |
| Only repository Vault specifications | Contracts | Contracts |
| Only unrelated files | No Vault run | No Vault run |

New commits on a PR supersede earlier runs for that PR. Each push to main
has its own concurrency group because its plan covers only that push.

All Vault runs check the specification examples. Each stream lists one platform
per line in `ci/platforms`. Linux is mandatory. Each entry requires a matching
Bash script under `ci/`, run from the workspace root. The final job recomputes
the expected combinations and checks the corresponding success outputs.

## Recording a run

Follow the [acceptance plan](../../../docs/pepper-vault/07-acceptance.ru.md).
Use one [JSON object](evidence.schema.json) per run. This synthetic example
illustrates the shape only.

```json
{
  "test": "receiver/recovery",
  "versions": {"os": "test", "prototype": "fixture-1"},
  "platform": "clean-linux-vps",
  "conditions": "Synthetic duplicate request after restart",
  "expected": "duplicate-rejected",
  "observed": "duplicate-rejected",
  "expected_effects": 0,
  "effects": 0,
  "sanitized_log": "logs/recovery.txt",
  "notes": "Count successful replacements",
  "decision": "PASS"
}
```

Set the expected outcome code and count before the run. Record the actual
code and count independently. Document the measured effect, environment,
versions and exclusions. Keep only a sanitized log reference.
Use `python3 scripts/evidence.py run.json` for one run and
`python3 scripts/evidence.py --complete runs.json` for a JSON array.
The [M0 registry](required.json) expands each group into every combination
of `group/test` and platform. Additional records cannot replace missing pairs.
List runs oldest first. Each registered pair needs a PASS as its last result.
The validator prints counts for all recorded decisions, including retries and
unregistered runs such as a deferred iPhone check. These extra runs do not
determine bundle success. FAIL, BLOCKED and SKIPPED never count as PASS.

Exit code 0 means a single PASS or a complete bundle. Code 1 means a valid
single FAIL, BLOCKED or SKIPPED, or a bundle missing a required latest PASS.
Code 2 means invalid or unreadable input, including a contradictory PASS.

M0 requires all registered checks on the listed platforms. Use the current
supported OS edition for `macos-arm64` and `windows11-x64`. Each desktop
needs separate `isolation/launcher-codex` and `isolation/launcher-claude-code`
results. Record `storage-device/S5` with Google Drive on both desktops and
`android-google-drive`. Include OS versions, providers and device details in
the conditions. Hosted runners cannot establish device compatibility.

Record previous supported editions under distinct platform names such as
`macos-arm64-previous` and `windows11-x64-previous`. These and `iphone` runs
do not gate M0. The deferred iPhone check remains required for release.

## Checking synthetic markers

Choose a unique synthetic marker per field. Capture the permitted test
surfaces separately, excluding allowed locations. Provide a JSON map of
area names to files or directories, for example
`{"argv":"captures/arguments.txt","traffic":"captures/endpoint.bin"}`.
Use paths relative to the working directory. The scanner reads supplied
captures only. It never collects live process arguments or network traffic.

Set `VAULT_TEST_MARKER` and run `python3 scripts/markers.py --control control.json`
on separate positive captures first. Include every byte sample returned by
`markers.controls(marker)` in each area. For example, from the product root
create a separate control file for the manifest with this command.

```bash
python3 - <<'PYTHON'
import os
from pathlib import Path
from scripts.markers import controls

samples = controls(os.environ["VAULT_TEST_MARKER"])
Path("positive.bin").write_bytes(b"\0".join(samples.values()))
PYTHON
```

Use a marker containing Cyrillic so the ASCII JSON control differs from
UTF-8. The controls include both UTF-16 byte orders, both hex cases and
line-wrapped base64 and base64url samples at each byte offset. Then run
`python3 scripts/markers.py captures.json` on the same areas from the test.
Archive both reports with the evidence. Missing controls, unreadable supplied
areas and unexpected matches fail. Omitted areas appear as unchecked.
Record these gaps in notes. A clean scan cannot exclude other channels.

The scanner reports either base64 alphabet as `base64`. It matches all
marker bits inside a larger UTF-8 payload, ignoring spaces, tabs and line
breaks in the encoding. It accepts JSON string content as produced by
`json.dumps(..., ensure_ascii=True)` with either hex case. Mixed literal
and escaped non-ASCII text, other escape conventions, multiple encoding
layers, compression and fragments split across files may evade detection.
Short markers can match unrelated bytes. Use long, distinct markers.
