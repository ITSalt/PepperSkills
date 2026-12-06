---
name: resume
description: Resume an orchestrator program - read state files, reconcile with reality, do the next step
argument-hint: "[program]"
disable-model-invocation: true
---

Read the [main Pepper Orchestrator skill](../pepper-orchestrator/SKILL.md) and follow its workflow for the current client. Select the `resume` mode and pass through the rest of the user request as its arguments. Resolve workflow references and scripts relative to the main skill.
