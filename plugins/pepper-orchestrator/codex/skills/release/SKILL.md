---
name: release
description: Production release by a release sheet - gates P1-P7 by facts, promote, prod deploy, verification (when the orchestrator holds the prod level, see delivery show)
argument-hint: --plan | --check [<sheet>] | --apply [<sheet>]
disable-model-invocation: true
---

Read the [main Pepper Orchestrator skill](../pepper-orchestrator/SKILL.md) and follow its workflow for the current client. Select the `release` mode and pass through the rest of the user request as its arguments. Resolve workflow references and scripts relative to the main skill.
