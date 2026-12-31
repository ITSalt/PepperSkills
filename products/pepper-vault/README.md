# Pepper Vault

**A working preview. It is too early for real passwords.** Use synthetic data only.

Pepper Vault is a standalone native application under development. See the
[design specification](../../docs/pepper-vault/README.md) (in Russian) and
[security policy](../../SECURITY.md#pepper-vault).

## What works

- **The window for macOS (Apple silicon) and Windows 11 (x64).** It creates, opens and edits an
  encrypted KDBX 4 database: entries, groups, search and the recycle bin. It imports TXT and
  `.env` files, returns to earlier versions, makes and checks backups, changes the phrase,
  lets the owner choose after changes in two places, and updates itself by a button.
- **Actions of an agent on a server, from the window on macOS.** The agent asks and the owner
  allows each request. An action runs a program on the Mac, sends one GET to an API with a key,
  or replaces one file with settings on a Linux server. The agent learns how it ended and gets no
  value from Vault. For trials with invented values and a test server only.

## What is missing

- Actions of an agent on Windows. For an agent on the same Mac there is only
  its [separate environment](./launcher/README.md), switched off until the owner has tried it.
- The integration with Pepper Orchestrator and a plugin for agents.
- Signatures of Apple and Microsoft: both systems warn at the first start.
- An application for phones. The file is meant for other programs that read KDBX 4.
- A security audit and a review by a human specialist.

## Layout

| Directory | Content |
| --- | --- |
| [core](./core/README.md) | The libraries in Rust: the KDBX codec, the store that replaces the file and keeps versions, the import, and the requests of agents |
| [desktop](./desktop/README.md) | The window for macOS and Windows, with the instructions for trying it |
| [launcher](./launcher/README.md) | Starts the program of an action and calls an API, on the computer of the owner |
| [receiver](./receiver/README.md) | Replaces one file with settings on a server of the owner, after the owner has allowed it |
| `prototypes` | Trials of single questions. Not product code |
| `scripts` | Checks shared by all of them. Run `bash scripts/check.sh` with `core`, `desktop`, `launcher` or `receiver` |
| `docs` | [Format of the checks and evidence](./docs/evidence-format.md) and the review registry |

## Review status

Changes to Pepper Vault are reviewed by AI models. **No human specialist has
reviewed the code or the architecture.** Model review is not a security audit and
does not guarantee that Pepper Vault is safe. Before you install or try it, read
the [review registry](./docs/reviews.md).

Licensed under the [GNU General Public License version 3 (GPL-3.0-only)](./LICENSE).
