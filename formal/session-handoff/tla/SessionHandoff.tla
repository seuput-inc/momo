--------------------------- MODULE SessionHandoff ---------------------------
(* One transfer of a stored session from computer A to its paired computer B   *)
(* (`hand_off`). A records the transfer pending in its tombstone store   *)
(* before anything crosses (a pending tombstone blocks every revival), sends   *)
(* the parts, then the commit. B stages the parts, then commits under one lock *)
(* in steps: `committing` recorded, artifacts moved beside the target, the     *)
(* journal renamed into place, its own old tombstone cleared, `done`. Any      *)
(* failure makes A ask B to call the transfer off (`abort`): B answers `moved` *)
(* when it committed, otherwise records the id aborted before it answers and   *)
(* refuses every later part or commit of it. Only that answer gives the        *)
(* session back to A. A pending transfer is asked about again each time B's    *)
(* link comes up (`resume_handoffs`).                                          *)
(*                                                                             *)
(* Messages are sets: a request can be lost (link drop, crash), delayed (kept  *)
(* in toB across A giving up) and duplicated (a fault that leaves a request    *)
(* in toB after B handled it). A and B crash and restart at once: volatile    *)
(* state goes, the durable records and files stay. Every fault spends one of   *)
(* MaxFaults, so a behaviour ends with the link fair and no further faults.    *)
(*                                                                             *)
(* Constants pick the design: PendingDurable (A's pending tombstone is on disk *)
(* before the first part crosses), AbortRecords (B saves `aborted` before it   *)
(* answers it), FenceAborted (B refuses a part or commit of an aborted id),    *)
(* BLeftBefore (B holds a tombstone at the target path: the session once left  *)
(* B, now handed back), TimeoutKeepsLink (A's 2-minute request timeout fires   *)
(* while the link stays up), ClearOnResolve (resolving a committing transfer   *)
(* whose target is in place also clears B's own tombstone of it), RetryAbort   *)
(* (an abort that failed while the link stayed up asks again after a minute).  *)
(*                                                                             *)
(* Both computers change stored sessions one claim at a time (`Mutation`): the *)
(* hand-over, the question who owns it, a rename, a move to another project, a *)
(* deletion and B's commit of a target. MoveClaims (a move on A takes the      *)
(* claim and refuses a session with a tombstone), SettleFirst (B records a     *)
(* landed transfer done before its file moves away), ClaimTarget (B's commit   *)
(* takes the target's claim), AskWaits (a question due while the session is    *)
(* claimed waits for the claim instead of being dropped) and OldDelete (B's    *)
(* own earlier hand-over still removes its copy at the target).                *)
EXTENDS Naturals

CONSTANTS MaxFaults, PendingDurable, AbortRecords, FenceAborted, BLeftBefore, TimeoutKeepsLink,
          ClearOnResolve, RetryAbort, MoveClaims, SettleFirst, ClaimTarget, AskWaits, OldDelete

VARIABLES
    aState,      \* A's tombstone store for the session: "none" | "pending" | "moved" (to B) | "reclaimed" (entry gone) | "lost" (a pending entry that never reached disk, gone with a crash)
    aFile,       \* A's session file exists where the hand-over found it
    aElse,       \* A's session file is in another project, at a path no tombstone names
    aSaved,      \* A's pending entry is on disk
    aPc,         \* what A's handOffSession or reconcile awaits: "idle" | "put" | "commit" | "abort" | "finish" (removing its copy)
    aDead,       \* the link A's awaited request went out on is gone, and A has not read that yet
    aHeld,       \* something else on A (a rename) holds the session's claim
    aAsk,        \* B's link came up, or a failed question is due again
    link,        \* "up" | "down"
    toB,         \* requests B received or may still receive: subset of Requests
    toA,         \* answers on their way to A: subset of Answers
    bRec,        \* B's record of the id: "absent" | "staged" | "committing" | "done" | "aborted"
    bPc,         \* B's commit under its lock: "idle" | "rec" (committing saved) | "art" (temp written, artifacts moved) | "renamed" | "cleared"
    bJournal,    \* the staged journal under handoff-in/<id>
    bArt,        \* the artifacts folder beside the target
    bTarget,     \* the journal at its target path on B
    bTomb,       \* B's own tombstone at the target path
    bElse,       \* the landed journal was moved on to another project of B
    bOld,        \* B's copy from before it once handed the session away: "none" | "file" (its deletion runs, the journal is next) | "rest" (its companions are next) | "left" (the deletion ended with a restart)
    toldAborted, \* history: B answered `aborted` for the id
    faults

aVars == <<aState, aFile, aElse, aSaved, aPc, aDead, aHeld, aAsk>>
bVars == <<bRec, bPc, bJournal, bArt, bTarget, bTomb, bElse, bOld>>
vars == <<aState, aFile, aElse, aSaved, aPc, aDead, aHeld, aAsk, link, toB, toA, bRec, bPc, bJournal, bArt, bTarget, bTomb, bElse, bOld, toldAborted, faults>>

Requests == {"put", "commit", "abort"}
Answers == {<<"put", "ok">>, <<"put", "err">>, <<"commit", "landed">>, <<"commit", "err">>,
            <<"abort", "moved">>, <<"abort", "aborted">>}

\* A can run a writer on the session: a file of it is there and no tombstone blocks that path (deleted.rs `has`).
ARunnable == (aFile /\ aState \in {"none", "reclaimed", "lost"}) \/ aElse
\* B can run it: the journal is at its target and B's own tombstone does not block it, or in another project.
BRunnable == (bTarget /\ ~bTomb) \/ bElse

TypeOK ==
    /\ aState \in {"none", "pending", "moved", "reclaimed", "lost"}
    /\ aFile \in BOOLEAN /\ aElse \in BOOLEAN /\ aSaved \in BOOLEAN
    /\ aDead \in BOOLEAN /\ aHeld \in BOOLEAN /\ aAsk \in BOOLEAN
    /\ aPc \in {"idle", "put", "commit", "abort", "finish"}
    /\ link \in {"up", "down"}
    /\ toB \subseteq Requests
    /\ toA \subseteq Answers
    /\ bRec \in {"absent", "staged", "committing", "done", "aborted"}
    /\ bPc \in {"idle", "rec", "art", "renamed", "cleared"}
    /\ bJournal \in BOOLEAN /\ bArt \in BOOLEAN /\ bTarget \in BOOLEAN /\ bTomb \in BOOLEAN
    /\ bElse \in BOOLEAN /\ bOld \in {"none", "file", "rest", "left"}
    /\ toldAborted \in BOOLEAN
    /\ faults \in 0..MaxFaults

Init ==
    /\ aState = "none" /\ aFile = TRUE /\ aElse = FALSE /\ aSaved = FALSE
    /\ aPc = "idle" /\ aDead = FALSE /\ aHeld = FALSE /\ aAsk = FALSE
    /\ link = "up" /\ toB = {} /\ toA = {}
    /\ bRec = "absent" /\ bPc = "idle"
    /\ bJournal = FALSE /\ bArt = FALSE /\ bTarget = FALSE /\ bTomb = BLeftBefore
    /\ bElse = FALSE /\ bOld = IF OldDelete THEN "file" ELSE "none"
    /\ toldAborted = FALSE
    /\ faults = 0

\* ---- helpers ----------------------------------------------------------------
Waiting == aPc \in {"put", "commit", "abort"}
\* Nobody on A holds the session's claim. The hand-over and a question hold it from their first step to their last.
AFree == aPc = "idle" /\ ~aHeld
\* Nobody on B holds the target's claim: no commit of it runs, and no deletion of B's earlier copy.
BFree == bPc = "idle" /\ bOld \in {"none", "left"}
\* B's answer reaches the wire only while the link is up.
Answer(m) == toA' = IF link = "up" THEN toA \cup {m} ELSE toA
\* B takes a request; a duplicate (one fault) leaves it to be taken again.
Consume(m) ==
    \/ /\ toB' = toB \ {m}
       /\ faults' = faults
    \/ /\ faults < MaxFaults
       /\ toB' = toB
       /\ faults' = faults + 1
\* A's request failed: `hand_off` asks B who owns the session.
AskWhoOwns == toB' = toB \cup {"abort"} /\ aPc' = "abort" /\ UNCHANGED aState
\* A link drop fails A's request. A reads that in a step of its own (AFail), maybe after the link is back.
Drop == link' = "down" /\ toA' = {} /\ aDead' = (aDead \/ Waiting)
Unwound == IF bRec = "committing" THEN "staged" ELSE bRec
PutRefused == Answer(<<"put", "err">>) /\ UNCHANGED <<bRec, bJournal>>
CommitRefused == Answer(<<"commit", "err">>) /\ UNCHANGED <<bRec, bPc, bJournal, bArt, bOld>>
CommitLanded == Answer(<<"commit", "landed">>) /\ UNCHANGED <<bRec, bPc, bJournal, bArt, bOld>>
AbortMoved(rec) == bRec' = rec /\ Answer(<<"abort", "moved">>) /\ UNCHANGED <<bJournal, bArt, toldAborted>>
\* resolve finds the target in place: B forgets its own old tombstone of the path before recording done.
ResolveClears == bTomb' = IF ClearOnResolve THEN FALSE ELSE bTomb

\* ---- A ----------------------------------------------------------------------
\* @code native/momo/crates/agentctl/src/sessions/ipc/lifecycle.rs:1066-1069 the transfer recorded pending, then its parts cross
\* @code native/momo/crates/agentctl/src/sessions/deleted.rs:337-355 begin_handoff saved before anything crosses
ABegin ==
    /\ aState = "none" /\ aFile /\ AFree /\ link = "up"
    /\ aState' = "pending"
    /\ aSaved' = PendingDurable
    /\ toB' = toB \cup {"put"}
    /\ aPc' = "put"
    /\ UNCHANGED <<aFile, aElse, aDead, aHeld, aAsk, link, toA, bVars, toldAborted, faults>>

\* @code native/momo/crates/agentctl/src/sessions/ipc/lifecycle.rs:856-880 a part answered: the commit next; a refused part asks B who owns it
AGotPut(r) ==
    /\ aPc = "put" /\ ~aDead /\ <<"put", r>> \in toA
    /\ toA' = toA \ {<<"put", r>>}
    /\ IF r = "ok"
       THEN toB' = toB \cup {"commit"} /\ aPc' = "commit" /\ UNCHANGED aState
       ELSE AskWhoOwns
    /\ UNCHANGED <<aFile, aElse, aSaved, aDead, aHeld, aAsk, link, bVars, toldAborted, faults>>

\* @code native/momo/crates/agentctl/src/sessions/ipc/lifecycle.rs:873-879 the commit answered: landed settles the tombstone; an error asks B who owns it
\* @code native/momo/crates/agentctl/src/sessions/deleted.rs:360-384 settle_handoff names B's path
AGotCommit(r) ==
    /\ aPc = "commit" /\ ~aDead /\ <<"commit", r>> \in toA
    /\ toA' = toA \ {<<"commit", r>>}
    /\ IF r = "err" THEN AskWhoOwns
       ELSE aState' = "moved" /\ aPc' = "finish" /\ UNCHANGED toB
    /\ UNCHANGED <<aFile, aElse, aSaved, aDead, aHeld, aAsk, link, bVars, toldAborted, faults>>

\* @code native/momo/crates/agentctl/src/sessions/ipc/lifecycle.rs:909-914 B's answer to the abort: moved settles to B; only aborted gives the session back
\* @code native/momo/crates/agentctl/src/sessions/deleted.rs:360-384 settle_handoff: `to` kept, or the entry removed
AGotAbort(r) ==
    /\ aPc = "abort" /\ ~aDead /\ <<"abort", r>> \in toA
    /\ toA' = toA \ {<<"abort", r>>}
    /\ IF r = "moved"
       THEN aState' = "moved" /\ aPc' = "finish"
       ELSE aState' = "reclaimed" /\ aPc' = "idle"
    /\ UNCHANGED <<aFile, aElse, aSaved, aDead, aHeld, aAsk, link, toB, bVars, toldAborted, faults>>

\* @code native/momo/crates/agentctl/src/sessions/ipc/lifecycle.rs:882-895 finish: stock deletes A's copy after the tombstone names B's path
AFinish ==
    /\ aPc = "finish"
    /\ aFile' = FALSE /\ aPc' = "idle"
    /\ UNCHANGED <<aState, aElse, aSaved, aDead, aHeld, aAsk, link, toB, toA, bVars, toldAborted, faults>>

\* @code native/momo/crates/agentctl/src/sessions/ipc/lifecycle.rs:996-1024 ask: a pending transfer nobody holds asks B again; one being asked about keeps the notice
\* @code native/momo/crates/agentctl/src/sessions/ipc/lifecycle.rs:934-938 run each time B's link comes up
\* @code native/momo/crates/agentctl/src/sessions/deleted.rs:432-437 pending_for
AReconcile ==
    /\ aAsk /\ link = "up"
    /\ AskWaits => AFree
    /\ aAsk' = FALSE
    /\ IF aState = "pending" /\ AFree
       THEN toB' = toB \cup {"abort"} /\ aPc' = "abort"
       ELSE UNCHANGED <<toB, aPc>>
    /\ UNCHANGED <<aState, aFile, aElse, aSaved, aDead, aHeld, link, toA, bVars, toldAborted, faults>>

\* @code native/momo/crates/agentctl/src/sessions/ipc/lifecycle.rs:615 HANDOFF_TIMEOUT: a request B is slow to answer fails while the link stays up
\* @code native/momo/crates/agentctl/src/sessions/ipc/lifecycle.rs:971-983 a failed abort leaves the transfer pending; one that failed with the link up asks again after a minute
ATimeout ==
    /\ TimeoutKeepsLink /\ faults < MaxFaults /\ Waiting /\ ~aDead
    /\ faults' = faults + 1
    /\ aAsk' = IF aPc = "abort" THEN aAsk \/ RetryAbort ELSE aAsk
    /\ IF aPc = "abort"
       THEN aPc' = "idle" /\ UNCHANGED <<aState, toB>>
       ELSE AskWhoOwns
    /\ UNCHANGED <<aFile, aElse, aSaved, aDead, aHeld, link, toA, bVars, toldAborted>>

\* @code native/momo/crates/agentctl/src/sessions/ipc/lifecycle.rs:899-930 the request of a dropped link failed (remote_offline, which schedules no retry): pending until a link comes up
\* @code native/momo/crates/agentctl/src/sessions/ipc/lifecycle.rs:1071-1075 a failed part or commit asks B who owns it: over the new link when one is up by now
AFail ==
    /\ Waiting /\ aDead
    /\ aDead' = FALSE
    /\ IF aPc # "abort" /\ link = "up"
       THEN AskWhoOwns
       ELSE aPc' = "idle" /\ UNCHANGED <<aState, toB>>
    /\ UNCHANGED <<aFile, aElse, aSaved, aHeld, aAsk, link, toA, bVars, toldAborted, faults>>

\* @code native/momo/crates/agentctl/src/sessions/ipc.rs:922-954 ipc_sessions_move takes the claim before checking the owner and passes it to move_file
\* @code native/momo/crates/agentctl/src/sessions/ipc.rs:822-904 move_file holds the claim through the tombstone check and the move
AMove ==
    /\ aFile
    /\ MoveClaims => (AFree /\ aState \in {"none", "reclaimed", "lost"})
    /\ aFile' = FALSE /\ aElse' = TRUE
    /\ UNCHANGED <<aState, aSaved, aPc, aDead, aHeld, aAsk, link, toB, toA, bVars, toldAborted, faults>>

\* @code native/momo/crates/agentctl/src/sessions/ipc/lifecycle.rs:290-331 rename claims the session, a pending one too, and lets go when the title is written
AHold ==
    /\ AFree /\ faults < MaxFaults
    /\ faults' = faults + 1
    /\ aHeld' = TRUE
    /\ UNCHANGED <<aState, aFile, aElse, aSaved, aPc, aDead, aAsk, link, toB, toA, bVars, toldAborted>>

ARelease ==
    /\ aHeld
    /\ aHeld' = FALSE
    /\ UNCHANGED <<aState, aFile, aElse, aSaved, aPc, aDead, aAsk, link, toB, toA, bVars, toldAborted, faults>>

\* ---- B ----------------------------------------------------------------------
\* @code native/momo/crates/agentctl/src/sessions/ipc/lifecycle.rs:760-778 receive: sessions.handoff.put
\* @code native/momo/crates/remote/src/remote/handoff.rs:213-270 put: aborted refused, the first part records `staged`, a part after the commit answers as received
BPut ==
    /\ bPc = "idle" /\ "put" \in toB
    /\ Consume("put")
    /\ CASE bRec = "aborted" /\ FenceAborted -> PutRefused
         [] bRec \in {"committing", "done"} -> (Answer(<<"put", "ok">>) /\ UNCHANGED <<bRec, bJournal>>)
         [] OTHER -> (/\ bRec' = IF bRec = "absent" THEN "staged" ELSE bRec
                      /\ bJournal' = TRUE
                      /\ Answer(<<"put", "ok">>))
    /\ UNCHANGED <<aVars, link, bPc, bArt, bTarget, bTomb, bElse, bOld, toldAborted>>

\* @code native/momo/crates/agentctl/src/sessions/ipc/lifecycle.rs:779-820 receive: the target claimed, the transfer checked, a copy handed away earlier removed, then commit
\* @code native/momo/crates/remote/src/remote/handoff.rs:456-544 commit under the lock: aborted refused, done answers landed, committing resolved first, then `committing` saved
\* @code native/momo/crates/remote/src/remote/handoff.rs:399-420 resolve: a target in place clears B's tombstone of it and is done, else unwound to staged
BCommit ==
    /\ bPc = "idle" /\ "commit" \in toB
    /\ Consume("commit")
    /\ CASE ClaimTarget /\ ~BFree -> CommitRefused
         [] bRec = "absent" -> CommitRefused
         [] bRec = "aborted" /\ FenceAborted -> CommitRefused
         [] bRec = "done" -> CommitLanded
         [] bRec = "committing" /\ bTarget ->
                (bRec' = "done" /\ Answer(<<"commit", "landed">>) /\ UNCHANGED <<bPc, bJournal, bArt, bOld>>)
         [] OTHER ->
                \* a copy an earlier hand-over left is removed first; one whose deletion still runs is in the way
                (IF bJournal /\ ~bTarget /\ bOld # "file"
                 THEN /\ bRec' = "committing" /\ bPc' = "rec" /\ bArt' = FALSE
                      /\ bOld' = IF bOld = "left" THEN "none" ELSE bOld
                      /\ UNCHANGED <<toA, bJournal>>
                 ELSE /\ bRec' = Unwound /\ bArt' = FALSE
                      /\ Answer(<<"commit", "err">>)
                      /\ UNCHANGED <<bPc, bJournal, bOld>>)
    /\ IF bRec = "committing" /\ bTarget /\ (ClaimTarget => BFree) THEN ResolveClears ELSE UNCHANGED bTomb
    /\ UNCHANGED <<aVars, link, bTarget, bElse, toldAborted>>

\* @code native/momo/crates/remote/src/remote/handoff.rs:545-550 temp journal written, artifacts moved beside the target
BMove ==
    /\ bPc = "rec"
    /\ bPc' = "art" /\ bArt' = TRUE
    /\ UNCHANGED <<aVars, link, toB, toA, bRec, bJournal, bTarget, bTomb, bElse, bOld, toldAborted, faults>>

\* @code native/momo/crates/remote/src/remote/handoff.rs:552-552 the journal renamed into place last
BRename ==
    /\ bPc = "art"
    /\ bPc' = "renamed" /\ bTarget' = TRUE
    /\ UNCHANGED <<aVars, link, toB, toA, bRec, bJournal, bArt, bTomb, bElse, bOld, toldAborted, faults>>

\* @code native/momo/crates/remote/src/remote/handoff.rs:554-558 a landing step failed: resolved (unwound to staged), the commit answers an error
BLandFail ==
    /\ bPc \in {"rec", "art"} /\ faults < MaxFaults
    /\ faults' = faults + 1
    /\ bPc' = "idle" /\ bArt' = FALSE /\ bRec' = "staged"
    /\ Answer(<<"commit", "err">>)
    /\ UNCHANGED <<aVars, link, toB, bJournal, bTarget, bTomb, bElse, bOld, toldAborted>>

\* @code native/momo/crates/remote/src/remote/handoff.rs:103-107 B forgets its own tombstone at the target
\* @code native/momo/crates/agentctl/src/sessions/deleted.rs:821-824 clear
BClear ==
    /\ bPc = "renamed"
    /\ bPc' = "cleared" /\ bTomb' = FALSE
    /\ UNCHANGED <<aVars, link, toB, toA, bRec, bJournal, bArt, bTarget, bElse, bOld, toldAborted, faults>>

\* @code native/momo/crates/remote/src/remote/handoff.rs:559-561 `done` saved (a failed save leaves `committing`), staging removed, landed answered
BDone ==
    /\ bPc = "cleared"
    /\ bPc' = "idle"
    /\ \E saved \in BOOLEAN : bRec' = IF saved THEN "done" ELSE bRec
    /\ bJournal' = FALSE
    /\ Answer(<<"commit", "landed">>)
    /\ UNCHANGED <<aVars, link, toB, bArt, bTarget, bTomb, bElse, bOld, toldAborted, faults>>

\* @code native/momo/crates/agentctl/src/sessions/ipc/lifecycle.rs:821 receive: sessions.handoff.abort
\* @code native/momo/crates/remote/src/remote/handoff.rs:564-600 abort: done or a committing whose target is a file (resolve) answers moved; anything else is saved aborted before the answer
BAbort ==
    /\ bPc = "idle" /\ "abort" \in toB
    /\ Consume("abort")
    /\ CASE bRec = "done" -> AbortMoved(bRec)
         [] bRec = "committing" /\ bTarget -> AbortMoved("done")
         [] bRec = "aborted" ->
                (Answer(<<"abort", "aborted">>) /\ toldAborted' = TRUE /\ UNCHANGED <<bRec, bJournal, bArt>>)
         [] OTHER ->
                \* the staging removal is best effort (`let _ = fs::remove_dir_all`)
                (/\ bRec' = IF AbortRecords THEN "aborted" ELSE Unwound
                 /\ bArt' = FALSE
                 /\ \E removed \in BOOLEAN : bJournal' = IF removed THEN FALSE ELSE bJournal
                 /\ Answer(<<"abort", "aborted">>)
                 /\ toldAborted' = TRUE)
    /\ IF bRec = "committing" /\ bTarget THEN ResolveClears ELSE UNCHANGED bTomb
    /\ UNCHANGED <<aVars, link, bPc, bTarget, bElse, bOld>>

\* @code native/momo/crates/agentctl/src/sessions/ipc.rs:841-851 B's own person moves the landed session on: a landed transfer is recorded done first, or the move is refused
\* @code native/momo/crates/remote/src/remote/handoff.rs:426-449 recover: every transfer whose journal is in place becomes done, B's tombstone of it forgotten
BMoveAway ==
    /\ BFree /\ bTarget /\ ~bTomb
    /\ bTarget' = FALSE /\ bArt' = FALSE /\ bElse' = TRUE
    /\ bRec' = IF SettleFirst /\ bRec = "committing" THEN "done" ELSE bRec
    /\ UNCHANGED <<aVars, link, toB, toA, bPc, bJournal, bTomb, bOld, toldAborted, faults>>

\* @code native/momo/crates/agentctl/src/sessions/ipc/lifecycle.rs:882-895 B's earlier hand-over removes the copy it left: stock deletes the journal, then its companions, by path
BOldUnlink ==
    /\ bOld = "file"
    /\ bOld' = "rest"
    /\ UNCHANGED <<aVars, link, toB, toA, bRec, bPc, bJournal, bArt, bTarget, bTomb, bElse, toldAborted, faults>>

\* @code native/momo/crates/agentctl/src/sessions/ipc/lifecycle.rs:882-895 the companions go last, whoever they belong to by then
BOldRest ==
    /\ bOld = "rest"
    /\ bOld' = "none" /\ bArt' = FALSE
    /\ UNCHANGED <<aVars, link, toB, toA, bRec, bPc, bJournal, bTarget, bTomb, bElse, toldAborted, faults>>

\* ---- environment --------------------------------------------------------------
\* @code native/momo/crates/agentctl/src/sessions/ipc/lifecycle.rs:899-930 a request on a dropped link fails, the abort too (remote_offline: no retry): pending
LinkDrop ==
    /\ link = "up" /\ faults < MaxFaults
    /\ faults' = faults + 1
    /\ Drop
    /\ \E kept \in SUBSET toB : toB' = kept
    /\ UNCHANGED <<aState, aFile, aElse, aSaved, aPc, aHeld, aAsk, bVars, toldAborted>>

\* @code native/momo/crates/core/src/hub/desktop/sessions.rs:311-324 B's link comes up: resume_handoffs is due
LinkUp ==
    /\ link = "down"
    /\ link' = "up" /\ aAsk' = TRUE
    /\ UNCHANGED <<aState, aFile, aElse, aSaved, aPc, aDead, aHeld, toB, toA, bVars, toldAborted, faults>>

\* @code native/momo/crates/agentctl/src/sessions/deleted.rs:190-245 A restarts: the store is read back from disk; the running hand-over is gone
ACrash ==
    /\ faults < MaxFaults
    /\ faults' = faults + 1
    /\ link' = "down" /\ toA' = {} /\ aPc' = "idle" /\ aAsk' = FALSE
    /\ aDead' = FALSE /\ aHeld' = FALSE
    /\ \E kept \in SUBSET toB : toB' = kept
    /\ aState' = IF aState = "pending" /\ ~aSaved THEN "lost" ELSE aState
    /\ UNCHANGED <<aFile, aElse, aSaved, bVars, toldAborted>>

\* @code native/momo/crates/remote/src/remote/handoff.rs:74-87 B restarts: the record is read back; a commit stops between its steps
BCrash ==
    /\ faults < MaxFaults
    /\ faults' = faults + 1
    /\ Drop
    /\ toB' = {}
    /\ bPc' = "idle"
    /\ bOld' = CASE bOld = "file" -> "left" [] bOld = "rest" -> "none" [] OTHER -> bOld
    \* the start settles what landed before any tab opens; its save may fail, and the next step that asks resolves it
    /\ \E settled \in BOOLEAN :
          IF settled /\ bRec = "committing" /\ bTarget
          THEN bRec' = "done" /\ ResolveClears
          ELSE UNCHANGED <<bRec, bTomb>>
    /\ UNCHANGED <<aState, aFile, aElse, aSaved, aPc, aHeld, aAsk, bJournal, bArt, bTarget, bElse, toldAborted>>

Step ==
    \/ ABegin \/ AFinish \/ AReconcile \/ ATimeout \/ AFail \/ AMove \/ AHold \/ ARelease
    \/ \E r \in {"ok", "err"} : AGotPut(r)
    \/ \E r \in {"landed", "err"} : AGotCommit(r)
    \/ \E r \in {"moved", "aborted"} : AGotAbort(r)
    \/ BPut \/ BCommit \/ BMove \/ BRename \/ BLandFail \/ BClear \/ BDone \/ BAbort
    \/ BMoveAway \/ BOldUnlink \/ BOldRest
    \/ LinkDrop \/ LinkUp \/ ACrash \/ BCrash

Next == Step \/ UNCHANGED vars

\* The link is fair and both computers keep running: every handler and the reconcile on link up eventually runs.
Fairness ==
    /\ WF_vars(LinkUp) /\ WF_vars(AReconcile) /\ WF_vars(AFinish)
    /\ WF_vars(AFail) /\ WF_vars(ARelease) /\ WF_vars(BOldUnlink) /\ WF_vars(BOldRest)
    /\ \A r \in {"ok", "err"} : WF_vars(AGotPut(r))
    /\ \A r \in {"landed", "err"} : WF_vars(AGotCommit(r))
    /\ \A r \in {"moved", "aborted"} : WF_vars(AGotAbort(r))
    /\ WF_vars(BPut) /\ WF_vars(BCommit) /\ WF_vars(BAbort)
    /\ WF_vars(BMove) /\ WF_vars(BRename) /\ WF_vars(BClear) /\ WF_vars(BDone)

SafetySpec == Init /\ [][Next]_vars
Spec == SafetySpec /\ Fairness

----------------------------------------------------------------------------
\* ==== FROZEN PROPERTIES (Properties.md) ====
\* P1 At no time can both computers run the session.
AtMostOneRunnable == ~(ARunnable /\ BRunnable)
\* P2 No commit of the id lands after B answered it aborted.
NoCommitAfterAbort == toldAborted => ~(bTarget \/ bElse)
\* P3 Once the link stays up and both computers stay up, exactly one of them can run the session, for good.
ExactlyOneRunnable == <>[](ARunnable # BRunnable)
\* P4 A landed session keeps its companions: nothing that removes an older copy at its path takes them.
LandedWhole == (bTarget /\ bPc = "idle") => bArt
\* ==== END FROZEN PROPERTIES ====

\* Sanity (must FAIL): both ends of a transfer are reachable.
NeverMoved == aState # "moved"
NeverReclaimed == aState # "reclaimed"
\* Sanity (must FAIL): each computer can move the session it owns on to another project.
NeverMovedOn == ~(bElse /\ aState = "moved")
NeverElsewhere == ~aElse
=============================================================================
