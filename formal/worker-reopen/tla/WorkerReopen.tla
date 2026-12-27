---------------------------- MODULE WorkerReopen ----------------------------
(* Opening a closed worker again against its automatic retirement.          *)
(* One finished worker: its saved session and the worktree Momo made for it.*)
(* The retirement removes the worktree (a yielding claim, one               *)
(* compare-and-swap before the archive hook or git) and then deletes the    *)
(* session with onlyIfClosed. Meanwhile anybody opens the session, here or  *)
(* from a paired computer, a person deletes either by hand, and the core    *)
(* may start again. One pool, on one thread: a step runs from one await to  *)
(* the next.                                                                *)
(*                                                                          *)
(* Constants: Opens and Kinds (who opens and how), and one switch per rule  *)
(* a counterexample asked for. All TRUE is the code. FALSE is the code      *)
(* before the rule:                                                         *)
(*   Final        a committed removal never asks again whether it may go on *)
(*   AskFirst     a local open marks the session before it reads anything   *)
(*   AskMissing   a native session's folder-missing refusal marks it        *)
(*   AskProbe     a device's folder question marks it, whatever the answer  *)
(*   OwnMarks     each open holds its own mark, others cannot take it away  *)
(*   KnowRemoved  an open knows the folders this core's removals deleted    *)
EXTENDS Naturals, FiniteSets, TLC

CONSTANTS Opens, Kinds, Final, AskFirst, AskMissing, AskProbe, OwnMarks, KnowRemoved

VARIABLES
    kind,       \* how each open comes: see KindNames
    own,        \* the session's folder is a worktree Momo made for it, else a folder no retirement touches
    hook,       \* whether the repository has an archive hook
    folder,     \* the worktree: "whole" | "part" (the hook took it apart) | "gone"
    session,    \* the saved session: "kept" | "gone" (deleted and tombstoned)
    fence,      \* the claim on the folder: "none" | "yielding" | "wanted" | "committed"
    removed,    \* this core's removal deleted the folder (Desktop.removed)
    mutating,   \* a deletion holds the session (MUTATIONS): "none" | "auto" | "person"
    mark,       \* the session stays asked for though no open runs (ASKED)
    asking,     \* opens that hold a mark of their own
    pc,         \* each open's step
    auto,       \* the retirement's step
    person,     \* the step of what a person does by hand
    refused,    \* ghost: an open somebody wanted was refused, and no tab held the session since
    lost,       \* ghost: whom the retirement's deletion passed over: "no" | "flying" | "refused"
    wavered,    \* ghost: a removal gave way after it had committed
    trouble     \* ghost: the hook or git failed, or the core ended, once the hook had begun

world == <<folder, session, fence, removed, mutating>>
marks == <<mark, asking>>
ghosts == <<refused, lost, wavered, trouble>>
vars == <<kind, own, hook, world, marks, pc, auto, person, ghosts>>

\* "stock": a local open of a session file (a click, a new window, an agent's message or reopen), "native": of a
\* Codex or Claude conversation, "peer": a paired computer's (it asks for the folder first), "back": a paired view that
\* returns by itself after its tab was closed here, "plain": a new tab in the folder, with no session.
KindNames == {"stock", "native", "peer", "back", "plain"}

Flying == {"read", "acquire", "admit", "waiting", "reserved", "held"}
Tabs == {o \in Opens : pc[o] \in {"reserved", "held", "open"}}
Registered == {o \in Opens : pc[o] \in {"held", "open"} /\ kind[o] # "plain"}
Wants(o) == kind[o] \in {"stock", "native", "peer"}
Asked == mark \/ asking # {}

TypeOK ==
    /\ kind \in [Opens -> KindNames] /\ own \in BOOLEAN /\ hook \in BOOLEAN
    /\ folder \in {"whole", "part", "gone"} /\ session \in {"kept", "gone"}
    /\ fence \in {"none", "yielding", "wanted", "committed"} /\ removed \in BOOLEAN
    /\ mutating \in {"none", "auto", "person"}
    /\ mark \in BOOLEAN /\ asking \subseteq Opens
    /\ pc \in [Opens -> Flying \cup {"idle", "net", "open", "refused", "closed"}]
    /\ auto \in {"rest", "judge", "checkout", "claim", "landing", "ask1", "swap1", "hook", "ask2", "swap2", "git",
                 "drop", "keep", "rejudge", "begin", "inspect", "spare", "erase"}
    /\ person \in {"rest", "close", "erase", "git", "drop"}
    /\ refused \in BOOLEAN /\ lost \in {"no", "flying", "refused"}
    /\ wavered \in BOOLEAN /\ trouble \in BOOLEAN

Init ==
    /\ kind \in [Opens -> Kinds] /\ own \in BOOLEAN /\ hook \in BOOLEAN
    /\ folder = "whole" /\ session = "kept" /\ fence = "none" /\ removed = FALSE /\ mutating = "none"
    /\ mark = FALSE /\ asking = {} /\ pc = [o \in Opens |-> "idle"] /\ auto = "rest" /\ person = "rest"
    /\ refused = FALSE /\ lost = "no" /\ wavered = FALSE /\ trouble = FALSE

Go(o, step) == pc' = [pc EXCEPT ![o] = step]

----------------------------------------------------------------------------
\* The marks. A tombstoned session takes none.

Mark(o) ==
    IF session = "gone" \/ kind[o] = "plain" THEN UNCHANGED marks
    ELSE IF OwnMarks THEN asking' = asking \cup {o} /\ UNCHANGED mark
    ELSE mark' = TRUE /\ UNCHANGED asking

\* The open ended without a tab: its mark stays with the session.
Leave(o) ==
    /\ asking' = asking \ {o}
    /\ mark' = (mark \/ o \in asking)

\* An answer without a tab. `marks` says what it leaves: only an open that holds a mark leaves one.
Refuse(o) ==
    /\ Go(o, "refused") /\ Leave(o)
    /\ refused' = (refused \/ (Wants(o) /\ session = "kept"))
    /\ UNCHANGED <<lost, wavered, trouble>>

----------------------------------------------------------------------------
\* An open.

\* @code native/momo/crates/core/src/ipc/tabs/opening.rs:125-147 opening, settle, spawn: a local open marks the session before anything is read; a refused or failed one leaves the mark
\* @code native/momo/crates/core/src/pool/desktop_control/callbacks.rs:753-758 spawn: an agent's message or reopen marks a closed session before the catalog is read
\* @code native/momo/crates/core/src/ipc/tabs/opening.rs:299-321 bot: a bot's link marks its chat before it reads who launches it
Hear(o) ==
    /\ pc[o] = "idle" /\ kind[o] \in {"stock", "native", "plain", "back"}
    /\ Go(o, "read")
    /\ IF AskFirst \/ kind[o] = "back" THEN Mark(o) ELSE UNCHANGED marks
    /\ UNCHANGED <<kind, own, hook, world, auto, person, ghosts>>

\* @code native/momo/crates/agentctl/src/sessions/ipc/peer.rs:261-284 sessions.folder marks a paired computer's request for a stock session before reading its folder
Probe(o) ==
    /\ pc[o] = "idle" /\ kind[o] = "peer"
    /\ LET missing == folder = "gone" \/ session = "gone" IN
       /\ Go(o, IF missing THEN "refused" ELSE "net")
       /\ mark' = (mark \/ (session = "kept" /\ (missing \/ AskProbe)))
       /\ refused' = (refused \/ session = "kept")
    /\ UNCHANGED <<kind, own, hook, world, asking, auto, person, lost, wavered, trouble>>

\* @code native/momo/crates/core/src/pool/peer.rs:758-771 open: the device's tab.open marks the session before its gate and header
TabOpen(o) ==
    /\ pc[o] = "net"
    /\ Go(o, "read") /\ Mark(o)
    /\ UNCHANGED <<kind, own, hook, world, auto, person, ghosts>>

\* The device went away between its two requests.
Vanish(o) ==
    /\ pc[o] = "net" /\ Go(o, "closed")
    /\ UNCHANGED <<kind, own, hook, world, marks, auto, person, ghosts>>

\* @code native/momo/crates/core/src/pool/peer.rs:772-781 open: a view that returned by itself leaves no mark of its own
ViewEnded(o) ==
    /\ pc[o] = "read" /\ kind[o] = "back"
    /\ Go(o, "refused")
    /\ asking' = asking \ {o}
    /\ mark' = (mark /\ OwnMarks)
    /\ UNCHANGED <<kind, own, hook, world, auto, person, ghosts>>

\* @code native/momo/crates/core/src/pool/desktop_control/callbacks.rs:852-882 spawn: an agent's reopen reads the catalog row and its folder; folderMissing opens nothing
\* @code native/momo/crates/core/src/ipc/tabs/opening.rs:234-282 open_tab: the folder is looked for on disk (a native handle's cwd, or the stock file's header); folder-missing opens nothing
ReadFolder(o) ==
    /\ pc[o] = "read" /\ kind[o] # "back"
    /\ IF folder = "gone" \/ (session = "gone" /\ kind[o] # "plain")
       THEN /\ Go(o, "refused")
            /\ asking' = asking \ {o}
            /\ mark' = (\/ mark
                        \/ o \in asking
                        \/ /\ session = "kept"
                           /\ (kind[o] = "stock" \/ (kind[o] = "native" /\ (AskMissing \/ AskFirst))))
            /\ refused' = (refused \/ (Wants(o) /\ session = "kept"))
            /\ UNCHANGED <<lost, wavered, trouble>>
       ELSE Go(o, "acquire") /\ UNCHANGED <<marks, ghosts>>
    /\ UNCHANGED <<kind, own, hook, world, auto, person>>

\* @code native/momo/crates/core/src/pool/windows.rs:850-883 try_acquire: marks the session (Opening::begin), and clears the mark once a tab holds it
Acquire(o) ==
    /\ pc[o] = "acquire"
    /\ IF kind[o] # "plain" /\ (session = "gone" \/ mutating # "none")
       THEN \* Marked, then refused as deleted or being changed.
            /\ Go(o, "refused")
            /\ asking' = asking \ {o}
            /\ mark' = (mark \/ session = "kept")
            /\ refused' = (refused \/ (Wants(o) /\ session = "kept"))
            /\ UNCHANGED <<lost, wavered, trouble>>
       ELSE Go(o, "admit") /\ Mark(o) /\ UNCHANGED ghosts
    /\ UNCHANGED <<kind, own, hook, world, auto, person>>

\* @code native/momo/crates/core/src/pool/windows.rs:743-821 acquire_slot checks the reservation, removal fence and session again before admission
\* @code native/momo/crates/core/src/pool/windows.rs:1022-1052 acquire_as reserves a local tab before the factory starts
\* @code native/momo/crates/core/src/pool/removing.rs:212-272 way: a yielding claim is wanted, a committed one refuses, and so does a folder a removal deleted
Admit(o) ==
    /\ pc[o] = "admit"
    /\ IF fence \in {"yielding", "wanted"}
       THEN Go(o, "waiting") /\ fence' = "wanted" /\ UNCHANGED <<marks, ghosts>>
       ELSE /\ UNCHANGED fence
            /\ IF kind[o] # "plain" /\ Registered # {}
               THEN \* A tab holds the session already: this open shows it.
                    /\ Go(o, "closed") /\ asking' = asking \ {o} /\ mark' = FALSE
                    /\ refused' = FALSE /\ UNCHANGED <<lost, wavered, trouble>>
               ELSE IF \/ fence = "committed"
                       \/ KnowRemoved /\ removed /\ folder = "gone"
                       \/ kind[o] # "plain" /\ (session = "gone" \/ mutating # "none")
               THEN Refuse(o)
               ELSE Go(o, "reserved") /\ UNCHANGED <<marks, ghosts>>
    /\ UNCHANGED <<kind, own, hook, folder, session, removed, mutating, auto, person>>

\* @code native/momo/crates/core/src/pool/removing.rs:255-261 way: waits until the claim is dropped (YIELD_WAIT), then the admission starts over
Released(o) ==
    /\ pc[o] = "waiting" /\ fence # "wanted"
    /\ Go(o, "admit")
    /\ UNCHANGED <<kind, own, hook, world, marks, auto, person, ghosts>>

\* YIELD_WAIT ran out. The removal still gives the folder up.
TimeOut(o) ==
    /\ pc[o] = "waiting" /\ Refuse(o)
    /\ UNCHANGED <<kind, own, hook, world, auto, person>>

\* @code native/momo/crates/core/src/pool/windows.rs:1228-1247 acquire_as checks the session for deletion or mutation before calling finish_acquire
\* @code native/momo/crates/core/src/pool/windows.rs:1314-1325 finish_acquire registers the session after the desktop answers acquired without yielding
Register(o) ==
    /\ pc[o] = "reserved"
    /\ IF kind[o] # "plain" /\ (session = "gone" \/ mutating # "none")
       THEN Refuse(o)   \* the reserved tab is taken back
       ELSE Go(o, "held") /\ UNCHANGED <<marks, ghosts>>
    /\ UNCHANGED <<kind, own, hook, world, auto, person>>

\* @code native/momo/crates/agentctl/src/sessions/deleted.rs:669-673 Opening::opened: a tab holds the session, so whoever was refused can have it; opens under way keep their own marks
Opened(o) ==
    /\ pc[o] = "held" /\ Go(o, "open")
    /\ IF kind[o] = "plain" THEN UNCHANGED <<marks, ghosts>>
       ELSE /\ asking' = asking \ {o} /\ mark' = FALSE
            /\ refused' = FALSE /\ UNCHANGED <<lost, wavered, trouble>>
    /\ UNCHANGED <<kind, own, hook, world, auto, person>>

\* The tab is closed again.
Close(o) ==
    /\ pc[o] = "open" /\ Go(o, "closed")
    /\ UNCHANGED <<kind, own, hook, world, marks, auto, person, ghosts>>

\* Somebody tries again.
Again(o) ==
    /\ pc[o] \in {"refused", "closed"} /\ Go(o, "idle")
    /\ UNCHANGED <<kind, own, hook, world, marks, auto, person, ghosts>>

----------------------------------------------------------------------------
\* The retirement: one pass over one finished worker.

Auto(step) == auto' = step
Others == UNCHANGED <<kind, own, hook, marks, pc, person>>

\* @code native/momo/crates/agentctl/src/agentctl/service/work/retire.rs:706-720 retire_stored_pass: finished, held by no tab, asked for by nobody
Candidate ==
    /\ auto = "rest" /\ session = "kept" /\ Registered = {} /\ ~Asked
    /\ Auto("judge") /\ Others /\ UNCHANGED <<world, ghosts>>

\* @code native/momo/crates/agentctl/src/agentctl/service/work/retire.rs:827-835 retire_stored: asked again once the transcript was read
Judge ==
    /\ auto = "judge" /\ Auto(IF Asked THEN "rest" ELSE "checkout")
    /\ Others /\ UNCHANGED <<world, ghosts>>

\* @code native/momo/crates/agentctl/src/agentctl/service/work/retire.rs:894-978 retire_stored_checkout: only a worktree Momo made, that no tab works in and nobody asks for
Checkout ==
    /\ auto = "checkout"
    /\ Auto(IF ~own \/ folder = "gone" THEN "rejudge" ELSE IF Tabs # {} \/ Asked THEN "rest" ELSE "claim")
    /\ Others /\ UNCHANGED <<world, ghosts>>

\* @code native/momo/crates/core/src/pool/desktop_gui/repository.rs:598-605 claim_beside takes the claim and tabs_in snapshots tab folders before yielding
\* @code native/momo/crates/core/src/pool/desktop_gui/repository.rs:553-557 tabs_in reads tab_folders before awaiting real_folders
Claim ==
    /\ auto = "claim"
    /\ IF fence # "none" \/ Tabs # {} \/ folder = "gone"
       THEN Auto("rest") /\ UNCHANGED fence
       ELSE Auto("landing") /\ fence' = "yielding"
    /\ Others /\ UNCHANGED <<folder, session, removed, mutating, ghosts>>

\* @code native/momo/crates/core/src/pool/desktop_gui/repository.rs:692-721 worker_worktree_on and last_word put every veto inside the claim shared by the archive hook and Git
\* @code native/momo/crates/core/src/pool/desktop_gui/repository.rs:766-776 remove_worker: only a clean, landed worktree, and the last word before an archive hook runs
Landing ==
    /\ auto = "landing"
    /\ \/ Auto(IF hook THEN "ask1" ELSE "ask2")
       \/ Auto("keep")   \* not landed or not clean
    /\ Others /\ UNCHANGED <<world, ghosts>>

GiveWay == Auto("keep") /\ wavered' = (wavered \/ fence = "committed") /\ UNCHANGED <<refused, lost, trouble>>

\* `go` reads the mark, then swaps. A folder is the hook's or git's from the swap on.
AskStep(at, swap, then) ==
    /\ auto = at
    /\ IF Final /\ fence = "committed" THEN Auto(then) /\ UNCHANGED ghosts
       ELSE IF Asked THEN GiveWay
       ELSE Auto(swap) /\ UNCHANGED ghosts
    /\ Others /\ UNCHANGED world

SwapStep(at, then) ==
    /\ auto = at
    /\ IF fence = "wanted" THEN GiveWay /\ UNCHANGED fence
       ELSE Auto(then) /\ fence' = "committed" /\ UNCHANGED ghosts
    /\ Others /\ UNCHANGED <<folder, session, removed, mutating>>

\* @code native/momo/crates/core/src/pool/removing.rs:172-174 Claim::commit: committed already is the answer, else whoever is asked for goes first
AskBeforeHook == AskStep("ask1", "swap1", "hook")
\* @code native/momo/crates/core/src/pool/removing.rs:175-177 Claim::commit: the compare-and-swap before the archive hook
SwapBeforeHook == SwapStep("swap1", "hook")
\* @code native/momo/crates/core/src/pool/removing.rs:172-174 Claim::commit: committed already is the answer, else whoever is asked for goes first
AskBeforeGit == AskStep("ask2", "swap2", "git")
\* @code native/momo/crates/core/src/pool/removing.rs:175-177 Claim::commit: the compare-and-swap before git, when no hook ran
SwapBeforeGit == SwapStep("swap2", "git")

\* @code native/momo/crates/core/src/pool/desktop_gui/repository.rs:777-782 remove_worker: the archive hook takes the worktree apart; a failed one keeps it
HookStarts ==
    /\ auto = "hook" /\ folder = "whole" /\ folder' = "part"
    /\ Others /\ UNCHANGED <<session, fence, removed, mutating, auto, ghosts>>

\* @code native/momo/crates/core/src/pool/desktop_gui/repository.rs:777-782 remove_worker: the archive hook takes the worktree apart; a failed one keeps it
HookEnds ==
    /\ auto = "hook" /\ folder = "part"
    /\ \/ Auto("ask2") /\ UNCHANGED ghosts
       \/ Auto("keep") /\ trouble' = TRUE /\ UNCHANGED <<refused, lost, wavered>>   \* the hook failed
    /\ Others /\ UNCHANGED world

\* @code native/momo/crates/core/src/pool/desktop_gui/repository.rs:786 remove_worker: git removes the worktree, or its own last check keeps it
GitRemoves ==
    /\ auto = "git" /\ Auto("drop") /\ folder' = "gone" /\ removed' = TRUE
    /\ Others /\ UNCHANGED <<session, fence, mutating, ghosts>>

\* Git's own last look refuses, or a check between the hook and git does.
GitKeeps ==
    /\ auto = "git" /\ Auto("keep")
    /\ trouble' = (trouble \/ folder = "part") /\ UNCHANGED <<refused, lost, wavered>>
    /\ Others /\ UNCHANGED world

\* @code native/momo/crates/core/src/pool/removing.rs:182-200 Claim::drop: lets the folder go, and remembers one it deleted
DropClaim ==
    /\ auto \in {"drop", "keep"} /\ Auto(IF auto = "drop" THEN "rejudge" ELSE "rest")
    /\ fence' = "none"
    /\ Others /\ UNCHANGED <<folder, session, removed, mutating, ghosts>>

\* @code native/momo/crates/agentctl/src/agentctl/service/work/retire.rs:836-850 retire_stored: asked again after the worktree, then whether a tab holds it
Rejudge ==
    /\ auto = "rejudge" /\ Auto(IF Asked \/ Registered # {} THEN "rest" ELSE "begin")
    /\ Others /\ UNCHANGED <<world, ghosts>>

\* @code native/momo/crates/agentctl/src/sessions/ipc/lifecycle.rs:465-476 remove: Mutation::begin, from here on opens of the session are refused
Begin ==
    /\ auto = "begin"
    /\ IF mutating # "none" \/ session = "gone" THEN Auto("rest") /\ UNCHANGED mutating
       ELSE Auto("inspect") /\ mutating' = "auto"
    /\ Others /\ UNCHANGED <<folder, session, fence, removed, ghosts>>

\* @code native/momo/crates/agentctl/src/sessions/ipc/lifecycle.rs:144-161 close: a deletion with onlyIfClosed stops when a tab holds the session
Inspect ==
    /\ auto = "inspect"
    /\ IF Registered # {} THEN Auto("rest") /\ mutating' = "none"
       ELSE Auto("spare") /\ UNCHANGED mutating
    /\ Others /\ UNCHANGED <<folder, session, fence, removed, ghosts>>

\* The deletion's last word. Who is passed over here is lost.
\* @code native/momo/crates/agentctl/src/sessions/ipc/lifecycle.rs:426-431 spared: the last word of a deletion nobody asked for, just before it deletes
Spare ==
    /\ auto = "spare"
    /\ IF Asked THEN Auto("rest") /\ mutating' = "none" /\ UNCHANGED ghosts
       ELSE /\ Auto("erase") /\ UNCHANGED mutating
            /\ lost' = (IF refused THEN "refused"
                        ELSE IF \E o \in Opens : Wants(o) /\ pc[o] \in Flying THEN "flying"
                        ELSE lost)
            /\ UNCHANGED <<refused, wavered, trouble>>
    /\ Others /\ UNCHANGED <<folder, session, fence, removed>>

\* @code native/momo/crates/agentctl/src/sessions/ipc/lifecycle.rs:548-590 remove: the file goes, then the tombstone; the claim on the session ends after both
Erase ==
    /\ auto = "erase" /\ Auto("rest") /\ session' = "gone" /\ mutating' = "none"
    /\ Others /\ UNCHANGED <<folder, fence, removed, ghosts>>

----------------------------------------------------------------------------
\* A person, by hand. Nothing here asks for the marks.

ByHand == UNCHANGED <<kind, own, hook, marks, auto, ghosts>>

\* @code native/momo/crates/agentctl/src/sessions/ipc/lifecycle.rs:465-476 remove: Mutation::begin, from here on opens of the session are refused
PersonDeletes ==
    /\ person = "rest" /\ session = "kept" /\ mutating = "none"
    /\ person' = "close" /\ mutating' = "person"
    /\ ByHand /\ UNCHANGED <<folder, session, fence, removed, pc>>

\* @code native/momo/crates/agentctl/src/sessions/ipc/lifecycle.rs:192-208 close: a deletion somebody asked for closes the tab first
PersonCloses ==
    /\ person = "close" /\ person' = "erase"
    /\ pc' = [o \in Opens |-> IF o \in Registered THEN "closed" ELSE pc[o]]
    /\ asking' = asking \ Registered /\ mark' = (mark \/ asking \cap Registered # {})
    /\ UNCHANGED <<kind, own, hook, world, auto, ghosts>>

\* @code native/momo/crates/agentctl/src/sessions/ipc/lifecycle.rs:548-590 remove: the file goes, then the tombstone; the claim on the session ends after both
PersonErases ==
    /\ person = "erase" /\ person' = "rest" /\ session' = "gone" /\ mutating' = "none"
    /\ ByHand /\ UNCHANGED <<folder, fence, removed, pc>>

\* @code native/momo/crates/core/src/pool/desktop_gui/repository.rs:563-566 claim_removal checks for running processes first
\* @code native/momo/crates/core/src/pool/desktop_gui/repository.rs:587-589 claim_removal uses claim_folder for a removal that never yields
PersonRemoves ==
    /\ person = "rest" /\ own /\ fence = "none" /\ Tabs = {} /\ folder # "gone"
    /\ person' = "git" /\ fence' = "committed"
    /\ ByHand /\ UNCHANGED <<folder, session, removed, mutating, pc>>

\* @code native/momo/crates/core/src/pool/desktop_gui/repository.rs:1220-1225 the page's removal: git removes the worktree under the claim, or refuses
PersonGit ==
    /\ person = "git" /\ person' = "drop"
    /\ \/ folder' = "gone" /\ removed' = TRUE
       \/ UNCHANGED <<folder, removed>>
    /\ ByHand /\ UNCHANGED <<session, fence, mutating, pc>>

\* @code native/momo/crates/core/src/pool/removing.rs:182-200 Claim::drop: lets the folder go, and remembers one it deleted
PersonDrops ==
    /\ person = "drop" /\ person' = "rest" /\ fence' = "none"
    /\ ByHand /\ UNCHANGED <<folder, session, removed, mutating, pc>>

----------------------------------------------------------------------------
\* The core ends and starts again: only the folder and the session are on disk.
Restart ==
    /\ fence' = "none" /\ removed' = FALSE /\ mutating' = "none"
    /\ mark' = FALSE /\ asking' = {}
    /\ pc' = [o \in Opens |-> "idle"] /\ auto' = "rest" /\ person' = "rest"
    /\ refused' = FALSE /\ trouble' = (trouble \/ folder = "part")
    /\ UNCHANGED <<kind, own, hook, folder, session, lost, wavered>>

OpenStep(o) ==
    \/ TabOpen(o) \/ ViewEnded(o) \/ ReadFolder(o) \/ Acquire(o) \/ Admit(o) \/ Released(o)
    \/ Register(o) \/ Opened(o)
AutoStep ==
    \/ Judge \/ Checkout \/ Claim \/ Landing \/ AskBeforeHook \/ SwapBeforeHook \/ AskBeforeGit \/ SwapBeforeGit
    \/ HookStarts \/ HookEnds \/ GitRemoves \/ GitKeeps \/ DropClaim \/ Rejudge \/ Begin \/ Inspect \/ Spare \/ Erase
PersonStep == PersonCloses \/ PersonErases \/ PersonGit \/ PersonDrops

Next ==
    \/ \E o \in Opens : \/ OpenStep(o) \/ Hear(o) \/ Probe(o) \/ Vanish(o)
                        \/ TimeOut(o) \/ Close(o) \/ Again(o)
    \/ AutoStep \/ Candidate
    \/ PersonStep \/ PersonDeletes \/ PersonRemoves
    \/ Restart

\* What has begun goes on: the pool polls its futures, and the hook and git end within their own time limits. Nobody
\* has to open, close, try again, delete or wait out YIELD_WAIT.
Marked ==
    /\ Init /\ [][Next]_vars
    /\ \A o \in Opens : WF_vars(OpenStep(o))
    /\ WF_vars(AutoStep) /\ WF_vars(PersonStep)

\* A plain tab carries no mark, so a retirement may claim the folder again while it asks once more. A kept one comes
\* back after 10 minutes (STORED_RECHECK_MS), never each time the tab asks. Opens of the session need none of this.
Spec ==
    /\ Marked
    /\ \A o \in Opens : /\ SF_vars(kind[o] = "plain" /\ fence = "none" /\ Released(o))
                          /\ SF_vars(kind[o] = "plain" /\ fence = "none" /\ Admit(o))

----------------------------------------------------------------------------
\* ==== FROZEN PROPERTIES (Properties.md) ====
\* P1 No tab works in a worktree a removal has committed to, or has deleted.
NeverOpenInARemoved ==
    /\ Tabs # {} => folder # "gone"
    /\ fence = "committed" => Tabs = {}
\* P2 An open that a removal gave way to keeps the folder: the removal lets go, it never commits after all.
GrantStands == [][fence = "wanted" => fence' \in {"wanted", "none"}]_vars
\* P3 The retirement never deletes a session whose open was refused, until a tab held it.
RefusedSurvives == lost # "refused"
\* P4 The retirement never deletes a session while somebody's open of it is under way.
FlyingSurvives == lost # "flying"
\* P5 No tab holds a session that is deleted.
HeldStays == Registered # {} => session = "kept"
\* P6 A removal that has committed (before its archive hook, or before git) never gives way to an open.
CommitIsFinal == ~wavered
\* P7 A tab opens in a worktree the hook took apart only after the hook or git failed, or the core ended.
NoTornReopen == (folder = "part" /\ Tabs # {}) => trouble
\* P8 Whatever has begun can go on.
NoDeadlock ==
    /\ \A o \in Opens : pc[o] \in Flying \ {"waiting"} => ENABLED OpenStep(o)
    /\ (\E o \in Opens : pc[o] = "waiting" /\ fence = "wanted") => auto # "rest"
    /\ auto # "rest" => ENABLED AutoStep
    /\ person # "rest" => ENABLED PersonStep
\* P9 Every open is answered.
Answered == \A o \in Opens : (pc[o] \in Flying) ~> (pc[o] \notin Flying)
\* P10 Every claim is let go.
LetGo == (fence # "none") ~> (fence = "none")
\* ==== END FROZEN PROPERTIES ====

\* The opens are alike (safety runs only: symmetry and liveness do not mix).
Alike == Permutations(Opens)

\* Sanity (must FAIL): each is a state the model must reach.
NeverRetired == ~(auto = "erase")
NeverTakenBack == ~(\E o \in Opens : pc[o] = "waiting" /\ auto = "keep")
NeverRefusedByACommit == ~(\E o \in Opens : pc[o] = "refused" /\ fence = "committed" /\ auto = "git")
NeverSpared == ~(auto = "spare" /\ Asked)
NeverTorn == ~(folder = "part" /\ Tabs # {})
=============================================================================
