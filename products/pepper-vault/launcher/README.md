# The environment of the agent

A separate macOS account for the sessions of an agent that needs Pepper Vault. Inside it the
agent may do anything. It cannot reach the files, the memory or the windows of the owner.
Ordinary sessions do not change. macOS and Claude Code only. For the owner:
[README.ru.md](README.ru.md) (in Russian).

**Agent actions stay switched off until the owner has tried this on a personal Mac.** The hosted
runner has no login window and no Claude account.

## Commands

| Command | What it does |
| --- | --- |
| `pepper-vault-launcher install --client PEPPER_VAULT` | Asks for an administrator once. Makes the account `pepperagent`, `/Library/PepperVaultAgent` and one launchd job, then installs Claude Code with the rights of the agent |
| `pepper-vault-launcher install-claude` | Repeats the last part |
| `pepper-vault-launcher session [PROJECT] [-- COMMAND]` | Opens a session with Claude Code or another command. No administrator |
| `pepper-vault-launcher remove [--with-work]` | Ends the processes of the agent and removes what the installation made |

## How a session works

launchd listens on `start.sock`, which only the owner can open. For each connection it starts
`pepper-vault-launcher inside` under the account of the agent in an audit session of its own,
as it does for SSH. No program with the rights of root waits for requests. That process opens a
new terminal, passes it to the owner and starts the command with an environment of its own.

The first session with a project copies the commits of its current branch to `work/NAME`.
Other branches, tags, files that are not committed, Git settings and addresses of servers stay with the
owner. PROJECT has to be the root of its repository: a directory inside one is refused, because
the copy would have all of it.

The owner may read `work`, the agent may not write anywhere else. Fetch the work of the agent into
a branch, as `README.ru.md` shows. With `FETCH_HEAD` alone the next fetch loses it.

One session is open at a time. It ends with the command, with the terminal of the owner or with
the connection. Every process of the account is then killed, and a new process of the job confirms
that none is left.

## For the application

| Part | Use |
| --- | --- |
| `Installation::socket()` | `/Library/PepperVaultAgent/channel/agent.sock`. The session has it in `PEPPER_VAULT_SOCKET` |
| `Door` | Opens this socket. `accept` or `admit` tells who is there, from the kernel only |
| `Peer` | The account, the audit session and the attempt. Every session is a new attempt, and the agent has its number in `PEPPER_VAULT_ATTEMPT` and the task in `PEPPER_VAULT_TASK` |
| `open_session` | The session and the attempt that are open now, or none |
| `Stranger` | Somebody else, or the agent outside the open session. Refuse it |
| `run` | Starts a pinned program once with the values and returns `Passed`, `Failed` or `TimedOut` |
| `call` | Asks a pinned address once with a key and returns `Accepted`, `Rejected`, `NotSent`, `Broken` or `TimedOut` |

`run` compares the SHA-256 of the program, refuses one that others may replace, passes the values
in variables or as standard input, and leaves everything else of the environment out. Seatbelt
closes the network, other programs and all files besides the program. The limit is 60 seconds.
Output is thrown away. A program needs to be a single file: scripts and libraries of its own are
refused by Seatbelt or before the start.

## Calling an API with a key

`call(&Request, key)` sends one GET to the address that the owner registered. It blocks for up to
10 seconds and a little more, so keep it off the thread of the window.

| Part of `Request` | Meaning |
| --- | --- |
| `address` | `https://HOST[:PORT][/PATH]`, without parameters. An international name in its `xn--` form, no IPv6 number |
| `authorization` | `Bearer`, `Header(name)` with the key alone, but no name that the connection needs itself, such as `Host`, or `Basic(user)` with the key as the password |
| `accepted` | Statuses that count as success. Empty: every 2xx. A redirect never counts |
| `private` | The name may lead to a private, local or reserved address |

`Request::check` tells whether a request is fit when the owner registers it. `Declined` says why
nothing was sent, and its text can be shown. An `Answer` has the status at most: headers and the
body are thrown away.

| `Answer` | Meaning |
| --- | --- |
| `Accepted` | The server took the request. Not that anything happened there |
| `Rejected` | Another status, also if the connection broke during the rest of the answer |
| `NotSent` | The key has not left this computer: no such name, no connection, or a certificate that is not valid |
| `Broken` | The connection broke later, so the server may have the key |
| `TimedOut` | The time was over, wherever that was and whatever the status. The server may have the key |

- The name is looked up once. If one of its addresses is not public and `private` is off, nothing
  is sent. The request goes only to the addresses that were checked.
- Redirects are not followed and nothing is repeated. The certificate is always checked, against
  the authorities that the `curl` of the system trusts.
- Proxies, `.curlrc` and variables of the environment are not read. A network that needs a proxy
  does not work. A VPN that answers with addresses from `198.18.0.0/15` needs `private`.

**What this computer sees.** The request is made by `/usr/bin/curl`, a separate process. Other
accounts can see that it runs, but neither the address nor the key: both go through a pipe. The key is in
the memory of the application and of `curl` for that time, and in no file. The DNS server learns
the name, and the network sees the name and the address of the server.

## Limits

- Command lines are visible to every account. Never put a secret into the arguments of a profile.
- Files of the owner outside the home directory that everyone may read are open to the agent too.
- A task that the agent leaves with `cron` may start after a session. It does not get through the
  door, because its audit session is not the open one. The next session ends it.
- A program under the account of the owner is not held back by any of this.

## Checks

`bash ../scripts/check.sh launcher` runs everywhere. `ci/walk` installs, measures and removes the
environment. It changes accounts, so only CI runs it.
