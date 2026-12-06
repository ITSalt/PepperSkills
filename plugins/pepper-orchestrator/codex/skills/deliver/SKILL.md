---
name: deliver
description: Trusted delivery of an accepted package - gates by facts, merge, stand, verification (only when the owner handed it over)
argument-hint: <WP id> | --check <WP id>
disable-model-invocation: true
---

Read the [main Pepper Orchestrator skill](../pepper-orchestrator/SKILL.md) and follow its workflow for the current client. Select the `deliver` mode and pass through the rest of the user request as its arguments. Resolve workflow references and scripts relative to the main skill.
