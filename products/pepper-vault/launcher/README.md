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

`run` compares the SHA-256 of the program, refuses one that others may replace, passes the values
in variables or as standard input, and leaves everything else of the environment out. Seatbelt
closes the network, other programs and all files besides the program. The limit is 60 seconds.
Output is thrown away. A program needs to be a single file: scripts and libraries of its own are
refused by Seatbelt or before the start.

## Limits

- Command lines are visible to every account. Never put a secret into the arguments of a profile.
- Files of the owner outside the home directory that everyone may read are open to the agent too.
- A task that the agent leaves with `cron` may start after a session. It does not get through the
  door, because its audit session is not the open one. The next session ends it.
- A program under the account of the owner is not held back by any of this.

## Checks

`bash ../scripts/check.sh launcher` runs everywhere. `ci/walk` installs, measures and removes the
environment. It changes accounts, so only CI runs it.
