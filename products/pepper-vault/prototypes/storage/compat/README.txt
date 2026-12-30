Synthetic KDBX compatibility corpus
===================================

From the storage workspace on Linux with Python 3.10+, libcrypto.so.3 and
libargon2.so.1, run

    python3 compat/corpus.py artifacts/compat

Use an output directory dedicated to generated files. The command replaces
files of the same name. Budget 150 MiB of disk and 2 GiB of RAM. Fresh seeds,
salts and IVs change generated ciphertext on each run. The keepassxc reference
is copied verbatim from this directory. All semantic values and key
components are synthetic. Never use the fixture readers on untrusted files.
They intentionally process even the over-limit cases to verify the corpus.

adapter-report.txt, input-report.txt and fuzz-report.txt describe the trials
that use this corpus. chain-report.txt describes the save chain command, which
calls the guard through guard.py. client-report.txt describes the exchange with
KeePassXC. client_trial.py runs it, client.py holds its rules.

references/ pins the small cases v40, v41, no-bin, empty, keyfile, rich and
public with marker.keyx, under the passwords that this command gives them, so
that the save chain can cycle them on systems without these libraries.
test_corpus.py compares each with a newly generated one.

Read manifest.json after a successful exit. Each stem selects <stem>.kdbx,
its UTF-8 password and optional XML key file. The wrong-key case intentionally
lists an incorrect password. Reader disagreement fails the command and leaves
the case quarantined. Only "reference" files are baselines. Compare "loss"
files against rich.json. "reject" files test input handling. The "malformed"
case missing-value contains a String with no Value child. Clients may reject
it or omit the field. Exclude it from reference success counts. The two fixture
readers verify integrity and syntax for this corpus. The adapter under test
must enforce resource limits before expensive work.

v40 and v41 use the recommended end marker. empty has a zero-length end
field. public includes nonempty public custom data and must block automatic
copy and write. rich adds unknown XML to v41. file uses uncompressed data
and a header comment for byte alignment. inflated counts the entire GZip
output including the inner header. M, I and P measure Argon2id memory in
bytes, iterations and lanes respectively. The -over cases add one unit.
M-over encodes the extra byte in the header. Argon2 takes whole KiB, so
the adapter must check the byte limit before conversion.

Client reference
----------------

keepassxc.kdbx is a synthetic v41 file last saved by keepassxc-cli 2.8.0.
The Linux x86_64 AppImage came from the official release at
https://github.com/keepassxreboot/keepassxc/releases/tag/2.8.0 .
Before extracting it as an unprivileged user, we matched
KeePassXC-2.8.0-1-x86_64.AppImage against its published .DIGEST file
(SHA-256 3ab1bfbb422272334b48057e6bfc984c839375d9a1cd9350c4ea62ca0b55ca5f).
To reproduce the edit in a scratch directory with compat on PYTHONPATH, run

    python3 - <<'PY'
    from pathlib import Path
    import generate
    data = generate.create("v41", b"synthetic-marker-passphrase-keepassxc")
    Path("trial.kdbx").write_bytes(data)
    PY
    keepassxc-cli edit -u marker-xc-user trial.kdbx marker-title

Enter synthetic-marker-passphrase-keepassxc at the prompt. Expect fresh
ciphertext, timestamps and client metadata. The baseline starts after the
edit. KeePassXC skips MasterKeyChangeForceOnce on import and stores entry
tags with commas. It archives the prior username and writes an empty History
for the discarded entry. Routine tests use the pinned file without KeePassXC.

no-bin is a generated 4.1 reference with recycling disabled, a nil bin UUID,
no bin group, no tags, and empty History and DeletedObjects containers.

Snapshot v1
-----------

Run Python from compat/ to compare a candidate save with a generated snapshot.

    import json
    from pathlib import Path
    from corpus import agree
    from snapshot import compare

    root = Path("../artifacts/compat")
    case = json.loads((root / "manifest.json").read_text())["v41"]
    expected = json.loads((root / "v41.json").read_text())
    actual = agree(Path("saved.kdbx").read_bytes(), case["password"].encode(), None)
    print(compare(expected, actual))

Pass XML key file bytes as the third argument when required. The readers
target the fixture subset of KDBX 4.x with AES-CBC, Argon2id v1.3 and an
inner ChaCha20 stream. They share primitive bindings. One reads framed
streams and ElementTree nodes. The other uses offsets and DOM traversal.

The JSON object has schema 1, header (numeric version and hex ID 12) and
KeePassFile. Other transport details such as salt, compression, end marker
and KDF costs are outside the semantic comparison. Check manifest metrics
separately.

String, Binary and CustomData items use bracketed keys, for example
Item[marker-meta-key]. Live entries, groups, custom icons and deleted
objects use bracketed UUIDs within their parent. Reordering these objects
does not change their identities. A new UUID replaces a subtree, so the
report shows a removal and an addition. For duplicate identities, sort
the projected siblings by JSON with sorted keys and append #1, #2, etc.
after the first copy. Even identical copies count separately.

field-order preserves String order. History uses Entry[0], Entry[1], etc.
because revisions share a UUID and their sequence matters. Auto-type
associations retain rule order because window patterns can overlap and
repeat. As with other unkeyed XML siblings, the first is Association and
subsequent ones are Association[1], Association[2], etc.

Attributes use an @ prefix. text holds decoded values, preserving protection
attributes and Unicode. Binary references resolve to content with flags and
a SHA-256 digest of the referenced bytes. Unreferenced binary pool entries
and XML formatting are outside this contract. Extensions in this corpus
use element-only or text-only content without namespaces.

compare returns one record per changed leaf or added/removed subtree.
Each contains an escaped JSON Pointer path, class and change (added,
removed or changed). Classes describe the kind of difference.
The only exceptions are exact report records listed in allowed.json.
Reader agreement always ignores exceptions.

empty-values.kdbx is a small checked-in copy of the empty-values case.
It exercises a discarded entry with a self-closing protected Password,
a zero-byte attachment, empty keys, empty plain and protected values and an
inner end field with data. An empty element retains its attributes and
has no text member. An absent element has no member at all.

The 4.0 and 4.1 references include separate entry and group timestamps,
expiry settings, custom data, auto-type settings, colours and multiline
plain text. Group tags, previous parents, quality checks, custom icon
names and modification times for icons and custom data appear only in
4.1. Loss case names identify the mutation. Several cases can share a
report class, for example entry-times and group-times both test metadata.

Coverage updates
----------------

header-auth changes the IV and recomputes the public header digest, retaining
the old HMAC. empty-values now uses non-whitespace inner end data, so a reader
that starts XML at the beginning of that value fails. Historical records have
distinct times, tags, icons and custom data. Repeated associations, icons,
deleted objects and custom items include a separate group icon.

String changes use the actual line endings and non-ASCII sequences, independent
of the field name. A protection change takes precedence. A line ending change
takes precedence over Unicode when both differ. Other String changes are value
changes. Future XML in the corpus is classified as an extension.

Codec trials
------------

See adapter-report.txt for the candidate matrix, interpretation, source
review and limitations. Run the storage check to build and test the guarded
adapter. With a checked debug build, python3 compat/matrix.py prints the
42 outcomes for the 14 references. Use synthetic inputs only.

Generated histories now have per-revision AutoType associations, except
in empty-values to preserve its pinned baseline. Comments and processing
instructions are outside snapshot v1 and force read-only access. See
input-report.txt for the bounded Linux trial and its limitations.

The run on real devices is in ../device: instruction.ru.md for the owner,
run.py for the computers, intake.py for what comes back. ci/device builds the
kit and dry-runs it on each system.
