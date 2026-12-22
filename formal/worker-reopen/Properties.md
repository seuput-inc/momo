# Frozen properties: opening a retired worker again

Defined in `tla/WorkerReopen.tla` between the `FROZEN PROPERTIES` banners. Do not weaken or drop one without the user's explicit OK. A change is reported as a model change.

| Name | Statement | Source |
|---|---|---|
| `NeverOpenInARemoved` | No tab holds a worktree a removal has committed to, or has deleted. | `.momo/rules/panels-sidebar.md` "Removal and opening a tab exclude each other per folder". |
| `GrantStands` | An open that a removal gave way to keeps the folder: the removal lets go and never commits after all. | `.momo/rules/control-tools.md` "Opening a worker again beats its retirement": "an open waits for it to let go and gets the worktree". |
| `RefusedSurvives` | The retirement never deletes a session whose open was refused, until a tab held it. | Same rule: "also after a refusal or a missing folder, until a tab holds it". |
| `FlyingSurvives` | The retirement never deletes a session while somebody's open of it is under way. | Same rule: "marks a local session from the start of its open". |
| `HeldStays` | No tab holds a session that is deleted. | `AGENTS.md` "Close the holding tab first"; "A deleted session never comes back". |
| `CommitIsFinal` | A removal that has committed never gives way to an open. | Same rule: "one compare-and-swap ... commits the removal. Later opens are refused as by any other removal." |
| `NoTornReopen` | A tab is in a worktree the archive hook took apart only if the hook or git failed, or the core ended. | Same rule: the swap comes "before the archive hook". |
| `NoDeadlock` | Whatever has begun can go on: every open, the retirement, a person's removal or deletion. | The task (22 Dec 2026). |
| `Answered` | Every open ends in a tab or an answer. | The task: "`Waited` terminates". |
| `LetGo` | Every claim is let go. | `Claim`'s `Drop`. |
| `TypeOK` | Shape of the variables. Waived in the mutation set. | model |

Sanity (must FAIL, in `matrix.json`), so the properties above are not vacuous: `NeverRetired`, `NeverTakenBack`, `NeverRefusedByACommit`, `NeverSpared`, `NeverTorn`.
