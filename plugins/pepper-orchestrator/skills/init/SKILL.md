---
name: init
description: Create an orchestrator workspace and orch.yaml for a multi-repository program
argument-hint: <program> [title and modules]
disable-model-invocation: true
---

Read the [main Pepper Orchestrator skill](../pepper-orchestrator/SKILL.md) and follow its workflow for the current client. Select the `init` mode and pass through the rest of the user request as its arguments. Resolve workflow references and scripts relative to the main skill.
