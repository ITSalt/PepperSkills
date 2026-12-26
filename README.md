# PepperSkills

Publisher: **Никитин Максим Геннадиевич**. [Privacy policy](PRIVACY.md) · [Русская версия](PRIVACY.ru.md).

A library of portable skills and Agent Plugins. Plugins use client installation;
standalone skills can be linked from a repository clone.

## Skills

| Skill | Description | Folder |
|-------|-------------|--------|
| [`pepper-creative-mode`](./plugins/pepper-creative-mode/) | Distribution-faithful sampling and diverse generation via self-seeded randomness. | [`plugins/pepper-creative-mode/`](./plugins/pepper-creative-mode/) |
| [`pepper-orchestrator`](./plugins/pepper-orchestrator/) | Single-orchestrator method with Claude Code and Codex CLI adapters: work packages, prepared worktrees, atomic IDs, paired project instructions, verified file-based state and opt-in autonomous dispatch to live sessions. **Preview 0.23.0**. | [Release](https://github.com/ITSalt/PepperSkills/releases/tag/pepper-orchestrator-v0.23.0) |
| [`pepper-prompt-engineer`](./plugins/pepper-prompt-engineer/) | CRAFT+ prompt engineer: turns task descriptions into production-ready, target-model-specific prompts. | [`plugins/pepper-prompt-engineer/`](./plugins/pepper-prompt-engineer/) |
| [`pepper-ru-web-compliance`](./plugins/pepper-ru-web-compliance/) | Audits a website against Russian legal requirements: a note for the lawyer and a remediation plan for a developer agent. | [`plugins/pepper-ru-web-compliance/`](./plugins/pepper-ru-web-compliance/) |

## Releases

| Product | Version |
| --- | --- |
| `pepper-creative-mode` | [2.0.1](https://github.com/ITSalt/PepperSkills/releases/tag/pepper-creative-mode-v2.0.1) |
| `pepper-prompt-engineer` | [2.5.1](https://github.com/ITSalt/PepperSkills/releases/tag/pepper-prompt-engineer-v2.5.1) |
| `pepper-ru-web-compliance` | [2.4.0](https://github.com/ITSalt/PepperSkills/releases/tag/pepper-ru-web-compliance-v2.4.0) |

Each release contains a skill ZIP, a plugin ZIP, and SHA256SUMS. Compliance 2.4.0 was exercised in Claude Cowork; other client surfaces require their own acceptance.

See the [feedback release record](./docs/releases/2026-09-26-feedback.md) and the [previous transition release](./docs/releases/2026-09-26-transition.md).

## Install

See the [installation guide](./docs/installation-and-updates.md) for supported
clients, marketplace setup, shared skill directories, and chat prompts.

| Surface | Distribution |
| --- | --- |
| Codex, Claude Code | Plugin marketplace or standalone skill directory |
| Claude Chat and Cowork | Skill ZIP; Compliance 2.4.0 verified in Cowork |
| Cursor | Cursor marketplace or supported local plugin directory |
| Chat APIs and other prompt fields | Generated chat adapter |

The Russian [repository migration report](./docs/history/repository-structure-2026-09-26.ru.md)
documents the staged cleanup.

## Transition paths

| Old path | Canonical path |
| --- | --- |
| `<name>/anthropic/` | `plugins/<name>/skills/<name>/` |
| `<name>/openai/` | `plugins/<name>/adapters/chat/` |
| `pepper-prompt-engineer/chat-prompt.md` | `plugins/pepper-prompt-engineer/adapters/chat/chat-prompt.md` |
| `pepper-prompt-engineer/chat-prompt.template.md` | `plugins/pepper-prompt-engineer/adapters/chat/chat-prompt.template.md` |
| `<name>/anthropic/INSTALL.md` | `docs/installation-and-updates.md`, `docs/installation-and-updates.ru.md` |

`pepper-ru-web-compliance/pepper-ru-web-compliance.skill` was refreshed to 2.4.0
on 2026-09-29 and matches that version's standalone ZIP. Other `.skill` files
remain frozen builds from commit `4128fe6`. For subsequent updates, use versioned
ZIPs in `dist/<name>/<version>/` or the matching release assets. Before releasing,
run `python3 scripts/sync-compat-archives.py --write` after building ZIPs; CI checks
that the supported `.skill` download matches the current ZIP.

## Layout

Every plugin is a self-contained folder:

```
plugins/<plugin-name>/
├── plugin.json
├── skills/<plugin-name>/SKILL.md
├── adapters/chat/
├── README.md
├── README.ru.md
└── CHANGELOG.md
```

## Language versions

- English — this file
- Русский — [`README.ru.md`](./README.ru.md)

## Contributing

See [`CONTRIBUTING.md`](./CONTRIBUTING.md). Security issues: [`SECURITY.md`](./SECURITY.md).
Conduct: [`CODE_OF_CONDUCT.md`](./CODE_OF_CONDUCT.md).

## License

[MIT](./LICENSE) © ITSalt.
The [Pepper Vault product](./products/pepper-vault/) is licensed under [GPL-3.0-only](./products/pepper-vault/LICENSE).
