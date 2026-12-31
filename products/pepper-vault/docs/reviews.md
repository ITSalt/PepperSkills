# Pepper Vault review registry

**No human specialist has reviewed the code or the architecture of Pepper Vault.**
Reviews are done by AI models. A review listed here is not a security audit and
does not guarantee that the product is safe. Pepper Vault is a working preview.
Do not store real secrets in it yet.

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

- A separate model reviews the pull request and writes a report. All reviews up
  to #93 ran at `high` reasoning effort, and so did the reviews by Astra after
  that. For the other reviews since #94 the effort is not confirmed here.
- A round is one pass of the review model. Fixes may lead to further rounds.
- The program coordinator is also a model (Claude Opus), not a person. It
  decides on merging from the review report.
- The coordinator sometimes checks a small follow-up change itself. Such a check
  is listed in its own column and is not counted as a separate review.

Models:

| Short name | Model | Provider |
|---|---|---|
| Sonnet | `claude-sonnet-5-6` | Anthropic |
| Opus | `claude-opus-5-6` | Anthropic |
| Fable | `claude-fable-5-2` | Anthropic |
| Astra | `gpt-6.3-astra`, run through Codex | OpenAI |

## Registry

Last updated: 31 December 2026, before the first release. It lists every merged
pull request of the product from #83 to #135.

### #83 to #93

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

### #94 to #135

A number after a model is its count of rounds. The last column is the last word
of the first reviewer. Follow-up checks by the coordinator are not recorded in
this table.

| Pull request | What | Author model | First review, rounds | Second review, rounds | Last word of the first reviewer |
|---|---|---|---|---|---|
| [#94](https://github.com/ITSalt/PepperSkills/pull/94) | Checks of the access boundaries and the evidence format | Opus | Astra 3 | None | Changes needed |
| [#95](https://github.com/ITSalt/PepperSkills/pull/95) | Receiver: stable tests and recovery by the owner | Astra | Opus 2 | None | Accept |
| [#96](https://github.com/ITSalt/PepperSkills/pull/96) | KDBX adapter: a library chosen by trials | Astra | Opus 2 | None | Accept |
| [#97](https://github.com/ITSalt/PepperSkills/pull/97) | Review by models: the rule and this registry | Sonnet | Astra 1 | None | Accept |
| [#98](https://github.com/ITSalt/PepperSkills/pull/98) | Isolation stand: safety of personal data and completeness of checks | Opus | Astra 1, then Sonnet 1 | None | Accept |
| [#99](https://github.com/ITSalt/PepperSkills/pull/99) | Hostile input and parsing limits | Astra | Opus 2 | None | Accept |
| [#100](https://github.com/ITSalt/PepperSkills/pull/100) | Boundary between agent and Vault on macOS | Opus | Astra 4 | None | Changes needed |
| [#101](https://github.com/ITSalt/PepperSkills/pull/101) | Boundary between agent and Vault on Windows | Opus | Astra 4 | None | Changes needed |
| [#102](https://github.com/ITSalt/PepperSkills/pull/102) | Search for crashes of the database library on damaged files | Opus | Astra 2 | None | Accept |
| [#103](https://github.com/ITSalt/PepperSkills/pull/103) | Durable file replacement and the local registry | Opus | Astra stopped by the provider filter; Sonnet 1 | None | Accept |
| [#104](https://github.com/ITSalt/PepperSkills/pull/104) | Rights of the core and the executors on macOS and Windows | Fable | Astra 3 | None | Changes needed |
| [#105](https://github.com/ITSalt/PepperSkills/pull/105) | The save chain from end to end | Fable | Astra stopped by the provider filter; Opus 2 | None | Accept |
| [#106](https://github.com/ITSalt/PepperSkills/pull/106) | Short shared checks for pull requests that change only Vault | Opus | Astra 2 | None | Accept |
| [#107](https://github.com/ITSalt/PepperSkills/pull/107) | Parallel full run of the shared checks | Opus | Astra 4 | None | Changes needed |
| [#108](https://github.com/ITSalt/PepperSkills/pull/108) | Exchange with KeePassXC in both directions | Opus | Astra 3 | None | Changes needed |
| [#109](https://github.com/ITSalt/PepperSkills/pull/109) | Product scaffold for M1: Rust workspace, codec and store contract, CI | Opus | Astra 3 | None | Accept |
| [#110](https://github.com/ITSalt/PepperSkills/pull/110) | CI inventory: foreign command, taken name, path with a space | Sonnet | Astra 3 | None | Changes needed |
| [#111](https://github.com/ITSalt/PepperSkills/pull/111) | Isolation stands: proof of the own object everywhere and missing network measurements | Fable | Astra 4 | None | Changes needed |
| [#112](https://github.com/ITSalt/PepperSkills/pull/112) | Store: file replacement, accepted revisions, copies and conflicts | Opus | Astra 7 | Sonnet 5 | Accept |
| [#113](https://github.com/ITSalt/PepperSkills/pull/113) | KDBX codec: open, read and compare with an independent reader | Fable | Astra 4 | Opus 4 | Accept |
| [#115](https://github.com/ITSalt/PepperSkills/pull/115) | Application: first working build for Mac and Windows | Opus | Astra 4 | None | Accept |
| [#116](https://github.com/ITSalt/PepperSkills/pull/116) | KDBX codec: edit, write and check what was written | Fable | Astra 3 | Opus 3 | Accept |
| [#117](https://github.com/ITSalt/PepperSkills/pull/117) | Application: lock on sleep and return to an earlier version | Opus | Astra 2 | None | Accept |
| [#118](https://github.com/ITSalt/PepperSkills/pull/118) | KDBX codec: groups, moving entries and return from the bin | Fable | Astra 1 | Opus 1 | Accept |
| [#119](https://github.com/ITSalt/PepperSkills/pull/119) | TXT and dotenv parsed into drafts | Opus | Astra 3 | Sonnet 3 | Accept |
| [#120](https://github.com/ITSalt/PepperSkills/pull/120) | Application: groups, moving and the bin | Opus | Astra 2 | None | Accept |
| [#121](https://github.com/ITSalt/PepperSkills/pull/121) | Application: import of TXT and dotenv | Opus | Astra 3 | Sonnet 3 | Accept |
| [#122](https://github.com/ITSalt/PepperSkills/pull/122) | Application: choice by field after changes in two places | Opus | Astra 3 | Sonnet 3 | Changes needed |
| [#123](https://github.com/ITSalt/PepperSkills/pull/123) | macOS: environment of the agent, channel and start of a check | Opus | Astra 3 | Sonnet 1 | Accept |
| [#124](https://github.com/ITSalt/PepperSkills/pull/124) | Agent requests: rules, confirmation, journal, CLI and MCP | Opus | Astra 2 | Sonnet 2 | Accept |
| [#125](https://github.com/ITSalt/PepperSkills/pull/125) | Agent on a server: channel through the SSH of the owner | Opus | Astra 1 | Sonnet 1 | Accept |
| [#126](https://github.com/ITSalt/PepperSkills/pull/126) | Update of the program by a button | Opus | Astra 3 | Sonnet 3 | Changes needed |
| [#127](https://github.com/ITSalt/PepperSkills/pull/127) | Store: change of the phrase and a checked backup | Opus | Astra 3 | Sonnet 3 | Accept |
| [#128](https://github.com/ITSalt/PepperSkills/pull/128) | API call with a key: the executor | Opus | Astra 1 | Sonnet 1 | Accept |
| [#129](https://github.com/ITSalt/PepperSkills/pull/129) | Confirmation window for agent actions | Opus | Astra 3 | Sonnet 3 | Changes needed |
| [#130](https://github.com/ITSalt/PepperSkills/pull/130) | Connection to a server: clear refusals | Opus | Astra 1 | Sonnet 1 | Accept |
| [#131](https://github.com/ITSalt/PepperSkills/pull/131) | Core checks on Mac: what hangs | Opus | Astra 2 | None | Accept |
| [#132](https://github.com/ITSalt/PepperSkills/pull/132) | Backup and change of the phrase in the application | Opus | Astra 3 | Sonnet 2 | Changes needed |
| [#133](https://github.com/ITSalt/PepperSkills/pull/133) | API call on request of an agent | Opus | Astra 2 | Sonnet 2 | Accept |
| [#134](https://github.com/ITSalt/PepperSkills/pull/134) | Settings receiver for a real server | Opus | Astra 2 | Sonnet 2 | Accept |
| [#135](https://github.com/ITSalt/PepperSkills/pull/135) | Delivery of settings on request of an agent | Opus | Astra 2 | Sonnet 2 | Accept |

In #112 the second review began with the third round. In #132 only Astra saw the
third round.

### What to know about these reviews

- **Merged although the first reviewer still asked for changes:** #94, #100,
  #101, #104, #107, #108, #110, #111, #122, #126, #129 and #132. The remaining
  findings were postponed by a decision of the coordinator, which is a model, or
  of the owner. They are not listed here.
- **A reviewer was stopped twice.** In #103 and #105 a filter of the provider
  stopped Astra before it gave a result. Another model reviewed the work
  instead: Sonnet in #103 and Opus in #105. Both are from the same provider as
  the author model.
- Where the second review says "None", there was no separate second review.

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
