# Pepper Vault receiver

Replaces one file with settings on a server of the owner, as a whole, after the owner has
confirmed it in Pepper Vault. The rules come from the
[contracts](../../../docs/pepper-vault/03-contracts.ru.md), section 4, `deploy.env`.
Use synthetic data only. The page for the owner is [README.ru.md](./README.ru.md), in Russian.

One static file for Linux x86_64 with systemd. The application for macOS carries it, puts it on the
server and gives the owner one command that checks and installs it: see
[DELIVERY.md](../desktop/DELIVERY.md). `bash static.sh DIRECTORY` builds the file, with its SHA-256
next to it.

```console
$ sudo ./pepper-vault-receiver add app --user demo --file /srv/demo/env/app.env --key "ssh-ed25519 ..."
$ sudo pepper-vault-receiver list
$ sudo pepper-vault-receiver accept app    # after a change by hand or an interrupted delivery
$ sudo pepper-vault-receiver restore app   # the previous version, for 24 hours
$ sudo pepper-vault-receiver remove app
```

`add` shows the names in the file, tells what it adds, asks, and prints one line for the sender.
It refuses if anything of these names is there already and not from a receiver. If it fails later,
it takes back only what this run has added.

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
let plan = sender.plan(&names)?;             // plan.names(): added, overwritten, removed
let report = sender.deliver(&plan, &values); // Applied, Rejected, NotSent or Unknown, and why
let last = sender.check()?;                  // the last delivery, also after a restart
```

- `Target::fits` and `fit` say before a connection whether a name, an account, a path and the
  settings can be used. `fit` names the setting that cannot.
- Values go only through the standard input of `ssh`, after the server has shown that it means the
  same target. The settings, the agent and the known hosts of the owner are not used.
- Nothing is sent twice. A plan is good for one delivery to the target that has made it.
- `NotSent` means that the values have not left this computer. If they have, and the server has no
  record of the delivery after the plan has ended, the end stays `Unknown`: the file is most likely
  as it was. The next delivery is possible then.
- While the server can still tell the end, `plan` refuses, and `check` asks for the receipt.
- `directory` holds the last delivery and its end, without values. `check` repeats the end until the
  next delivery begins. Each target needs a directory of its own.

## Checks

`bash ../scripts/check.sh receiver` runs everywhere. `ci/installed` installs the receiver on a
disposable GitHub machine and is not for any other: users, sshd, sudo, a service, lost connections
and a killed worker in each phase, a full disk, removal.

## Limits

- One key and one directory for each target. Two targets never share a directory.
- A server that was put back to an old snapshot is not noticed.
- The key gives no login and runs no command, but settings can change how the service starts, and so
  what it does. If the key is lost, look at the file first, `restore` it if somebody has replaced it,
  and then `remove` the target: that deletes the previous version too.
- `docker run --env-file` reads the file itself: run it as root or as the account of the service.
- After moving the settings to their own directory, delete the old copy.
