# Security Policy

PepperSkills includes plugins, documentation, the [Go audit gateway](./services/ru-audit-gateway/)
and the [Pepper Vault](./products/pepper-vault/README.md) native product in development.
In-scope issues include the following.

- Vulnerabilities in plugins, services or native products.
- A reference, example, or commit accidentally containing secrets, credentials,
  internal URLs, or private data.
- A broken or malicious external link in a published skill (e.g. a citation
  pointing to a hijacked domain).
- A repository-infrastructure issue (workflow misconfiguration, exposed token,
  insecure GitHub Actions setup, etc.).

Out of scope:

- The fact that a skill changes model output statistics — that is the library's
  documented purpose.
- Disagreements about a skill's effectiveness on a particular model.
- Model-side safety concerns: report those to the relevant model provider
  (Anthropic, OpenAI) using their disclosure channels.

## Reporting a vulnerability

**Please do not open a public GitHub issue.** Instead, use one of:

1. **GitHub Private Vulnerability Reporting** (preferred):
   <https://github.com/ITSalt/PepperSkills/security/advisories/new>
2. **Email**: `mnikitin@itsalt.ru`

Include the affected file path, a description of the issue, and (if relevant)
steps to reproduce. The following targets apply to plugins and other in-scope issues,
with the [Vault exception](#pepper-vault) below.

We aim to acknowledge reports within 5 business days and
to publish a fix or documented mitigation within 30 days of confirmation.

## Supported versions

### Plugins and other releases outside Vault

Releases are tagged on `main` using SemVer (`vX.Y.Z`). Only the latest tagged
release and the current `main` branch receive security fixes.

### Pepper Vault

Report Vault vulnerabilities privately to the same maintainer through the
[channels above](#reporting-a-vulnerability) at any stage.

- **Prototypes** are for synthetic data only. Never store real secrets in them.
- **Early use** may begin only after [the M1 personal vault milestone](./docs/pepper-vault/07-acceptance.ru.md)
  is complete and data integrity
  and recovery checks have passed. Only the owner and trusted testers may then
  store real passwords in unsigned early builds. They must keep a backup and
  accept the risk of data loss or exposure.
- **Support begins with Vault 1.0.** Before then, no response or fix deadlines
  apply to Vault. From 1.0, the same acknowledgment and fix or mitigation targets
  as for plugins apply to Vault.
