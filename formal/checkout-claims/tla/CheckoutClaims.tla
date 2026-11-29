---------------------------- MODULE CheckoutClaims ----------------------------
(***************************************************************************)
(* Shared-checkout claims: which session owns a file it changed and nobody *)
(* committed. One file F, one owning session A (its main agent and a       *)
(* subagent share A's ledger), one peer B that only reads what main tells  *)
(* it, and main's coordinator, whose pass is four steps split by awaits.   *)
(*                                                                         *)
(* A's ledger (resources/gui-bridge/modes/checkout-claims.ts ClaimBook) is *)
(* the state machine: a call's hook claims F with a fresh stamp, its      *)
(* result settles it, an agent's run end settles that agent's calls, a     *)
(* retire main sends drops a claim git no longer lists, a restart restores *)
(* the journal under a new instance: the newest whole set and the deltas  *)
(* after it. Main (src/main/checkout-peers.ts) reads A's status, asks git, *)
(* judges, retires and tells B.                                            *)
(***************************************************************************)
EXTENDS Naturals, Sequences, FiniteSets, TLC

CONSTANTS
    Owners,       \* A's agents: the main agent and a subagent
    MaxCalls,     \* tool calls A's agents make in a behaviour
    MaxSeq,       \* bound on the ledger's stamp counter
    MaxRestarts,  \* omp restarts of A (update, relaunch)
    MaxWorld,     \* commits and B's own writes of F
    FullEvery     \* deltas the journal writes before a whole set is due (`CLAIMS_FULL_EVERY`)

\* A file tool or a shell write claims F; a commit (`git commit -- F`) claims nothing and makes F clean when it succeeds.
Kinds == {"file", "shell", "commit"}
NoCall == [id |-> 0, owner |-> "none", kind |-> "file", st |-> 0, earlier |-> 0]

VARIABLES
    \* A's bridge: the ledger, for the one file F
    stamp,     \* F's claim stamp; 0 = A holds no claim on F
    seq,       \* the ledger's stamp counter (a new omp process starts at 0)
    inst,      \* the omp process load (`instance`)
    calls,     \* calls the ledger holds pending (not reported back): [id, owner, kind, st, earlier]
    running,   \* ids of calls the tool is really executing (a call stock refused after the hook never runs)
    landed,    \* ids of calls whose bytes landed (a commit's: it committed)
    commitIds, \* ids of A's commit calls (history: they write no F)
    nextId,
    \* the world
    dirty,     \* git lists F
    aWrote,    \* history: a write of A's landed since F was last committed
    world,     \* commits and B writes so far (bound)
    restarts,
    \* main's coordinator
    phase,     \* "idle" | "git" | "judge" | "retire" | "send"
    known,     \* the status this pass judges: [held, st, pending, inst]
    cache,     \* main's remembered answer (#statuses)
    listing,   \* "dirty" | "clean" | "fail": what git said this pass
    committed, \* #committed: claims the last good listing found committed
    proposal,  \* the retire this pass sent: [inst, st], or none
    inflight,  \* retires A's bridge has not handled yet
    view,      \* this pass's verdict: F is A's
    viewKey,   \* the claim (<<inst, st>>) that verdict rests on
    \* B and history
    bview,     \* what B was last told: F is A's
    bkey,      \* the claim B's view rests on
    shown,     \* ids of A's calls that were running when B was told F is A's
    released,  \* claims (<<inst, st>>) main judged committed
    cleaned,   \* claims (<<inst, st>>) A's own commit made committed
    \* A's journal of claims (the session file's `momo.checkout-claims` entries)
    jlog,      \* the entries from the newest whole set on: [kind |-> "whole" | "delta", held |-> F in it / F at the front]
    jbase,     \* the writer's base (`journaledFiles`): F is in what the journal replays to
    jdeltas    \* deltas since the newest whole set

vars == <<stamp, seq, inst, calls, running, landed, commitIds, nextId, dirty, aWrote, world, restarts, phase, known, cache,
          listing, committed, proposal, inflight, view, viewKey, bview, bkey, shown, released, cleaned, jlog, jbase, jdeltas>>
ledgerVars == <<stamp, seq, inst, calls, running, nextId>>
mainVars == <<phase, known, cache, listing, committed, proposal, view, viewKey>>
bVars == <<bview, bkey, shown, released, cleaned>>
journalVars == <<jlog, jbase, jdeltas>>

NoKey == <<0, 0>>
NoStatus == [held |-> FALSE, st |-> 0, pending |-> FALSE, inst |-> 0, fresh |-> FALSE]
NoProposal == [inst |-> 0, st |-> 0]

Init ==
    /\ stamp = 0 /\ seq = 0 /\ inst = 1 /\ calls = {} /\ running = {} /\ landed = {} /\ commitIds = {} /\ nextId = 1
    /\ dirty = FALSE /\ aWrote = FALSE /\ world = 0 /\ restarts = 0
    /\ phase = "idle" /\ known = NoStatus /\ cache = NoStatus /\ listing = "fail"
    /\ committed = {} /\ proposal = NoProposal /\ inflight = {}
    /\ view = FALSE /\ viewKey = NoKey
    /\ bview = FALSE /\ bkey = NoKey /\ shown = {} /\ released = {} /\ cleaned = {}
    /\ jlog = <<>> /\ jbase = FALSE /\ jdeltas = FullEvery

\* A call (or its job) writes F: a commit only reads it.
Writing == \E c \in calls : c.kind # "commit"

\* ---------------------------------------------------------------- A's ledger

\* @code resources/gui-bridge/modes/checkout-claims.ts:104-120 ClaimBook.begin: the hook claims F before the tool runs; the claim it took over is remembered
Start(o, k, runs) ==
    /\ nextId <= MaxCalls /\ seq < MaxSeq
    /\ \A c \in calls : c.owner # o
    /\ IF k = "commit"
         \* `st` of a commit is the counter before it: its clean never takes a claim a later call made.
         THEN /\ calls' = calls \cup {[id |-> nextId, owner |-> o, kind |-> k, st |-> seq, earlier |-> 0]}
              /\ UNCHANGED <<stamp, seq>>
         ELSE /\ calls' = calls \cup {[id |-> nextId, owner |-> o, kind |-> k, st |-> seq + 1, earlier |-> stamp]}
              /\ stamp' = seq + 1 /\ seq' = seq + 1
    /\ running' = IF runs THEN running \cup {nextId} ELSE running
    /\ nextId' = nextId + 1
    /\ commitIds' = IF k = "commit" THEN commitIds \cup {nextId} ELSE commitIds
    /\ UNCHANGED <<inst, dirty, aWrote, landed, world, restarts>> /\ UNCHANGED mainVars
    /\ UNCHANGED <<inflight>> /\ UNCHANGED bVars /\ UNCHANGED journalVars

\* A's own commit runs: git records F as it is now.
SelfCommit(c) ==
    /\ c \in calls /\ c.kind = "commit" /\ c.id \in running /\ c.id \notin landed /\ dirty
    /\ world < MaxWorld
    /\ dirty' = FALSE /\ aWrote' = FALSE /\ landed' = landed \cup {c.id} /\ world' = world + 1
    /\ UNCHANGED ledgerVars /\ UNCHANGED <<restarts, commitIds>> /\ UNCHANGED mainVars
    /\ UNCHANGED <<inflight>> /\ UNCHANGED bVars /\ UNCHANGED journalVars

\* The tool's bytes land (environment: the command or file tool writes F).
Land(id) ==
    /\ id \in running /\ id \notin commitIds
    /\ dirty' = TRUE /\ aWrote' = TRUE /\ landed' = landed \cup {id}
    /\ UNCHANGED ledgerVars /\ UNCHANGED <<world, restarts, commitIds>> /\ UNCHANGED mainVars
    /\ UNCHANGED <<inflight>> /\ UNCHANGED bVars /\ UNCHANGED journalVars

\* The call wrote: F's stamp moves on (`#confirm`), so a retire main judged from a read taken while it ran matches nothing.
Confirmed(s, q) == IF s # 0 THEN <<q + 1, q + 1>> ELSE <<s, q>>
\* The call wrote nothing: F goes back to the claim it took over, unless a later call changed F (`#revert`).
Reverted(s, c) == IF s = c.st THEN c.earlier ELSE s

\* @code resources/gui-bridge/modes/checkout-claims.ts:133-152 ClaimBook.end: tool_result settles the call (a failed file tool wrote nothing)
\* @code resources/gui-bridge/modes/checkout-claims.ts:296-312 ClaimBook.#clean: a commit that succeeded drops F unless a later call changed it or a call still writes it; that call's taken-over claim goes to none
End(c, ok) ==
    /\ c \in calls /\ c.id \in running
    \* A file tool that failed wrote nothing; a commit succeeds exactly when it committed.
    /\ (~ok /\ c.kind = "file") => c.id \notin landed
    /\ c.kind = "commit" => (ok <=> c.id \in landed)
    /\ running' = running \ {c.id}
    /\ IF c.kind = "commit"
         THEN LET others == calls \ {c}
                  writes == \E x \in others : x.kind # "commit"
                  clean == ok /\ stamp # 0 /\ stamp <= c.st
              IN /\ calls' = IF clean THEN {[x EXCEPT !.earlier = 0] : x \in others} ELSE others
                 /\ stamp' = IF clean /\ ~writes THEN 0 ELSE stamp
                 /\ seq' = seq
                 \* History: what A's own commit made committed: the claim it dropped, and the claims the calls still
                 \* writing F took over (their bytes are not in that commit; what was is).
                 /\ cleaned' = IF clean
                                 THEN cleaned \cup {<<inst, x.earlier>> : x \in {y \in others : y.earlier # 0}}
                                      \cup (IF writes THEN {} ELSE {<<inst, stamp>>})
                                 ELSE cleaned
         ELSE /\ calls' = calls \ {c}
              /\ IF ~ok /\ c.kind = "file"
                   THEN stamp' = Reverted(stamp, c) /\ seq' = seq
                   ELSE LET r == Confirmed(stamp, seq) IN stamp' = r[1] /\ seq' = r[2]
              /\ UNCHANGED cleaned
    /\ UNCHANGED <<inst, nextId, dirty, aWrote, landed, commitIds, world, restarts>> /\ UNCHANGED mainVars
    /\ UNCHANGED <<inflight, bview, bkey, shown, released>> /\ UNCHANGED journalVars

\* @code resources/gui-bridge/modes/checkout-claims.ts:180-193 ClaimBook.agentEnded: agent_end settles that agent's calls only; stock ends a run once its calls ran, so those left never ran
AgentEnd(o) ==
    /\ \E c \in calls : c.owner = o
    /\ \A c \in calls : c.owner = o => c.id \notin running
    /\ LET mine == {c \in calls : c.owner = o}
           c == CHOOSE x \in mine : TRUE
       IN /\ calls' = calls \ mine
          /\ IF c.kind = "file"
               THEN stamp' = Reverted(stamp, c) /\ seq' = seq
               ELSE IF c.kind = "commit" THEN UNCHANGED <<stamp, seq>>
               ELSE LET r == Confirmed(stamp, seq) IN stamp' = r[1] /\ seq' = r[2]
    /\ UNCHANGED <<inst, running, nextId, dirty, aWrote, landed, commitIds, world, restarts>> /\ UNCHANGED mainVars
    /\ UNCHANGED <<inflight>> /\ UNCHANGED bVars /\ UNCHANGED journalVars

\* @code resources/gui-bridge/modes/checkout-claims.ts:201-214 ClaimBook.retire: drops F only for this load's stamp, never while a call writes it; a running call that took over that claim reverts to none
BridgeRetire(m) ==
    /\ m \in inflight
    /\ inflight' = inflight \ {m}
    /\ IF m.inst = inst /\ stamp = m.st /\ ~Writing
         THEN stamp' = 0
         ELSE UNCHANGED stamp
    /\ calls' = IF m.inst = inst
                  THEN {[c EXCEPT !.earlier = IF c.earlier = m.st THEN 0 ELSE c.earlier] : c \in calls}
                  ELSE calls
    /\ UNCHANGED <<seq, inst, running, nextId, dirty, aWrote, landed, commitIds, world, restarts>> /\ UNCHANGED mainVars
    /\ UNCHANGED bVars /\ UNCHANGED journalVars

Held == stamp # 0

\* @code resources/gui-bridge/modes/checkout-peers.ts:71-87 writeJournal: when the claims changed (agent_end, the 15 s interval, session_shutdown), the next entry nextClaimsEntry gives; nothing when F is where the journal has it
\* @code resources/gui-bridge/modes/checkout-claims.ts:405-414 nextClaimsEntry: the change since the writer's base as a delta, or the whole set when one is due (a whole one may also come early: a change no smaller than the set)
JournalWrite ==
    \* Only a restart reads the journal: once none can come, its writes change nothing the properties see, and leaving
    \* them out keeps the restart-free runs (MC_clean.cfg) the size they were.
    /\ restarts < MaxRestarts
    /\ Held # jbase
    /\ \/ /\ jlog' = <<[kind |-> "whole", held |-> Held]>> /\ jdeltas' = 0
       \/ /\ jdeltas < FullEvery
          /\ jlog' = Append(jlog, [kind |-> "delta", held |-> Held]) /\ jdeltas' = jdeltas + 1
    /\ jbase' = Held
    /\ UNCHANGED ledgerVars /\ UNCHANGED <<landed, commitIds, dirty, aWrote, world, restarts>> /\ UNCHANGED mainVars
    /\ UNCHANGED <<inflight>> /\ UNCHANGED bVars

\* @code resources/gui-bridge/modes/checkout-claims.ts:435-463 replayClaims, journaledClaims: the newest whole set, then each delta after it in order (a delta with F in front adds it, one that removes it drops it)
RECURSIVE ReplayFrom(_, _)
ReplayFrom(log, has) == IF log = <<>> THEN has ELSE ReplayFrom(Tail(log), Head(log).held)
Replayed == ReplayFrom(jlog, FALSE)

\* @code resources/gui-bridge/modes/checkout-peers.ts:151-209 install: session_shutdown journals the claims; the next load restores them under a new instance, stamps from 1
\* @code resources/gui-bridge/modes/checkout-peers.ts:110-126 restoreClaims, journalFrom: the load restores what the journal replays to, and the writer's next base is that, its next entry whole
Restart ==
    /\ restarts < MaxRestarts
    \* session_shutdown wrote the journal: it holds F exactly when the ledger does.
    /\ Held = jbase
    /\ restarts' = restarts + 1
    /\ calls' = {} /\ running' = {} /\ inflight' = {}
    /\ inst' = inst + 1
    /\ IF Replayed THEN stamp' = 1 /\ seq' = 1 ELSE stamp' = 0 /\ seq' = 0
    /\ jbase' = Replayed /\ jdeltas' = FullEvery /\ UNCHANGED jlog
    /\ UNCHANGED <<nextId, dirty, aWrote, landed, commitIds, world>> /\ UNCHANGED mainVars /\ UNCHANGED bVars

\* ---------------------------------------------------------------- the world

\* Someone commits F (the person in a terminal, B taking a file both changed).
Commit ==
    /\ world < MaxWorld /\ dirty
    /\ world' = world + 1 /\ dirty' = FALSE /\ aWrote' = FALSE /\ UNCHANGED <<landed, commitIds>>
    /\ UNCHANGED ledgerVars /\ UNCHANGED <<restarts>> /\ UNCHANGED mainVars
    /\ UNCHANGED <<inflight>> /\ UNCHANGED bVars /\ UNCHANGED journalVars

\* B changes F itself (an edit the guard lets through).
BWrite ==
    /\ world < MaxWorld /\ ~dirty
    /\ world' = world + 1 /\ dirty' = TRUE
    /\ UNCHANGED ledgerVars /\ UNCHANGED <<aWrote, landed, commitIds, restarts>> /\ UNCHANGED mainVars
    /\ UNCHANGED <<inflight>> /\ UNCHANGED bVars /\ UNCHANGED journalVars

\* ---------------------------------------------------------------- main's pass

LedgerStatus == [held |-> stamp # 0, st |-> stamp, pending |-> Writing, inst |-> inst, fresh |-> TRUE]

\* @code src/main/checkout-peers.ts:314-321 #statusOf: A's answer, or the last one when its bridge does not answer in time
PassStatus ==
    /\ phase = "idle"
    /\ \/ /\ inflight = {}   \* the bridge answers its requests in order
          /\ known' = LedgerStatus /\ cache' = LedgerStatus
       \/ /\ known' = [cache EXCEPT !.fresh = FALSE] /\ UNCHANGED cache
    /\ phase' = "git"
    /\ UNCHANGED <<listing, committed, proposal, view, viewKey>>
    /\ UNCHANGED ledgerVars /\ UNCHANGED <<dirty, aWrote, landed, commitIds, world, restarts, inflight>> /\ UNCHANGED bVars
    /\ UNCHANGED journalVars

\* @code src/main/checkout-peers.ts:170-192 #pass: the core's presence verdict for the claimed paths, or a failure
PassGit ==
    /\ phase = "git"
    /\ \/ listing' = IF dirty THEN "dirty" ELSE "clean"
       \/ listing' = "fail"
    /\ phase' = "judge"
    /\ UNCHANGED <<known, cache, committed, proposal, view, viewKey>>
    /\ UNCHANGED ledgerVars /\ UNCHANGED <<dirty, aWrote, landed, commitIds, world, restarts, inflight>> /\ UNCHANGED bVars
    /\ UNCHANGED journalVars

\* @code resources/gui-bridge/modes/checkout-claims.ts:356-364 judgeClaim: kept, or committed (released and retired)
Verdict(k, l, before) ==
    IF k.pending THEN "keep"
    ELSE IF ~k.held THEN "none"
    \* Judged committed before, on this very claim (load and stamp): it stays committed whatever git says now.
    ELSE IF <<k.inst, k.st>> \in before THEN "committed"
    \* An answer older than this pass may miss a write started since: it never releases.
    ELSE IF ~k.fresh THEN "keep"
    ELSE IF l = "clean" THEN "committed"
    ELSE "keep"

\* @code src/main/checkout-peers.ts:193-228 #pass: the judgment, synchronous after git answered
PassJudge ==
    /\ phase = "judge"
    /\ LET v == Verdict(known, listing, committed)
           key == <<known.inst, known.st>>
       IN /\ view' = (v = "keep")
          /\ viewKey' = IF v = "keep" THEN key ELSE NoKey
          /\ committed' = IF v = "committed" THEN {key} ELSE {}
          /\ IF v = "committed"
               THEN /\ proposal' = [inst |-> known.inst, st |-> known.st]
                    /\ inflight' = inflight \cup {[inst |-> known.inst, st |-> known.st]}
                    /\ released' = released \cup {key}
                    /\ phase' = "retire"
               ELSE /\ proposal' = NoProposal /\ UNCHANGED <<inflight, released>>
                    /\ phase' = "send"
    /\ UNCHANGED <<known, cache, listing>>
    /\ UNCHANGED ledgerVars /\ UNCHANGED <<dirty, aWrote, landed, commitIds, world, restarts>>
    /\ UNCHANGED <<bview, bkey, shown, cleaned>> /\ UNCHANGED journalVars

\* @code src/main/checkout-peers.ts:324-336 #retire: the bridge answers its claims after the retire, which main keeps; no answer in time keeps what main had
PassRetired ==
    /\ phase = "retire"
    /\ \/ /\ proposal \notin inflight /\ proposal.inst = inst
          /\ cache' = LedgerStatus
       \/ UNCHANGED cache
    /\ phase' = "send"
    /\ UNCHANGED <<known, listing, committed, proposal, view, viewKey>>
    /\ UNCHANGED ledgerVars /\ UNCHANGED <<dirty, aWrote, landed, commitIds, world, restarts, inflight>> /\ UNCHANGED bVars
    /\ UNCHANGED journalVars

\* @code src/main/checkout-peers.ts:343-357 #send: B is told, unless its bridge does not answer
PassSend ==
    /\ phase = "send"
    /\ \/ /\ bview' = view /\ bkey' = viewKey
          /\ shown' = IF view THEN shown \cup (running \ commitIds) ELSE shown
       \/ UNCHANGED <<bview, bkey, shown>>
    /\ phase' = "idle"
    /\ UNCHANGED <<known, cache, listing, committed, proposal, view, viewKey, released, cleaned>>
    /\ UNCHANGED ledgerVars /\ UNCHANGED <<dirty, aWrote, landed, commitIds, world, restarts, inflight>>
    /\ UNCHANGED journalVars

Next ==
    \/ \E o \in Owners, k \in Kinds, runs \in BOOLEAN : Start(o, k, runs)
    \/ \E id \in running : Land(id)
    \/ \E c \in calls, ok \in BOOLEAN : End(c, ok)
    \/ \E o \in Owners : AgentEnd(o)
    \/ \E m \in inflight : BridgeRetire(m)
    \/ \E c \in calls : SelfCommit(c)
    \/ Restart \/ Commit \/ BWrite \/ JournalWrite
    \/ PassStatus \/ PassGit \/ PassJudge \/ PassRetired \/ PassSend

Spec == Init /\ [][Next]_vars

\* ======================= FROZEN PROPERTIES (Properties.md) =======================

TypeOK ==
    /\ stamp \in 0..MaxSeq /\ seq \in 0..MaxSeq
    /\ phase \in {"idle", "git", "judge", "retire", "send"}
    /\ listing \in {"dirty", "clean", "fail"}
    /\ bview \in BOOLEAN /\ view \in BOOLEAN

\* I1: once B was told F is A's while A's call wrote it, B keeps being told so until that call reports back.
NoEarlyRelease == \A id \in running : id \in shown => bview

\* I2a: a write of A's that nobody committed is always A's claim (never released, never lost).
NoLostClaim == aWrote => stamp # 0

\* I2b: a claim main judged committed is nobody's again: no later verdict of main's rests on it ...
NoStaleReturn == view => viewKey \notin released

\* I2c: ... and A's ledger lets go of a committed claim (main's verdict, or A's own commit) once no call writes F and
\* main's retire was handled.
CommittedIsNobodys ==
    (stamp # 0 /\ <<inst, stamp>> \in released \cup cleaned) => (calls # {} \/ [inst |-> inst, st |-> stamp] \in inflight)

\* I3: an agent's run end settles only its own calls: every write still running is held pending.
RunningIsPending == \A id \in running : \E c \in calls : c.id = id

\* ===================================================================================

\* Sanity (must FAIL): B can be told F is A's while A writes, and main can judge a claim committed.
NeverShownWhileWriting == ~(bview /\ \E id \in running : id \in shown)
NeverReleased == released = {}

StateBound == seq <= MaxSeq
=============================================================================
