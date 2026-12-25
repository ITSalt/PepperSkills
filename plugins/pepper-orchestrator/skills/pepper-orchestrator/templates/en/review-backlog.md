# {{PROGRAM_TITLE}} — review backlog

Review findings that are not fixed in the package that caused or met them. `orch.py review-finish` adds rows,
`orch.py findings` lists and changes them, `orch.py findings wave RB-1,RB-2 --module <id>` makes a fix package.
Ratings: impact critical | high | medium | low, likelihood very_high | high | medium | low. Origin: pr (caused by
the package), base (older), unrelated. Open critical and high rows of origin pr block production (gate P3).

<!-- orch:findings -->
| ID | Source | Finding | Impact | Likelihood | Origin | Status | Fix WP | Note |
|----|--------|---------|--------|------------|--------|--------|--------|------|
