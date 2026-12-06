---
name: owner
description: Show the owner queue as ready commands, or verify and close an item the owner reports done
argument-hint: "[R-n|P-n and the owner's report]"
disable-model-invocation: true
---

Read the [main Pepper Orchestrator skill](../pepper-orchestrator/SKILL.md) and follow its workflow for the current client. Select the `owner` mode and pass through the rest of the user request as its arguments. Resolve workflow references and scripts relative to the main skill.
