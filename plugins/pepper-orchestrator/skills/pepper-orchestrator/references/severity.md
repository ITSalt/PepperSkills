# Rating of review findings (0.23.0)

The one scale for every reviewer: subagent, Codex role, external CLI, coordinator. Rate each finding
by three independent values. The reviewer rates; the code decides what is fixed now
([review](modes/review.md)). Do not raise a rating to get a finding fixed.

## Impact (`severity`)

What the user or the business gets when the finding happens. Do not mix in how often it happens.
Take the first level from the top whose condition is true.

| Level | Condition | Examples |
|---|---|---|
| `critical` | The main result of the package cannot be reached and there is no workaround, or the damage cannot be undone: data lost or corrupted, wrong money, access or data given to the wrong person, the system down | a payment is charged twice; a migration drops filled rows; any user opens another user's order |
| `high` | The main scenario or an acceptance criterion gives a wrong result, the workaround is not obvious or costly, but the damage can be undone | the order total ignores the discount in the list but is right in the card; the export fails for every file above 1 MB |
| `medium` | A secondary scenario suffers, or the result is reached by a simple workaround | the filter resets after a page reload; an error text does not say which field is wrong |
| `low` | The result does not change: text, look, style, maintainability, a desirable test, a theoretical risk without a scenario | a duplicated helper; a missing test of a branch that works; an inexact comment |

- An acceptance criterion that is not met is at least `high`.
- A finding without a concrete scenario (input or state, then the wrong result) is `low`.
- The class (`regression`, `acceptance`, `money`, `access`, `security`, `data`, `scope`, `ui`, `quality`) is a
  label. It does not set the level by itself: a `money` finding about a rounding hint is `low`.
- Between two levels take the lower one, unless the damage cannot be undone.

## Likelihood (`likelihood`)

The share of real runs of the affected scenario in which the finding happens.

| Level | Share | Typical sign |
|---|---|---|
| `very_high` | 50% and more | the ordinary path with ordinary data |
| `high` | 10-50% | a common variant: a second role, an empty list, a repeated click |
| `medium` | 1-10% | an uncommon but expected state: a timeout, a parallel edit |
| `low` | below 1% | several rare conditions must meet |

Rate how often the *wrong result* happens, not how often the code runs. A finding without an effect while the
program runs (duplicate code, a missing test, a comment, a naming or design wish) has the class `quality` and the
likelihood `low`, however often its line is executed; the policy treats every `quality` finding so. A wrong text or
look that the user sees is `ui`, with its real likelihood.

State the basis (`basis`), always:

- `logs: <source, period, numbers>` when the brief carries facts from logs or a database. Such facts win
  over reasoning. The coordinator collects them; a reviewer has no access to them.
- `reasoning: <which conditions must meet, how often each occurs>` otherwise.

Without numbers, count the conditions: none beyond ordinary use is `very_high`, one common condition is
`high`, one uncommon condition is `medium`, two or more independent uncommon conditions are `low`.

## Origin (`origin`)

- `pr`: this pull request introduced it or made it worse, or the package promised it and did not do it.
- `base`: it behaves the same on the base commit.
- `unrelated`: it lies outside the package goal and paths.

Only `pr` findings can cause a revision. `base` and `unrelated` findings go to the backlog; `critical` and
`high` ones among them are also shown to the owner. Do not search for them: record the ones you meet.

## Finding format

The report ends with one block. An empty list is written as `[]`.

~~~text
```json findings
[
  {
    "id": "F-1",
    "title": "Repeated submit creates a second order",
    "file": "src/orders/create.ts:42",
    "scenario": "The user double-clicks Pay on a slow connection; two orders and two charges appear",
    "severity": "critical",
    "likelihood": "medium",
    "basis": "reasoning: needs a response slower than a second click, one uncommon condition",
    "origin": "pr",
    "class": "money",
    "criterion": "AC-2"
  }
]
```
~~~

- `criterion` is the acceptance criterion the finding breaks, or `null`.
- In round 2 and later every finding that was sent for a fix comes back under its old `id` with
  `"status": "fixed"`, `"open"` or `"withdrawn"`; new findings take new ids and no status.
- One defect is one finding. Do not split it by file and do not repeat it in other words.
