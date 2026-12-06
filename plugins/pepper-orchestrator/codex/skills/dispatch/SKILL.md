---
name: dispatch
description: Dispatch a READY work package - checks dependencies, overlaps and locks, prints the start command
argument-hint: <WP id> [live]
disable-model-invocation: true
---

Read the [main Pepper Orchestrator skill](../pepper-orchestrator/SKILL.md) and follow its workflow for the current client. Select the `dispatch` mode and pass through the rest of the user request as its arguments. Resolve workflow references and scripts relative to the main skill.
