# Frozen properties: session-handoff

Frozen at: the commit that adds this model (26 Nov 2026). Any change to a definition below, to the fault bound or to the fairness of `Spec` is a **model change**: say so in the report, with the old and the new text and the evidence. Never make one to turn a failing check green.

**Model change of 23 Dec 2026 (#988).** Every definition kept its meaning or got stronger; none was weakened, and no state constraint was added.

- `ARunnable` and `BRunnable` also count a copy in another project (`aElse`, `bElse`), which the old model could not express.
- `NoCommitAfterAbort` was `toldAborted => ~bTarget`; it now also forbids the landed copy that moved on.
- `LandedWhole` is new.
- `Drop` no longer reads A's failed request in the same step: `AFail` does. The old merge hid F27.
- `Fairness` gained the new steps that end by themselves (`AFail`, `ARelease`, `BOldUnlink`, `BOldRest`). `AMove`, `AHold` and `BMoveAway` have none.

The definitions are the lines between the `\* FROZEN PROPERTIES` and `\* END FROZEN PROPERTIES` banners of `tla/SessionHandoff.tla`.

`ARunnable == (aFile /\ aState \in {"none", "reclaimed", "lost"}) \/ aElse`: A's file exists and no tombstone blocks it (`deleted.rs` `has`, asked by pool acquire, layout restore and turn resume), or it is in another project, where no tombstone names it. `BRunnable == (bTarget /\ ~bTomb) \/ bElse`: the same for B.

## AtMostOneRunnable

- Kind: invariant
- Statement: `AtMostOneRunnable == ~(ARunnable /\ BRunnable)`
- Meaning: at no time can both computers run the session.
- Source: the reviewer's request; `.momo/rules/remote-devices.md` › "Handing a session to a paired computer" ("Invariant: at most one computer can run the session during an outage").
- Level: protocol
- Config: `MC.cfg`, `MC_large.cfg`, `MC_live.cfg`, `MC_back.cfg`, `MC_timeout.cfg`; must fail in `MC_bug_abort_unrecorded.cfg`, `MC_bug_volatile_pending.cfg`, `MC_bug_move_unclaimed.cfg` and `MC_bug_move_unsettled.cfg` (F11)
- Result: holds in all five; violated in all four (`formal.yml` run 51249628926 on 7aab9df32; 13 of 13 mutations detected)

## NoCommitAfterAbort

- Kind: invariant
- Statement: `NoCommitAfterAbort == toldAborted => ~(bTarget \/ bElse)`
- Meaning: once B has answered `aborted` for the id, no commit of it lands. `toldAborted` is set when B produces that answer, even if the link then loses it.
- Source: `native/momo/crates/remote/src/remote/handoff.rs` module doc ("a commit that was still on its way can never land after the sender took the session back") and `abort` ("no part or commit of this id may land after that").
- Level: protocol
- Config: `MC.cfg`, `MC_large.cfg`, `MC_live.cfg`, `MC_back.cfg`, `MC_timeout.cfg`; must fail in `MC_bug_no_fence.cfg`
- Result: holds in all five; violated in `MC_bug_no_fence.cfg` (`formal.yml` run 51249628926 on 7aab9df32; 13 of 13 mutations detected)

## ExactlyOneRunnable

- Kind: liveness
- Statement: `ExactlyOneRunnable == <>[](ARunnable # BRunnable)`
- Meaning: once faults stop (at most `MaxFaults`), with the link fair (weak fairness on link-up, the question, every handler, A's answers and failures, and the end of whatever else holds the session), exactly one computer can run the session, for good.
- Source: `.momo/rules/remote-devices.md` › "Handing a session to a paired computer" ("exactly one after it"); the reviewer's request.
- Level: protocol
- Config: `MC_live.cfg`, `MC_back.cfg` (F1 fixed), `MC_timeout.cfg` (F2 fixed); must fail in `MC_bug_back_noclear.cfg`, `MC_bug_timeout_noretry.cfg` and `MC_bug_ask_dropped.cfg` (F27; the code before each fix)
- Result: holds in all three; violated in all three (`formal.yml` run 51249628926 on 7aab9df32; 13 of 13 mutations detected)

## LandedWhole

- Kind: invariant
- Statement: `LandedWhole == (bTarget /\ bPc = "idle") => bArt`
- Meaning: a landed session has its companions (the artifacts folder beside it); the deletion of an older copy at that path never takes them.
- Source: `.momo/rules/remote-devices.md` › "Handing a session to a paired computer" ("What moves": the journal and every file of its artifacts folder).
- Level: protocol
- Config: `MC.cfg`, `MC_large.cfg`, `MC_live.cfg`, `MC_back.cfg`, `MC_timeout.cfg`; must fail in `MC_bug_old_delete.cfg` (F12)
- Result: holds in all five; violated in `MC_bug_old_delete.cfg` (`formal.yml` run 51249628926 on 7aab9df32; 13 of 13 mutations detected)

Sanity (must be violated): `NeverMoved`, `NeverReclaimed`, `NeverMovedOn`, `NeverElsewhere`.
