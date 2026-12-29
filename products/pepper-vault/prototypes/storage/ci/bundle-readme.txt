Pepper Vault save chain: prototype command
==========================================

This build is NOT SIGNED and NOT REVIEWED FOR RELEASE. It exists to try the
save chain on macOS and Windows. Use it with invented data only: never with a
real database, a real password or a real key file. It has no warranty.

macOS and Windows will warn about a program from an unknown developer. That
is expected for an unsigned build. On macOS the downloaded files also lose
their execute permission:

    chmod +x pepper-vault-chain pepper-vault-storage
    xattr -d com.apple.quarantine pepper-vault-chain pepper-vault-storage

What is here
------------

pepper-vault-chain      the command
pepper-vault-storage    the codec probe that the guard calls
compat/                 the guard, in Python
references/             invented databases to try it on

Python 3.12 or newer must be installed. The command starts `python3`, on
Windows `python`. Set PYTHON to name another one.

A first cycle
-------------

The password is the first line of standard input. Keep the state directory
outside any synchronized folder: it holds the registry of accepted revisions
and encrypted copies of every version.

    cp references/v41.kdbx trial.kdbx
    echo synthetic-marker-passphrase-v41 | ./pepper-vault-chain init --state state --file trial.kdbx
    echo synthetic-marker-passphrase-v41 | ./pepper-vault-chain show --state state --file trial.kdbx
    printf 'synthetic-marker-passphrase-v41\nnew title' | ./pepper-vault-chain set \
        --state state --file trial.kdbx --entry JHYQ9N7dSrckfQfb2hnIHA== --field Title
    echo synthetic-marker-passphrase-v41 | ./pepper-vault-chain verify --state state --file trial.kdbx
    ./pepper-vault-chain status --state state --file trial.kdbx
    echo synthetic-marker-passphrase-v41 | ./pepper-vault-chain compare --state state --file trial.kdbx \
        FINGERPRINT live

FINGERPRINT is the start of a `copy` line of status, eight characters or more.
Run the command without arguments for the list of commands.

The references
--------------

Every reference has the password synthetic-marker-passphrase-NAME, where NAME
is the file name without .kdbx. keyfile.kdbx also needs --key-file
references/marker.keyx. rich.kdbx and public.kdbx hold things that a save
would lose, so they open and show, and every edit is refused.

When it says blocked
--------------------

The command stops whenever the file is not the accepted revision: after an
edit by another program, after an old version came back, when the file or the
registry is gone, after a conflict, or while another file with the same
beginning and ending of the name lies next to it. Nothing is chosen for you.
Look, compare, then decide:

    ... status --state state --file trial.kdbx
    ... compare --state state --file trial.kdbx accepted live

status prints `accepted FINGERPRINT` and `file FINGERPRINT`. compare prints
`first FINGERPRINT` and `second FINGERPRINT` before the differences: these
are the two versions that it compared, and no others.

A decision is for exact versions. It takes whole fingerprints, all 64
characters, never a word such as live: by the time you decide, the file may
hold something that you have not seen.

    the file is right, accept what it holds:
    ... reconcile --state state --file trial.kdbx \
        --accept FINGERPRINT-OF-THE-FILE

    the file is wrong, put a kept version in its place:
    ... reconcile --state state --file trial.kdbx \
        --accept FINGERPRINT-TO-KEEP --replacing FINGERPRINT-OF-THE-FILE

    the file is gone, bring a kept version back:
    ... reconcile --state state --file trial.kdbx \
        --accept FINGERPRINT-TO-KEEP --replacing missing

If the file is not what the decision names, the answer is `refused
file-changed` with the fingerprint that the file has now. Nothing is accepted
and nothing is written. Run status and compare again, look at that version,
and decide anew. What a decision puts aside is kept, and the command prints
it as `copy FINGERPRINT`.

compare keeps a foreign version before it shows it, also one that it cannot
read (`shown FINGERPRINT unreadable ...`). So a decision for a version that
you compared stays possible after another program has replaced the file. At
most four such versions wait at a time. A decision that names one takes it
over. To drop one without that:

    ... forget --state state --file trial.kdbx FINGERPRINT

A conflict copy is never touched. Compare with it by `@PATH`, move it away by
hand, then decide.
