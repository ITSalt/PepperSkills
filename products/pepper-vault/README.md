# Pepper Vault

**Prototype. Do not store real secrets in Pepper Vault.** Use synthetic data only.

Pepper Vault is a standalone native application under development. See the
[design specification](../../docs/pepper-vault/README.md) (in Russian) and
[security policy](../../SECURITY.md#pepper-vault).

## Layout

| Directory | Content |
| --- | --- |
| [core](./core/README.md) | The product code in Rust, started with the contract between codec and store. It does not read or write a database file yet |
| [desktop](./desktop/README.md) | The window for macOS and Windows, a preview for invented data only |
| `prototypes` | Trials of single questions. Not product code |
| `scripts` | Checks shared by all of them. Run `bash scripts/check.sh core` for the core and `bash scripts/check.sh desktop` for the window |
| `docs` | [Format of the checks and evidence](./docs/evidence-format.md) and the review registry |

## Review status

Changes to Pepper Vault are reviewed by AI models. **No human specialist has
reviewed the code or the architecture.** Model review is not a security audit and
does not guarantee that Pepper Vault is safe. Before you install or try it, read
the [review registry](./docs/reviews.md).

Licensed under the [GNU General Public License version 3 (GPL-3.0-only)](./LICENSE).
