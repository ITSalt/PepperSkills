---
name: review
description: Review a module session's pull request - automatic findings, reviewer agent, verdict, report
argument-hint: <WP id> <PR URL> --ref <PR head sha> [--since <previous sha> --round <n>]
disable-model-invocation: true
---

Read the [main Pepper Orchestrator skill](../pepper-orchestrator/SKILL.md) and follow its workflow for the current client. Select the `review` mode and pass through the rest of the user request as its arguments. Resolve workflow references and scripts relative to the main skill.
