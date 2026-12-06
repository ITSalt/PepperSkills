---
name: verify
description: Verify a package on the stand or in production by facts - deploy run, served version, verify commands, live scenario
argument-hint: <WP id> --env test|prod [--sha <sha>]
disable-model-invocation: true
---

Read the [main Pepper Orchestrator skill](../pepper-orchestrator/SKILL.md) and follow its workflow for the current client. Select the `verify` mode and pass through the rest of the user request as its arguments. Resolve workflow references and scripts relative to the main skill.
