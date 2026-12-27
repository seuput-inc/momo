--------------------------- MODULE SessionListing ---------------------------
(* Model of how a paired device's session list follows the host's list.      *)
(*                                                                           *)
(* The host keeps ONE numbered copy of the list its devices get (rows: the   *)
(* journal's row plus `heldOnHost` / `openedBySession`); when it changes it  *)
(* sends every device what changed (a delta: base version, new version, rows *)
(* set or removed). The device computer keeps one numbered copy per host     *)
(* (HostSessionList), applies a delta of the version it holds, and reads the *)
(* host's whole list when it missed one; every window's feed does the same   *)
(* with the device computer's copy. No journal moves when a tab opens,       *)
(* closes or changes session, so the host also re-announces by comparing a   *)
(* snapshot (`#listingSnapshot`).                                            *)
(*                                                                           *)
(* Code: native/momo/crates/core/src/hub/{session_list,session_rows}.rs,     *)
(* src/shared/session-list-delta.ts, src/main/session-list-share.ts,         *)
(* src/main/remote/host-services.ts (#deviceList, listingChanged,            *)
(* sessions.list, sessionsChanged), src/main/remote/host-session-list.ts,    *)
(* src/main/remote/devices.ts, src/main/sidecar-pool.ts (window tabs),       *)
(* src/main/index.ts (sessionOpeners, hooks), src/main/session-index.ts,     *)
(* src/renderer/stores/session-list.ts (the feed).                           *)
(*                                                                           *)
(* Granularity: one action per synchronous block (one event handler, timer   *)
(* or microtask chain). The host's read (`await sessionIndex.list`) is one   *)
(* block that samples the truth when it ends; the device computer's read of  *)
(* the host spans several blocks (request, reply arrival, continuation),     *)
(* where a delta and a reply race: the frames of one link drain run between  *)
(* the reply's arrival and the read's continuation (F7). Assumptions:        *)
(* CORRESPONDENCE.md.                                                        *)
EXTENDS Integers, Sequences, FiniteSets, TLC

CONSTANTS Devices, Sessions, WinTabs, HostTabs, Opens, ClosedPair, Idx0,
          MaxChanges,   \* host tab changes (open, close, switch, id change, closed-child record)
          MaxIdx,       \* changes of the index's rows (a session appears, is written to or renamed, deleted, moved)
          MaxTicks,     \* sessionsChanged() calls that change no row
          MaxDrops,     \* link drops per device
          MaxForeign,   \* reads of the host's list by devices that are not modeled (their sessions.list calls stale() and reads)
          MaxJ,         \* how often a row's journal fields can change
          MaxCh,        \* messages in flight per queue
          LinkMode,     \* host -> device computer: "fifo" (one encrypted socket, counters in order: wire.ts), "gap"
          IpcMode,      \* device computer -> window: "free" (webContents.send and the invoke reply: no order between them), "gap", "fifo"
          Track         \* TRUE: keep the ghost `seen` (sanity runs only: it multiplies the states)

NoS == "none"
Tabs == WinTabs \cup HostTabs
Files == Sessions \cup {NoS}
Absent == -1            \* a session that does not exist yet
Gone == -2              \* a session that was deleted or moved away: never listed again
\* "No listing yet" (the snapshot before the first sessions.list). A record, so TLC can compare it.
Unk == [held |-> {"?"}, op |-> {}]
\* TLC config files cannot write tuples or functions: the opener relation, the closed-child record and the initial index
\* are given by these operators (cfg: `Opens <- OpensMC`, `ClosedPair <- ClosedPairMC`, `Idx0 <- IdxAllMC`).
OpensMC == {<<"h1", "w1">>}
OpensNoneMC == {}
ClosedPairMC == <<"s2", "s1">>
\* Devices are interchangeable (cfg: SYMMETRY DevSym; only for runs that check invariants).
DevSym == Permutations(Devices)
IdxAllMC == [s \in Sessions |-> 0]
IdxOneMC == [s \in Sessions |-> IF s = "s1" THEN 0 ELSE Absent]

\* A row as a device lists it: -1 = no row.
NoRow == [j |-> -1, h |-> FALSE, o |-> NoS]
\* "this row is as before" in a delta.
Same == [j |-> -2, h |-> FALSE, o |-> NoS]
NoRows == [s \in Sessions |-> NoRow]
\* What an answer must show after a device's request: a kind ("del", "mov", "ren"), the session and, for a rename, the journal state it needs.
NoNeed == <<"none", NoS, 0>>

VARIABLES
    \* ----- the host's truth -----
    file,       \* the session file each tab holds (NoS = none yet / closed)
    pendReg,    \* window tabs whose file was unregistered by a session-id change and awaits the `session` identity
    rec,        \* a closed-child record (AGENT_CLOSED_CHILDREN_PREF) names ClosedPair as an opener relation
    idx,        \* the index: per session Absent, Gone or the journal's state 0..MaxJ
    snap,       \* host: #listingSnapshot (Unk until the first read)
    evTimer,    \* host: the debounced sessionsChanged() timer is pending
    \* ----- the host's shared copy (#deviceList) -----
    hv, hrows,  \* its version (0 = no copy yet) and rows
    \* ----- the link between the host and each device computer -----
    up,         \* the device is connected
    lk,         \* host -> device computer: events (delta, bare) and replies
    rq,         \* device computer -> host: a sessions.list request the host has not handled yet
    \* ----- the device computer's copy of the host's list (HostSessionList) -----
    dv, drows,  \* its own version (0 = no copy yet) and rows (what windows read)
    dstale,     \* the next ask reads again (SessionListShare.stale)
    drd,        \* a read of the host is under way: "none", "clean", "dirty" (stale() came meanwhile); it stays so until the read's continuation ran
    hver,       \* the host's version the copy holds (0 = none)
    ann,        \* the newest host version a change named while a read was under way (0 = none)
    rp,         \* the read's answer arrived (its promise resolved) and the read's continuation has not run yet: NoMsg or a ReplyMsg
    goneD,      \* ghost: sessions this copy dropped after the host deleted them
    \* ----- the device computer -> window channel -----
    ip,         \* events (delta, bare) and answers (reply, err)
    \* ----- a window's feed -----
    fv, frows,  \* its numbered copy: the version it holds (0 = none) and rows
    fshow,      \* the rows it shows
    fin, fq, fann, fdeb, fret,   \* a read in flight, one queued, the version a change named meanwhile, the 350 ms debounce, a retry timer
    goneF,      \* ghost: sessions the feed's copy dropped after the host deleted them
    need, chk, bad,   \* ghost: what the ask after a device's delete, rename or move must show: waiting for an ask, on the ask under way, and whether an answer missed it
    post,       \* a device's delete or rename that main answered and the feed has not yet continued
    nChanges, nIdx, nTicks, nDrops, nForeign,
    seen        \* ghost (Track): what happened

tr == <<file, pendReg, rec, idx>>
an == <<snap, evTimer>>
hs == <<hv, hrows>>
lkv == <<up, lk, rq>>
hsl == <<dv, drows, dstale, drd, hver, ann, rp, goneD>>
fd == <<fv, frows, fshow, fin, fq, fann, fdeb, fret, goneF, need, chk, bad>>
cn == <<nChanges, nIdx, nTicks, nDrops, nForeign>>
vars == <<tr, an, hs, lkv, hsl, ip, fd, post, cn, seen>>

\* Who asks for an index change: the host's own window, or a device (whose feed then continues after main answered).
Free(by) == IF by = "host" THEN TRUE ELSE post[by][1] = "none"
NoMsg == [kind |-> "none"]
\* A read's answer arrived and its continuation has not run: until it does only the frames of that drain run on this computer (see Next).
Busy == \E d \in Devices : rp[d] # NoMsg

\* Ghost (Track): a branch of a guard was taken (sanity runs: each guard must be reachable).
Tag(d, t) == seen' = IF Track THEN [seen EXCEPT ![d] = @ \cup {t}] ELSE seen
\* A delta against another version than the copy holds, or no delta at all (a bare event): the feed reads again, debounced.
FeedGap(d) == fdeb' = [fdeb EXCEPT ![d] = TRUE]
\* A delta is applied only against the version the copy holds.
FeedBaseOk(h, b) == h = b
\* A change named a later version than the answer holds: read once more (olderSessionListVersion(answer.version, announced)).
FeedRaced(fa, v) == fa > 0 /\ v < fa
\* hostSessionsStale: the next ask reads the host, not the copy.
PostStale(st) == TRUE

----------------------------------------------------------------------------
\* ===== rows, deltas and the listing =====

Held(f) == {f[t] : t \in {u \in Tabs : f[u] # NoS}}
\* The host projects openers from live tab pairs and closed-child evidence.
\* ClosedPair abstracts a known relation, not the provenance of the close (see A8).
Openers(f, r) ==
    {<<f[x[1]], f[x[2]]>> : x \in {y \in Opens : f[y[1]] # NoS /\ f[y[2]] # NoS /\ f[y[1]] # f[y[2]]}}
    \cup (IF r THEN {ClosedPair} ELSE {})
\* What listingSignature compares: the whole [held, openers] value.
Listing(f, r) == [held |-> Held(f), op |-> Openers(f, r)]
OpenerOf(s, f, r) ==
    LET ps == {p \in Openers(f, r) : p[1] = s} IN IF ps = {} THEN NoS ELSE (CHOOSE p \in ps : TRUE)[2]
Listed(i, s) == i[s] >= 0
\* host-services.ts #decorated(): a listed session's row says whether a tab holds it and who opened it.
Cell(s, f, r, i) == IF Listed(i, s) THEN [j |-> i[s], h |-> s \in Held(f), o |-> OpenerOf(s, f, r)] ELSE NoRow
Truth == [s \in Sessions |-> Cell(s, file, rec, idx)]
HeldRows(v) == {s \in Sessions : v[s] # NoRow /\ v[s].h}
OpenRows(v) == {<<s, v[s].o>> : s \in {u \in Sessions : v[u] # NoRow /\ v[u].o # NoS}}

\* @code native/momo/crates/core/src/hub/session_rows.rs:20-45 diff computes changed and removed rows by path.
Diff(a, b) == [s \in Sessions |-> IF a[s] = b[s] THEN Same ELSE b[s]]
\* @code src/shared/session-list-delta.ts:151-162 applySessionListDelta updates the window copy.
Apply(rows, upd) == [s \in Sessions |-> IF upd[s] = Same THEN rows[s] ELSE upd[s]]
\* Ghost: the sessions a copy lists in `old` and no longer in `new` although the host deleted them (or moved them away).
Dropped(old, new) == {s \in Sessions : old[s] # NoRow /\ new[s] = NoRow /\ idx[s] = Gone}

DeltaMsg(b, v, u) == [kind |-> "delta", base |-> b, ver |-> v, upd |-> u]
BareMsg == [kind |-> "bare"]
ReplyMsg(v, r) == [kind |-> "reply", ver |-> v, rows |-> r]
ErrMsg == [kind |-> "err"]
IsEvent(m) == m.kind \in {"delta", "bare"}

Drop(q, i) == SubSeq(q, 1, i - 1) \o SubSeq(q, i + 1, Len(q))
\* Which message of a queue can arrive next. Events always arrive in the order they were sent. "fifo": a reply too. "gap": an
\* event may pass a reply, a reply waits for the events before it (a reply sent a moment after its rows were taken, a later
\* event leaving in that moment). "free": a reply may arrive at any position (two IPC paths, no order between them).
EvOk(q, i, mode) ==
    /\ i \in 1..Len(q) /\ IsEvent(q[i])
    /\ CASE mode = "fifo" -> i = 1
         [] OTHER -> \A k \in 1..(i - 1) : ~IsEvent(q[k])
RepOk(q, i, mode) ==
    /\ i \in 1..Len(q) /\ ~IsEvent(q[i])
    /\ CASE mode = "fifo" -> i = 1
         [] mode = "gap" -> \A k \in 1..(i - 1) : ~IsEvent(q[k])
         [] OTHER -> TRUE

TypeOK ==
    /\ file \in [Tabs -> Files] /\ pendReg \subseteq WinTabs /\ rec \in BOOLEAN
    /\ idx \in [Sessions -> -2..MaxJ]
    /\ evTimer \in BOOLEAN /\ up \in [Devices -> BOOLEAN] /\ rq \in [Devices -> BOOLEAN]
    /\ \A d \in Devices : Len(lk[d]) <= MaxCh /\ Len(ip[d]) <= MaxCh + 5   \* + 5: what a drain's events and the read's continuation add past the bound
    /\ drd \in [Devices -> {"none", "clean", "dirty"}]
    /\ \A d \in Devices : rp[d].kind \in {"none", "reply"} /\ (rp[d].kind = "reply" => drd[d] # "none")
    /\ dstale \in [Devices -> BOOLEAN] /\ fin \in [Devices -> BOOLEAN] /\ fq \in [Devices -> BOOLEAN]
    /\ fdeb \in [Devices -> BOOLEAN] /\ fret \in [Devices -> BOOLEAN]
    /\ goneD \in [Devices -> SUBSET Sessions] /\ goneF \in [Devices -> SUBSET Sessions]
    /\ bad \in [Devices -> BOOLEAN]

Init ==
    /\ file = [t \in Tabs |-> NoS] /\ pendReg = {} /\ rec = FALSE /\ idx = Idx0
    /\ snap = Unk /\ evTimer = FALSE
    /\ hv = 0 /\ hrows = NoRows
    /\ up = [d \in Devices |-> TRUE] /\ lk = [d \in Devices |-> <<>>]
    /\ rq = [d \in Devices |-> TRUE]                    \* the window's first read (retain => refresh) reaches the host computer's copy: it asks the host
    /\ dv = [d \in Devices |-> 0] /\ drows = [d \in Devices |-> NoRows] /\ dstale = [d \in Devices |-> FALSE]
    /\ drd = [d \in Devices |-> "clean"] /\ hver = [d \in Devices |-> 0] /\ ann = [d \in Devices |-> 0]
    /\ rp = [d \in Devices |-> NoMsg]
    /\ ip = [d \in Devices |-> <<>>]
    /\ fv = [d \in Devices |-> 0] /\ frows = [d \in Devices |-> NoRows] /\ fshow = [d \in Devices |-> NoRows]
    /\ fin = [d \in Devices |-> TRUE] /\ fq = [d \in Devices |-> FALSE] /\ fann = [d \in Devices |-> 0]
    /\ fdeb = [d \in Devices |-> FALSE] /\ fret = [d \in Devices |-> FALSE]
    /\ goneD = [d \in Devices |-> {}] /\ goneF = [d \in Devices |-> {}]
    /\ need = [d \in Devices |-> NoNeed] /\ chk = [d \in Devices |-> NoNeed] /\ bad = [d \in Devices |-> FALSE]
    /\ post = [d \in Devices |-> <<"none", "none", NoS>>]
    /\ nChanges = 0 /\ nIdx = 0 /\ nTicks = 0 /\ nDrops = 0 /\ nForeign = 0
    /\ seen = [d \in Devices |-> {}]

\* host-services.ts listingChanged(): re-announce only when the listing differs from the last snapshot
Announce(f2, r2) ==
    IF snap # Unk /\ Listing(f2, r2) # snap
       THEN snap' = Listing(f2, r2) /\ evTimer' = TRUE
       ELSE UNCHANGED <<snap, evTimer>>

----------------------------------------------------------------------------
\* ===== the host's tabs change: each handler ends by calling listingChanged() in the same synchronous block =====

\* @code src/main/remote/host-services.ts:2365-2398 #createTab records the session file and calls listingChanged().
\* @code native/momo/crates/core/src/pool/windows.rs:1306-1349 Ctx::finish_acquire registers the window tab's session file and notifies its window.
\* @code native/momo/crates/core/src/pool/routes.rs:100-159 Ctx::register_session_file_of records the file and owner, then calls on_session_files_changed if the file changed.
Open(t, s) ==
    /\ ~Busy
    /\ file[t] = NoS /\ t \notin pendReg /\ nChanges < MaxChanges
    /\ LET f2 == [file EXCEPT ![t] = s] IN file' = f2 /\ Announce(f2, rec)
    /\ nChanges' = nChanges + 1
    /\ UNCHANGED <<pendReg, rec, idx, hs, lkv, hsl, ip, fd, post, nIdx, nTicks, nDrops, nForeign, seen>>

\* @code src/main/remote/host-services.ts:3199-3229 #closeTab removes the tab and calls listingChanged().
\* @code native/momo/crates/core/src/pool/windows.rs:1456-1514 Ctx::release_entry removes only the matching entry and awaits release_detached.
\* @code native/momo/crates/core/src/pool/windows.rs:1516-1577 Ctx::release_detached calls unregister_session_file_of.
\* @code native/momo/crates/core/src/pool/api.rs:2706-2722 Ctx::release_tab notifies the window after a successful removal.
Close(t) ==
    /\ ~Busy
    /\ (file[t] # NoS \/ t \in pendReg) /\ nChanges < MaxChanges
    /\ LET f2 == [file EXCEPT ![t] = NoS] IN file' = f2 /\ Announce(f2, rec)
    /\ pendReg' = pendReg \ {t}
    /\ nChanges' = nChanges + 1
    /\ UNCHANGED <<rec, idx, hs, lkv, hsl, ip, fd, post, nIdx, nTicks, nDrops, nForeign, seen>>

\* @code src/main/remote/host-services.ts:2472-2480 The session handler updates tab.sessionFile and announces the change.
\* @code native/momo/crates/core/src/pool/listen.rs:491-555 Ctx::feed_session: 'session' handler of a window tab: register the file, notify when it changed
Switch(t, s) ==
    /\ ~Busy
    /\ file[t] # NoS /\ file[t] # s /\ nChanges < MaxChanges
    /\ LET f2 == [file EXCEPT ![t] = s] IN file' = f2 /\ Announce(f2, rec)
    /\ nChanges' = nChanges + 1
    /\ UNCHANGED <<pendReg, rec, idx, hs, lkv, hsl, ip, fd, post, nIdx, nTicks, nDrops, nForeign, seen>>

\* @code native/momo/crates/core/src/pool/listen.rs:443-487 Ctx::feed_session_info unregisters the tab's file if a known session ID changes.
\* @code native/momo/crates/core/src/pool/routes.rs:170-189 Ctx::unregister_session_file_of drops the owner and calls on_session_files_changed.
\* @code src/main/index.ts:1937-1939 onSessionFilesChanged calls hostServices.listingChanged().
IdChange(t) ==
    /\ ~Busy
    /\ t \in WinTabs /\ file[t] # NoS /\ nChanges < MaxChanges
    /\ LET f2 == [file EXCEPT ![t] = NoS]
       IN /\ file' = f2 /\ pendReg' = pendReg \cup {t}
          /\ Announce(f2, rec)
    /\ nChanges' = nChanges + 1
    /\ UNCHANGED <<rec, idx, hs, lkv, hsl, ip, fd, post, nIdx, nTicks, nDrops, nForeign, seen>>

\* @code native/momo/crates/core/src/pool/listen.rs:491-555 Ctx::feed_session: the `session` identity arrives (get_state, heartbeat): register the file and notify
Reregister(t, s) ==
    /\ ~Busy
    /\ t \in pendReg
    /\ LET f2 == [file EXCEPT ![t] = s] IN file' = f2 /\ Announce(f2, rec)
    /\ pendReg' = pendReg \ {t}
    /\ UNCHANGED <<rec, idx, hs, lkv, hsl, ip, fd, post, cn, seen>>

\* @code src/main/index.ts:1769-1773 sessionOpeners merges closed-child records with the current tab openers.
\* @code src/main/ipc.ts:2580 A change to AGENT_CLOSED_CHILDREN_PREF calls hostedTabs.listingChanged().
Record ==
    /\ ~Busy
    /\ nChanges < MaxChanges
    /\ rec' = ~rec
    /\ Announce(file, ~rec)
    /\ nChanges' = nChanges + 1
    /\ UNCHANGED <<file, pendReg, idx, hs, lkv, hsl, ip, fd, post, nIdx, nTicks, nDrops, nForeign, seen>>

\* @code src/main/remote/host-services.ts:1714-1720 sessionsChanged schedules a read, even when the rows haven't changed.
Tick ==
    /\ ~Busy
    /\ nTicks < MaxTicks
    /\ evTimer' = TRUE /\ nTicks' = nTicks + 1
    /\ UNCHANGED <<tr, snap, hs, lkv, hsl, ip, fd, post, nChanges, nIdx, nDrops, nForeign, seen>>

----------------------------------------------------------------------------
\* ===== the index's rows change: the index reads again and tells main, which calls sessionsChanged() =====

\* @code src/main/session-index.ts:174-184 #onChanged marks the shared list changed for named paths or calls #notifyChange for a rescan.
\* @code src/main/session-index.ts:392-395 #notifyChange also marks the shared list changed.
\* @code src/main/session-index.ts:87 The share publishes to onListChange.
\* @code src/main/ipc.ts:1045-1048 onListChange calls remoteDevices.hostSessionsChanged().
\* @code src/main/remote/devices.ts:846-848 hostSessionsChanged calls the host's sessionsChanged().
IdxCreate(s) ==
    /\ ~Busy
    /\ idx[s] = Absent /\ nIdx < MaxIdx
    /\ idx' = [idx EXCEPT ![s] = 0] /\ evTimer' = TRUE /\ nIdx' = nIdx + 1
    /\ UNCHANGED <<file, pendReg, rec, snap, hs, lkv, hsl, ip, fd, post, nChanges, nTicks, nDrops, nForeign, seen>>

\* A journal write (by `by` = "host": a turn appended) or a rename (by a device: the host renamed it for that device).
\* @code src/main/session-index.ts:174-184 #onChanged handles a changed journal.
\* @code src/main/session-index.ts:250-252 relist marks the shared list changed after a rename.
\* @code src/main/remote/host-services.ts:3169-3180 renameSession awaits the rename, then calls sessionIndex.relist().
\* @code src/main/ipc.ts:2936-2942 SESSIONS_RENAME marks the copy stale after the host answers.
IdxBump(s, by) ==
    /\ ~Busy
    /\ Listed(idx, s) /\ idx[s] < MaxJ /\ nIdx < MaxIdx /\ Free(by)
    /\ idx' = [idx EXCEPT ![s] = @ + 1] /\ evTimer' = TRUE /\ nIdx' = nIdx + 1
    /\ post' = IF by = "host" THEN post ELSE [post EXCEPT ![by] = <<"main", "ren", s>>]
    /\ UNCHANGED <<file, pendReg, rec, snap, hs, lkv, hsl, ip, fd, nChanges, nTicks, nDrops, nForeign, seen>>

\* A session is deleted (by the host's own window, or by a device: the host deletes it, then main of that device marks its copy stale).
\* @code src/main/session-index.ts:310-319 deleteSession awaits the delete, forgets the cached text and calls #notifyChange.
\* @code src/main/remote/host-services.ts:3142-3152 #deleteSession delegates a paired device's delete to the host.
\* @code src/main/ipc.ts:851-870 deleteStoredSession requests sessions.delete, then calls hostSessionsStale(device).
IdxDelete(s, by) ==
    /\ ~Busy
    /\ Listed(idx, s) /\ nIdx < MaxIdx /\ Free(by)
    /\ idx' = [idx EXCEPT ![s] = Gone] /\ evTimer' = TRUE /\ nIdx' = nIdx + 1
    /\ post' = IF by = "host" THEN post ELSE [post EXCEPT ![by] = <<"main", "del", s>>]
    /\ UNCHANGED <<file, pendReg, rec, snap, hs, lkv, hsl, ip, fd, nChanges, nTicks, nDrops, nForeign, seen>>

\* A session moves to another folder: its old path is gone, a new path is listed.
\* @code native/momo/crates/base/src/fs/read.rs:359-368 stat follows links to check the move destination before stock moves the session.
\* @code src/main/session-index.ts:350-362 moveSession awaits the move and calls #notifyChange.
\* @code src/main/remote/host-services.ts:1435-1442 sessions.move moves the host's session.
\* @code src/main/ipc.ts:2955-2963 SESSIONS_MOVE requests sessions.move, then calls hostSessionsStale(device).
IdxMove(s, t, by) ==
    /\ ~Busy
    /\ Listed(idx, s) /\ idx[t] = Absent /\ nIdx < MaxIdx /\ Free(by)
    /\ idx' = [idx EXCEPT ![t] = idx[s], ![s] = Gone] /\ evTimer' = TRUE /\ nIdx' = nIdx + 1
    /\ post' = IF by = "host" THEN post ELSE [post EXCEPT ![by] = <<"main", "mov", s>>]
    /\ UNCHANGED <<file, pendReg, rec, snap, hs, lkv, hsl, ip, fd, nChanges, nTicks, nDrops, nForeign, seen>>

----------------------------------------------------------------------------
\* ===== the host reads, publishes and answers =====

EmitAll(l, m) == [d \in Devices |-> IF up[d] THEN Append(l[d], m) ELSE l[d]]

\* @code src/main/remote/host-services.ts:1714-1720 The sessionsChanged timer calls #deviceList.changed().
\* @code src/main/session-list-share.ts:135-142 changed: announce a first change or refresh the shared scan.
\* @code native/momo/crates/core/src/hub/session_list.rs:553-580 publish numbers a changed catalog and builds its delta.
\* @code src/main/remote/host-services.ts:790-793 onChange sends the delta to capable devices and a bare event to the others.
\* @code src/main/remote/host-services.ts:1770-1773 #decorated records the shared read's listing snapshot.
HostChanged ==
    /\ ~Busy
    /\ evTimer /\ \A d \in Devices : Len(lk[d]) + 1 <= MaxCh
    /\ evTimer' = FALSE
    /\ IF hv = 0
          THEN /\ lk' = EmitAll(lk, BareMsg) /\ UNCHANGED <<hv, hrows, snap>>
          ELSE /\ snap' = Listing(file, rec)
               /\ IF Truth = hrows
                     THEN UNCHANGED <<hv, hrows, lk>>
                     ELSE /\ hv' = hv + 1 /\ hrows' = Truth
                          /\ lk' = EmitAll(lk, DeltaMsg(hv, hv + 1, Diff(hrows, Truth)))
    /\ UNCHANGED <<tr, up, rq, hsl, ip, fd, post, cn, seen>>

\* @code src/main/remote/host-services.ts:1379-1389 Global sessions.list marks the list stale and awaits current(); a changed list is published before the reply.
\* @code src/main/session-list-share.ts:115-129 current waits for the requested generation.
\* @code src/main/remote/host-services.ts:1770-1773 #decorated records the shared read's listing snapshot.
HostRequest(d) ==
    /\ ~Busy
    /\ rq[d] /\ up[d] /\ \A e \in Devices : Len(lk[e]) + 2 <= MaxCh
    /\ rq' = [rq EXCEPT ![d] = FALSE]
    /\ snap' = Listing(file, rec)
    /\ LET fresh == hv = 0 \/ Truth # hrows
           v2 == IF hv = 0 THEN 1 ELSE IF fresh THEN hv + 1 ELSE hv
           l1 == IF hv > 0 /\ fresh THEN EmitAll(lk, DeltaMsg(hv, hv + 1, Diff(hrows, Truth))) ELSE lk
       IN /\ hv' = v2 /\ hrows' = IF fresh THEN Truth ELSE hrows
          /\ lk' = [l1 EXCEPT ![d] = Append(l1[d], ReplyMsg(v2, IF fresh THEN Truth ELSE hrows))]
    /\ UNCHANGED <<tr, evTimer, up, hsl, ip, fd, post, cn, seen>>

\* Another paired device reads the list (sessions.list: stale(), read, publish): the host records the snapshot and a changed list goes to
\* every device, this one included; the answer goes elsewhere.
\* @code src/main/remote/host-services.ts:1379-1389 A global sessions.list request from another device uses the same share.
ForeignRead ==
    /\ ~Busy
    /\ nForeign < MaxForeign /\ \A e \in Devices : Len(lk[e]) + 1 <= MaxCh
    /\ nForeign' = nForeign + 1
    /\ snap' = Listing(file, rec)
    /\ IF hv = 0
          THEN /\ hv' = 1 /\ hrows' = Truth /\ UNCHANGED lk
          ELSE IF Truth = hrows
          THEN UNCHANGED <<hv, hrows, lk>>
          ELSE /\ hv' = hv + 1 /\ hrows' = Truth /\ lk' = EmitAll(lk, DeltaMsg(hv, hv + 1, Diff(hrows, Truth)))
    /\ UNCHANGED <<tr, evTimer, up, rq, hsl, ip, fd, post, nChanges, nIdx, nTicks, nDrops, seen>>

----------------------------------------------------------------------------
\* ===== the device computer's copy of the host's list (HostSessionList) =====

\* A delta is applied only against the version the copy holds.
BaseOk(h, b) == h = b
\* HostSessionList.stale() with no read under way: the next ask reads the host, and the windows are told (a bare event).
MarkStale(d) == dstale' = [dstale EXCEPT ![d] = TRUE] /\ ip' = [ip EXCEPT ![d] = Append(@, BareMsg)]
\* A change the copy cannot apply (a missed version, or a bare event) and no read under way.
HslGap(d) == MarkStale(d)
\* The link is back: the copy may have missed changes.
LinkBack(d) == MarkStale(d)
\* The applied list is no fresher than the copy it replaces (F4, fixed 30 Oct 2026): a stale copy stays stale until a read.
StaleAfterSet(st) == st

\* @code src/main/remote/host-session-list.ts:91-95 hostChanged validates the delta and decorates its rows.
\* @code src/main/remote/devices.ts:1144-1146 An online host notice reaches hostChanged.
\* @code native/momo/crates/core/src/hub/session_list.rs:510-551 host_changed admits, ignores, records or invalidates. Applying a delta preserves freshness (F4).
\* @code native/momo/crates/core/src/hub/session_list.rs:398-409 stale advances the generation and sends the gap notification.
\* @code src/main/remote/host-session-list.ts:54-60 A gap advances the connection and tells the windows.
HostEvent(d, i) ==
    /\ (~Busy \/ rp[d] # NoMsg)
    /\ EvOk(lk[d], i, LinkMode) /\ Len(ip[d]) + 2 <= MaxCh
    /\ LET m == lk[d][i]
           isD == m.kind = "delta"
           apply == isD /\ dv[d] > 0 /\ BaseOk(hver[d], m.base)
           have == isD /\ ~apply /\ hver[d] = m.ver
           reading == ~apply /\ ~have /\ drd[d] # "none"
           nr == Apply(drows[d], m.upd)
       IN /\ lk' = [lk EXCEPT ![d] = Drop(lk[d], i)]
          /\ IF apply
                THEN /\ hver' = [hver EXCEPT ![d] = m.ver]
                     /\ dstale' = [dstale EXCEPT ![d] = StaleAfterSet(dstale[d])]
                     /\ goneD' = [goneD EXCEPT ![d] = @ \cup Dropped(drows[d], nr)]
                     /\ IF nr = drows[d]
                           THEN UNCHANGED <<dv, drows, ip>>
                           ELSE /\ dv' = [dv EXCEPT ![d] = @ + 1]
                                /\ drows' = [drows EXCEPT ![d] = nr]
                                /\ ip' = [ip EXCEPT ![d] = Append(@, DeltaMsg(dv[d], dv[d] + 1, Diff(drows[d], nr)))]
                     /\ Tag(d, "hslApply")
                     /\ UNCHANGED <<drd, ann, rp>>
                ELSE IF have
                THEN UNCHANGED <<hsl, ip, seen>>
                ELSE IF reading
                THEN /\ ann' = [ann EXCEPT ![d] = IF isD THEN m.ver ELSE @]
                     /\ Tag(d, "hslNote")
                     /\ UNCHANGED <<dv, drows, dstale, drd, hver, goneD, ip, rp>>
                ELSE /\ HslGap(d)
                     /\ Tag(d, "hslGap")
                     /\ UNCHANGED <<dv, drows, drd, hver, ann, goneD, rp>>
    /\ UNCHANGED <<tr, an, hs, up, rq, fd, post, cn>>

\* FrameReader.push delivers the core frames in one stdout chunk synchronously. A read's `await` continues only
\* after that loop: the reply's frame resolves the read's promise (HostReplyArrive), the frames behind it in that chunk
\* run (HostEvent: a delta of the held version applies), and only then the read continues (HostReplyResume). The model lets any
\* number of events run between the two (a superset of the frames of one drain).
\* @code native/momo/crates/remote/src/remote/link.rs:543-605 drain: the core opens a link's frames in order and hands each to main as one event, through the one writer (a frame the router takes is not handed on)
\* @code src/main/core/process.ts:179-216 FrameReader.push delivers every frame of a chunk before any promise continues.
\* @code src/main/remote/client.ts:253-264 route dispatches a core reply or notice synchronously to the client.
\* @code native/momo/crates/remote/src/remote/devices/client.rs:1414-1445 Client::route: the reply's res answers main's call inside the drain (remote.client.answer on the same writer), before the frames behind it
\* @code src/main/remote/client.ts:492-501 answered resolves or rejects the pending sessions.list request.
HostReplyArrive(d, i) ==
    /\ ~Busy
    /\ RepOk(lk[d], i, LinkMode) /\ lk[d][i].kind = "reply" /\ rp[d] = NoMsg /\ Len(ip[d]) + 3 <= MaxCh
    /\ lk' = [lk EXCEPT ![d] = Drop(lk[d], i)]
    /\ rp' = [rp EXCEPT ![d] = lk[d][i]]
    /\ UNCHANGED <<tr, an, hs, up, rq, dv, drows, dstale, drd, hver, ann, goneD, ip, fd, post, cn, seen>>

\* An answer older than the version the copy holds is not taken (a change of that version applied between the answer's arrival
\* and the read's continuation): the read gives the copy it found.
ReplyBehind(h, v) == h > 0 /\ v < h

\* @code native/momo/crates/core/src/hub/session_list.rs:460-508 read rejects a superseded generation or keeps newer rows (F7). finish_read checks outstanding announcements.
\* @code native/momo/crates/remote/src/remote/devices/notices.rs:428-447 older_version compares versions within an epoch.
\* @code src/main/session-list-share.ts:172-177 A pending invalidation queues stale after publication.
\* @code src/main/session-list-share.ts:71-88 The client mirrors the publication before notifying its windows.
\* @code src/main/session-list-share.ts:115-129 current waits for the requested generation.
HostReplyResume(d) ==
    /\ rp[d].kind = "reply"
    /\ LET m == IF ReplyBehind(hver[d], rp[d].ver) THEN ReplyMsg(hver[d], drows[d]) ELSE rp[d]
           late == ann[d] > 0 /\ m.ver < ann[d]
           before == dv[d] > 0
           chg == before /\ m.rows # drows[d]
           q1 == IF late THEN Append(ip[d], BareMsg) ELSE ip[d]
           q2 == IF chg THEN Append(q1, DeltaMsg(dv[d], dv[d] + 1, Diff(drows[d], m.rows))) ELSE q1
           dv2 == IF ~before THEN 1 ELSE IF chg THEN dv[d] + 1 ELSE dv[d]
       IN /\ rp' = [rp EXCEPT ![d] = NoMsg]
          /\ hver' = [hver EXCEPT ![d] = m.ver]
          /\ drd' = [drd EXCEPT ![d] = "none"] /\ ann' = [ann EXCEPT ![d] = 0]
          /\ dstale' = [dstale EXCEPT ![d] = late \/ (drd[d] = "dirty" /\ dstale[d])]
          /\ dv' = [dv EXCEPT ![d] = dv2] /\ drows' = [drows EXCEPT ![d] = m.rows]
          /\ goneD' = [goneD EXCEPT ![d] = @ \cup Dropped(drows[d], m.rows)]
          /\ ip' = [ip EXCEPT ![d] = Append(q2, ReplyMsg(dv2, m.rows))]
    /\ UNCHANGED <<tr, an, hs, lkv, fd, post, cn, seen>>

----------------------------------------------------------------------------
\* ===== the link =====

\* The connection drops: what was in flight is lost, a read of the host fails (and so does the window's ask).
\* @code src/main/remote/client.ts:525-546 told: an offline state drops the link.
\* @code native/momo/crates/remote/src/remote/devices/client.rs:951-981 Client::dropped: offline is told, then each of main's pending requests fails remote_offline (remote.client.answer).
\* @code src/main/remote/devices.ts:1016-1028 The state handler returns when the link is not online.
\* @code src/main/session-list-share.ts:161-177 A failed scan reports its generation and releases its waiting readers.
LinkDrop(d) ==
    /\ ~Busy
    /\ up[d] /\ nDrops < MaxDrops /\ Len(ip[d]) + 2 <= MaxCh
    /\ up' = [up EXCEPT ![d] = FALSE] /\ lk' = [lk EXCEPT ![d] = <<>>] /\ rq' = [rq EXCEPT ![d] = FALSE]
    /\ nDrops' = nDrops + 1
    /\ IF drd[d] # "none"
          THEN LET late == ann[d] > 0 /\ hver[d] > 0 /\ hver[d] < ann[d]
               IN /\ drd' = [drd EXCEPT ![d] = "none"] /\ ann' = [ann EXCEPT ![d] = 0]
                  /\ dstale' = [dstale EXCEPT ![d] = @ \/ late]
                  /\ ip' = [ip EXCEPT ![d] = Append(IF late THEN Append(@, BareMsg) ELSE @, ErrMsg)]
          ELSE UNCHANGED <<drd, ann, dstale, ip>>
    /\ UNCHANGED <<tr, an, hs, dv, drows, hver, rp, goneD, fd, post, nChanges, nIdx, nTicks, nForeign, seen>>

\* The link is back: the copy may have missed changes, so it is stale (the windows are told).
\* @code src/main/remote/devices.ts:1046-1049 On reconnect the state handler calls link.sessions.stale().
LinkUp(d) ==
    /\ ~Busy
    /\ ~up[d] /\ Len(ip[d]) + 1 <= MaxCh
    /\ up' = [up EXCEPT ![d] = TRUE]
    /\ LinkBack(d)
    /\ UNCHANGED <<tr, an, hs, lk, rq, dv, drows, drd, hver, ann, rp, goneD, fd, post, cn, seen>>

----------------------------------------------------------------------------
\* ===== the window's feed (session-list.ts) =====

\* What the window asks of the device computer's copy (`sessions.listShared` -> HostSessionList.current()): the copy when it is
\* current, else one read of the host (a failed link answers an error at once).
AskStarts(d) == ~(dv[d] > 0 /\ ~dstale[d]) /\ up[d]
AskOut(d, q) ==
    IF dv[d] > 0 /\ ~dstale[d] THEN Append(q, ReplyMsg(dv[d], drows[d]))
    ELSE IF ~up[d] THEN Append(q, ErrMsg) ELSE q
\* Ghost: an answer that must show what the device's request did and does not.
Violates(c, rows) ==
    /\ c[1] # "none"
    /\ IF c[1] = "ren" THEN rows[c[2]] # NoRow /\ rows[c[2]].j < c[3] ELSE rows[c[2]] # NoRow

\* @code src/renderer/stores/session-list.ts:248-261 refresh queues another read when busy; otherwise the global feed asks for the numbered list.
\* @code src/main/remote/devices.ts:679-683 hostSessions calls the link's HostSessionList.current().
\* `nd`: what a delete, rename or move just done through this device needs the next ask to show (NoNeed: nothing new).
RefreshFx(d, nd) ==
    LET n == IF nd # NoNeed THEN nd ELSE need[d]
    IN IF fin[d]
          THEN /\ fq' = [fq EXCEPT ![d] = TRUE] /\ need' = [need EXCEPT ![d] = n]
               /\ UNCHANGED <<fin, ip, drd, rq, chk>>
          ELSE /\ fin' = [fin EXCEPT ![d] = TRUE] /\ UNCHANGED fq
               /\ chk' = [chk EXCEPT ![d] = n] /\ need' = [need EXCEPT ![d] = NoNeed]
               /\ ip' = [ip EXCEPT ![d] = AskOut(d, @)]
               /\ drd' = [drd EXCEPT ![d] = IF AskStarts(d) THEN "clean" ELSE @]
               /\ rq' = [rq EXCEPT ![d] = IF AskStarts(d) THEN TRUE ELSE @]

\* The feed's view after `accept`: the rows it reconciles to (reconcile keeps a row object only when sameRow, so the content is the answer's).
SetShow(d, new) == fshow' = [fshow EXCEPT ![d] = new]

\* @code src/renderer/stores/session-list.ts:324-344 onSessionsChanged notes, applies, ignores or debounces the change.
FeedEvent(d, i) ==
    /\ ~Busy
    /\ EvOk(ip[d], i, IpcMode)
    /\ LET m == ip[d][i]
           isD == m.kind = "delta"
           noted == isD /\ fin[d]
           apply == isD /\ ~noted /\ FeedBaseOk(fv[d], m.base)
           have == isD /\ ~noted /\ ~apply /\ fv[d] = m.ver
       IN /\ ip' = [ip EXCEPT ![d] = Drop(@, i)]
          /\ IF noted
                THEN /\ fann' = [fann EXCEPT ![d] = m.ver] /\ Tag(d, "feedNote")
                     /\ UNCHANGED <<fv, frows, fshow, goneF, fdeb>>
                ELSE IF apply
                THEN /\ fv' = [fv EXCEPT ![d] = m.ver] /\ frows' = [frows EXCEPT ![d] = Apply(frows[d], m.upd)]
                     /\ SetShow(d, Apply(frows[d], m.upd))
                     /\ goneF' = [goneF EXCEPT ![d] = @ \cup Dropped(frows[d], Apply(frows[d], m.upd))]
                     /\ Tag(d, "feedApply")
                     /\ UNCHANGED <<fann, fdeb>>
                ELSE IF have
                THEN /\ UNCHANGED <<fv, frows, fshow, goneF, fann, fdeb, seen>>
                ELSE /\ FeedGap(d)
                     /\ Tag(d, "feedGap")
                     /\ UNCHANGED <<fv, frows, fshow, goneF, fann>>
    /\ UNCHANGED <<tr, an, hs, lkv, hsl, fin, fq, fret, need, chk, bad, post, cn>>

\* @code src/renderer/stores/session-list.ts:263-280 A current-generation answer replaces the feed copy and can queue another read.
\* @code src/renderer/stores/session-list.ts:296-311 The current generation's finally runs the queued refresh.
FeedReply(d, i) ==
    /\ ~Busy
    /\ RepOk(ip[d], i, IpcMode) /\ ip[d][i].kind = "reply" /\ Len(ip[d]) + 1 <= MaxCh
    /\ LET m == ip[d][i]
           raced == FeedRaced(fann[d], m.ver)
           again == fq[d] \/ raced
       IN /\ fv' = [fv EXCEPT ![d] = m.ver] /\ frows' = [frows EXCEPT ![d] = m.rows]
          /\ SetShow(d, m.rows) /\ goneF' = [goneF EXCEPT ![d] = @ \cup Dropped(frows[d], m.rows)]
          /\ fann' = [fann EXCEPT ![d] = 0] /\ fq' = [fq EXCEPT ![d] = FALSE]
          /\ fin' = [fin EXCEPT ![d] = again]
          /\ bad' = [bad EXCEPT ![d] = @ \/ Violates(chk[d], m.rows)]
          /\ chk' = [chk EXCEPT ![d] = IF again THEN need[d] ELSE NoNeed]
          /\ need' = [need EXCEPT ![d] = IF again THEN NoNeed ELSE need[d]]
          /\ IF raced THEN Tag(d, "feedRaced") ELSE UNCHANGED seen
          /\ IF again
                THEN /\ ip' = [ip EXCEPT ![d] = AskOut(d, Drop(@, i))]
                     /\ drd' = [drd EXCEPT ![d] = IF AskStarts(d) THEN "clean" ELSE @]
                     /\ rq' = [rq EXCEPT ![d] = IF AskStarts(d) THEN TRUE ELSE @]
                ELSE /\ ip' = [ip EXCEPT ![d] = Drop(@, i)] /\ UNCHANGED <<drd, rq>>
    /\ UNCHANGED <<tr, an, hs, up, lk, dv, drows, dstale, hver, ann, rp, goneD, fdeb, fret, post, nChanges, nIdx, nTicks, nDrops, nForeign>>

\* @code src/renderer/stores/session-list.ts:281-311 A current-generation failure sets an error and a retry while held; finally runs any queued refresh.
FeedErr(d, i) ==
    /\ ~Busy
    /\ RepOk(ip[d], i, IpcMode) /\ ip[d][i].kind = "err" /\ Len(ip[d]) + 1 <= MaxCh
    /\ LET again == fq[d]
       IN /\ fret' = [fret EXCEPT ![d] = TRUE]
          /\ fann' = [fann EXCEPT ![d] = 0] /\ fq' = [fq EXCEPT ![d] = FALSE]
          /\ fin' = [fin EXCEPT ![d] = again]
          /\ chk' = [chk EXCEPT ![d] = IF again THEN need[d] ELSE NoNeed]
          /\ need' = [need EXCEPT ![d] = IF again THEN NoNeed ELSE need[d]]
          /\ IF again
                THEN /\ ip' = [ip EXCEPT ![d] = AskOut(d, Drop(@, i))]
                     /\ drd' = [drd EXCEPT ![d] = IF AskStarts(d) THEN "clean" ELSE @]
                     /\ rq' = [rq EXCEPT ![d] = IF AskStarts(d) THEN TRUE ELSE @]
                ELSE /\ ip' = [ip EXCEPT ![d] = Drop(@, i)] /\ UNCHANGED <<drd, rq>>
    /\ UNCHANGED <<tr, an, hs, up, lk, dv, drows, dstale, hver, ann, rp, goneD, fv, frows, fshow, goneF, fdeb, bad, post, cn, seen>>

\* @code src/renderer/stores/session-list.ts:234-245 The debounce timer calls refresh().
FeedDebFire(d) ==
    /\ ~Busy
    /\ fdeb[d] /\ Len(ip[d]) + 1 <= MaxCh
    /\ fdeb' = [fdeb EXCEPT ![d] = FALSE]
    /\ RefreshFx(d, NoNeed)
    /\ UNCHANGED <<tr, an, hs, up, lk, dv, drows, dstale, hver, ann, rp, goneD, fv, frows, fshow, goneF, fann, fret, bad, post, cn, seen>>

\* @code src/renderer/stores/session-list.ts:288-293 The retry timer of a failed read calls refresh().
FeedRetry(d) ==
    /\ ~Busy
    /\ fret[d] /\ Len(ip[d]) + 1 <= MaxCh
    /\ fret' = [fret EXCEPT ![d] = FALSE]
    /\ RefreshFx(d, NoNeed)
    /\ UNCHANGED <<tr, an, hs, up, lk, dv, drows, dstale, hver, ann, rp, goneD, fv, frows, fshow, goneF, fann, fdeb, bad, post, cn, seen>>

\* A device's delete, rename or move: main answered after the host did, and marked the device computer's copy stale (a bare event goes to the windows) ...
\* @code src/main/ipc.ts:858-869 deleteStoredSession calls hostSessionsStale after sessions.delete answers.
\* @code src/main/ipc.ts:2936-2942 SESSIONS_RENAME calls hostSessionsStale after the rename.
\* @code src/main/ipc.ts:2955-2963 SESSIONS_MOVE calls hostSessionsStale after the move.
\* @code src/main/remote/devices.ts:693-695 hostSessionsStale calls HostSessionList.stale().
PostMain(d) ==
    /\ ~Busy
    /\ post[d][1] = "main" /\ Len(ip[d]) + 1 <= MaxCh
    /\ post' = [post EXCEPT ![d] = <<"feed", post[d][2], post[d][3]>>]
    /\ dstale' = [dstale EXCEPT ![d] = PostStale(dstale[d])] /\ drd' = [drd EXCEPT ![d] = IF @ = "clean" THEN "dirty" ELSE @]
    /\ ip' = [ip EXCEPT ![d] = Append(@, BareMsg)]
    /\ UNCHANGED <<tr, an, hs, lkv, dv, drows, hver, ann, rp, goneD, fd, cn, seen>>

\* ... and the window's feed continues: a delete drops the row from the rows it shows, then it reads again.
\* @code src/renderer/stores/session-list.ts:373-412 deleteSession calls forgetSession for each feed; its generation reset is not modeled (see CORRESPONDENCE.md, F6).
\* @code src/renderer/stores/session-list.ts:413-423 renameSession updates the displayed title and calls refresh().
PostFeed(d) ==
    /\ ~Busy
    /\ post[d][1] = "feed" /\ Len(ip[d]) + 1 <= MaxCh
    /\ post' = [post EXCEPT ![d] = <<"none", "none", NoS>>]
    /\ IF post[d][2] = "del"
          THEN SetShow(d, [fshow[d] EXCEPT ![post[d][3]] = NoRow])
          ELSE UNCHANGED fshow
    /\ RefreshFx(d, <<post[d][2], post[d][3], IF Listed(idx, post[d][3]) THEN idx[post[d][3]] ELSE 0>>)
    /\ UNCHANGED <<tr, an, hs, up, lk, dv, drows, dstale, hver, ann, rp, goneD, fv, frows, goneF, fann, fdeb, fret, bad, cn, seen>>

----------------------------------------------------------------------------
Quiescent ==
    /\ pendReg = {} /\ ~evTimer
    /\ \A d \in Devices :
          /\ up[d] /\ lk[d] = <<>> /\ ip[d] = <<>> /\ ~rq[d] /\ drd[d] = "none" /\ rp[d] = NoMsg
          /\ ~fin[d] /\ ~fq[d] /\ ~fdeb[d] /\ ~fret[d] /\ post[d][1] = "none"
Terminated == Quiescent /\ UNCHANGED vars

\* A reply that arrived (its promise resolved) is continued by the microtask that follows the synchronous drain: until then only
\* the frames of that drain run on this computer (HostEvent of that computer, then HostReplyResume), nothing else (a timer, an
\* IPC message, the socket's close and every other computer's work are other tasks): every other action has `~Busy`.
Next == \/ \E t \in Tabs, s \in Sessions : Open(t, s) \/ Switch(t, s)
        \/ \E t \in Tabs : Close(t)
        \/ \E t \in WinTabs : IdChange(t)
        \/ \E t \in WinTabs, s \in Sessions : Reregister(t, s)
        \/ Record
        \/ Tick
        \/ \E s \in Sessions : IdxCreate(s)
        \/ \E s \in Sessions, by \in Devices \cup {"host"} : IdxBump(s, by) \/ IdxDelete(s, by)
        \/ \E s, t \in Sessions, by \in Devices \cup {"host"} : IdxMove(s, t, by)
        \/ HostChanged \/ ForeignRead
        \/ \E d \in Devices : HostRequest(d) \/ HostReplyResume(d) \/ FeedDebFire(d) \/ FeedRetry(d) \/ PostMain(d) \/ PostFeed(d) \/ LinkDrop(d) \/ LinkUp(d)
        \/ \E d \in Devices, i \in 1..MaxCh :
              HostEvent(d, i) \/ HostReplyArrive(d, i) \/ FeedEvent(d, i) \/ FeedReply(d, i) \/ FeedErr(d, i)
        \/ Terminated

Spec == Init /\ [][Next]_vars /\ WF_vars(HostChanged)
        /\ \A d \in Devices :
              WF_vars(HostRequest(d)) /\ WF_vars(FeedDebFire(d)) /\ WF_vars(FeedRetry(d)) /\ WF_vars(LinkUp(d))
              /\ WF_vars(PostMain(d)) /\ WF_vars(PostFeed(d))
              /\ WF_vars(\E i \in 1..MaxCh : HostEvent(d, i)) /\ WF_vars(\E i \in 1..MaxCh : HostReplyArrive(d, i)) /\ WF_vars(HostReplyResume(d))
              /\ WF_vars(\E i \in 1..MaxCh : FeedEvent(d, i)) /\ WF_vars(\E i \in 1..MaxCh : FeedReply(d, i))
              /\ WF_vars(\E i \in 1..MaxCh : FeedErr(d, i))
        /\ \A t \in WinTabs, s \in Sessions : WF_vars(Reregister(t, s))

----------------------------------------------------------------------------
\* ===== Properties (protocol level, frozen: formal/session-listing/Properties.md) =====

\* Once events settle, each window's rows say what the host's tabs hold (heldOnHost) ...
HeldConverges == Quiescent => \A d \in Devices : HeldRows(fshow[d]) = HeldRows(Truth)
\* ... and who opened what (openedBySession) ...
OpenersConverge == Quiescent => \A d \in Devices : OpenRows(fshow[d]) = OpenRows(Truth)
\* ... and every row: the window lists exactly the host's list, whatever order the messages came in.
ListConverges == Quiescent => \A d \in Devices : fshow[d] = Truth
\* A session the host deleted (or moved away) and a receiver's copy dropped never comes back in that copy: not in the device
\* computer's copy of the host's list, not in the window's numbered copy.
NoReappear ==
    \A d \in Devices :
        /\ \A s \in goneD[d] : drows[d][s] = NoRow
        /\ \A s \in goneF[d] : frows[d][s] = NoRow
\* The ask a window makes after a device's delete, rename or move through the host shows it: main marked the copy stale, so the
\* answer is not the copy from before (the host publishes that change only after its debounce).
FreshAfterRequest == \A d \in Devices : ~bad[d]
\* A window has at most one ask at the device computer's copy: a read of the host under way is that ask.
OneAsk == \A d \in Devices : drd[d] # "none" => fin[d]
\* No copy holds a version with other rows than the host numbered that version: a delta was never applied against another base.
SameVersionSameRows ==
    \A d \in Devices :
        /\ (hver[d] > 0 /\ hver[d] = hv) => drows[d] = hrows
        /\ (dv[d] > 0 /\ fv[d] = dv[d]) => frows[d] = drows[d]

\* Sanity (must FAIL): a window can show a held row and an opener row, hide a deleted one, and the delta path is used.
NeverHeld == \A d \in Devices : HeldRows(fshow[d]) = {}
NeverOpener == \A d \in Devices : OpenRows(fshow[d]) = {}
NoHslApply == \A d \in Devices : "hslApply" \notin seen[d]
NoHslGap == \A d \in Devices : "hslGap" \notin seen[d]
NoHslNote == \A d \in Devices : "hslNote" \notin seen[d]
NoFeedApply == \A d \in Devices : "feedApply" \notin seen[d]
NoFeedGap == \A d \in Devices : "feedGap" \notin seen[d]
NoFeedNote == \A d \in Devices : "feedNote" \notin seen[d]
NoFeedRaced == \A d \in Devices : "feedRaced" \notin seen[d]
NeverGone == \A d \in Devices : goneD[d] = {} /\ goneF[d] = {}
=============================================================================
