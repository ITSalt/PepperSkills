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
Compare the versions, then decide:

    ... compare --state state --file trial.kdbx accepted live
    ... reconcile --state state --file trial.kdbx --accept live

`--accept` takes live, accepted or the start of a fingerprint of a kept copy.
A conflict copy has to be moved away by hand before that.
