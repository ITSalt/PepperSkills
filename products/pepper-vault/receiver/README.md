# Pepper Vault receiver

Replaces one file with settings on a server of the owner, as a whole, after the owner has
confirmed it in Pepper Vault. The rules come from the
[contracts](../../../docs/pepper-vault/03-contracts.ru.md), section 4, `deploy.env`.
Use synthetic data only. The page for the owner is [README.ru.md](./README.ru.md), in Russian.

One static file for Linux x86_64 with systemd, built by `bash static.sh DIRECTORY`:

```console
$ sudo ./pepper-vault-receiver add app --user demo --file /srv/demo/env/app.env --key "ssh-ed25519 ..."
$ sudo pepper-vault-receiver list
$ sudo pepper-vault-receiver accept app    # after a change by hand or an interrupted delivery
$ sudo pepper-vault-receiver restore app   # the previous version, for 24 hours
$ sudo pepper-vault-receiver remove app
```

`add` shows the names in the file, tells what it adds, asks, and prints one line for the sender.

## How a call gets to the file

```text
ssh, key of this target only -> sshd -> pv-app, whose shell is the receiver
  -> sudo, one rule with four exact commands -> worker as the account of the service -> file
```

- The account `pv-NAME` has no other shell. Its `authorized_keys` belongs to root and has
  `restrict` and a forced command with the name of the target.
- The worker keeps its state in `/var/lib/pepper-vault-receiver/NAME/state`, without values.
- An hourly timer runs `maintain` as the service. It deletes the previous version after 24 hours.
- sshd, its settings and the account of the service do not change.

## Send

`sender` is for macOS and Linux and needs `/usr/bin/ssh`:

```rust,ignore
let sender = Sender { target: Target::parse(line)?, address, port: None, key, directory };
let plan = sender.plan(&names)?;             // plan.names: added, overwritten, removed
let report = sender.deliver(&plan, &values); // Applied, Rejected, NotSent or Unknown, and why
let report = sender.check();                 // after Unknown, also after a restart
```

- Values go only through the standard input of `ssh`, after the server has shown that it means the
  same target. The settings, the agent and the known hosts of the owner are not used.
- Nothing is sent twice. While an end is unknown, `plan` refuses. `check` asks for the receipt.
- `directory` holds the last delivery without values. Each target needs a directory of its own.

## Checks

`bash ../scripts/check.sh receiver` runs everywhere. `ci/installed` installs the receiver on a
disposable GitHub machine and is not for any other: users, sshd, sudo, a service, lost connections
and a killed worker in each phase, a full disk, removal.

## Limits

- One key and one directory for each target. Two targets never share a directory.
- A server that was put back to an old snapshot is not noticed.
- After `remove` and `add`, an unknown end of an earlier delivery is told as not sent.
