# Pepper Vault review registry

**No human specialist has reviewed the code or the architecture of Pepper Vault.**
Reviews are done by AI models. A review listed here is not a security audit and
does not guarantee that the product is safe. Do not store real secrets in the
prototype.

## Review rule

No people are brought in to review. Every change is reviewed by a model other than
the author model. Trusted core changes from M1 onward, and the 1.0 release, get
two separate reviews by different models, at least one of them not from the
provider of the author model. The A16 review is done by a model with a clean
context. Unresolved critical and high risks block the release. No human specialist
review has taken place and none is planned.

M0, M1, M4 and A16 are stages and a test of the
[acceptance plan](../../../docs/pepper-vault/07-acceptance.ru.md) (in Russian).
The owner approves the exit from M0 and does the manual checks on devices. Those
are tests, not code review.

## How a review runs

- A separate model reviews the pull request and writes a report. All reviews
  listed below ran at `high` reasoning effort.
- A round is one pass of the review model. Fixes may lead to further rounds.
- The program coordinator is also a model (Claude Opus). It decides on merging
  from the review report.
- The coordinator sometimes checks a small follow-up change itself. Such a check
  is listed in its own column and is not counted as a separate review.

Models:

| Short name | Model | Provider |
|---|---|---|
| Sonnet | `claude-sonnet-5-6` | Anthropic |
| Opus | `claude-opus-5-6` | Anthropic |
| Astra | `gpt-6.3-astra`, run through Codex | OpenAI |

## Registry

Last updated: 28 December 2026, during M0.

| Pull request | What | Author model | Review model | Rounds | Coordinator follow-up check (Opus) |
|---|---|---|---|---|---|
| [#83](https://github.com/ITSalt/PepperSkills/pull/83) | Specification added to `main` | Sonnet | Astra | 1 | Yes; only the pull request text had changed |
| [#84](https://github.com/ITSalt/PepperSkills/pull/84) | Specification 0.2 | Astra | Opus | 1 | Two short checks |
| [#85](https://github.com/ITSalt/PepperSkills/pull/85) | Repository rules and license | Astra | Opus | 1 | None |
| [#86](https://github.com/ITSalt/PepperSkills/pull/86) | Prototype scaffold and CI | Astra | Opus | 1 | One check of five files |
| [#88](https://github.com/ITSalt/PepperSkills/pull/88) | Receiver: protocol | Astra | Opus | 1 | None |
| [#90](https://github.com/ITSalt/PepperSkills/pull/90) | Completeness of checks | Astra | Opus | 2 | None |
| [#91](https://github.com/ITSalt/PepperSkills/pull/91) | Receiver: managed file | Astra | Opus | 3 | None |
| [#92](https://github.com/ITSalt/PepperSkills/pull/92) | Receiver: access through sshd | Astra | Opus | 1 | None |
| [#87](https://github.com/ITSalt/PepperSkills/pull/87) | Reference databases | Astra | Opus | 3 | None |
| [#93](https://github.com/ITSalt/PepperSkills/pull/93) | Shared CI checks | Sonnet | Astra | 1 | None |

The original specification text and the
[critique record](../../../docs/pepper-vault/08-review.ru.md) (in Russian) were
created before this program. Which models wrote and checked them was not recorded.
Pull request #83 added that text to `main`; its author model above does not mean
that the model wrote the specification.

## What these reviews do not prove

- That the code has no defects or vulnerabilities. A model can miss an error, and
  different models can miss the same one.
- That a human expert would agree with the design or the findings.
- That the product works on real devices and operating systems. This needs the
  tests in the acceptance plan.
- Anything about changes that are not listed here.

Review reports are not published in this repository, so you cannot check their
contents from here.

## Keeping the registry

The registry is extended at the exit from each stage and before the release. It
records merged pull requests, so recent changes may not be listed yet. An unknown
fact is recorded as unknown.
