------------------------- MODULE ShellExitReceipt -------------------------
EXTENDS Naturals, Sequences
CONSTANT KeepStdin
VARIABLE s
vars == <<s>>

Init ==
  /\ s = [mode |-> "boot", phase |-> "open", relaunchWanted |-> FALSE,
            relaunchSet |-> FALSE, queue |-> <<>>, code |-> 0,
            accepted |-> FALSE, answer |-> "none", stdin |-> "open",
            node |-> "alive", joined |-> FALSE, result |-> "none",
            launched |-> FALSE, prematureEOF |-> FALSE]

\* No Tauri counterpart: the shell has one run path (main.rs `run`), so this step only changes `mode`, which no
\* property reads. It is kept so the state space matches earlier runs.
StartCEF ==
  /\ s.mode = "boot" /\ ~s.accepted /\ s.result = "none"
  /\ s' = [s EXCEPT !.mode = "cef"]

\* @code src/main/shell-host/electron/app.ts:300-302 Relaunch is an earlier frame, if requested.
QueueRelaunch ==
  /\ s.phase = "open" /\ s.node = "alive" /\ s.result = "none"
  /\ ~s.relaunchWanted
  /\ s' = [s EXCEPT !.relaunchWanted = TRUE, !.queue = Append(@, "relaunch")]

\* @code src/main/shell-host/electron/app.ts:309-316 The quit guard is set before listeners and a reentrant exit does nothing.
\* @code src/main/shell-host/client.ts:149-153 The call writes the request before awaiting its result.
\* @code src/main/shell-host/client.ts:161-166 Events use the same write path.
\* @code src/main/shell-host/client.ts:187-199 Both frame types go to stream.write before waiting for drain.
RequestExit(c) ==
  /\ s.phase = "open" /\ s.node = "alive" /\ s.result = "none"
  /\ s' = [s EXCEPT !.phase = "requested", !.code = c,
                    !.queue = Append(@, "exit")]

\* @code native/momo/crates/tauri-shell/src/host.rs:304-321 The reader dispatches requests and events in FIFO order.
\* @code native/momo/crates/tauri-shell/src/node_host/wire.rs:177-191 The relaunch event stores the relaunch arguments on the reader thread.
ReadRelaunch ==
  /\ s.queue # <<>> /\ Head(s.queue) = "relaunch" /\ s.result = "none"
  /\ s' = [s EXCEPT !.queue = Tail(@), !.relaunchSet = TRUE]

\* @code native/momo/crates/tauri-shell/src/node_host/wire.rs:167-169 Requests go to the UI thread in the order the reader took them.
\* @code native/momo/crates/tauri-shell/src/main.rs:1477-1499 `app.exit` sets EXITING and terminates the quit chain before queueing its answer.
AcceptExit ==
  /\ s.queue # <<>> /\ Head(s.queue) = "exit" /\ s.result = "none"
  /\ s' = [s EXCEPT !.queue = Tail(@), !.accepted = TRUE, !.answer = "queued"]

\* @code native/momo/crates/tauri-shell/src/host.rs:287-302 The writer may deliver the queued answer later.
\* @code src/main/shell-host/client.ts:215-216 The dispatcher passes the answer to #answer.
\* @code src/main/shell-host/client.ts:235-252 The answer settles the pending call.
DeliverAnswer ==
  /\ s.answer = "queued" /\ s.node = "alive" /\ s.result = "none"
  /\ s' = [s EXCEPT !.answer = "received"]

\* @code src/main/shell-host/electron/app.ts:317-326 NodeExit is the receipt path; the rejection path also exits.
NodeExit ==
  /\ s.node = "alive" /\ s.answer = "received"
  /\ s' = [s EXCEPT !.node = "ended"]

\* @code native/momo/crates/tauri-shell/src/main.rs:1529-1557 After preview and cores settle, the accepted exit ends the Tauri event loop.
\* @code native/momo/crates/tauri-shell/src/main.rs:2285-2295 RunEvent::Exit stops Node.
\* @code native/momo/crates/tauri-shell/src/node_host/process.rs:122-139 Accepted exit holds stdin during the wait.
BeginStop ==
  /\ s.accepted /\ s.phase = "requested" /\ s.result = "none"
  /\ s' = [s EXCEPT !.phase = "stopping",
                    !.stdin = IF KeepStdin THEN "open" ELSE "closed"]

\* @code src/main/shell-host/electron/index.ts:196-215 EOF calls endMain, which exits with failure even if an answer is pending.
ObserveEOF ==
  /\ s.stdin = "closed" /\ s.node = "alive"
  /\ s' = [s EXCEPT !.node = "ended", !.prematureEOF = s.accepted /\ s.answer # "received"]

\* The process or its transport can die independently. Before EXITING this is failure.
UnexpectedDeath ==
  /\ s.node = "alive" /\ s.result = "none"
  /\ s' = [s EXCEPT !.node = "ended", !.result = IF s.accepted THEN "none" ELSE "failure"]

\* @code native/momo/crates/tauri-shell/src/node_host/process.rs:132-146 A grace timeout kills and waits for Node.
TimeoutKill ==
  /\ s.phase = "stopping" /\ s.node = "alive" /\ s.result = "none"
  /\ s' = [s EXCEPT !.node = "ended"]

\* @code native/momo/crates/tauri-shell/src/main.rs:2313-2325 Relaunch is spawned after run_return, so after stop has joined Node.
JoinAndFinalize ==
  /\ s.phase = "stopping" /\ s.node = "ended" /\ s.result = "none"
  /\ s' = [s EXCEPT !.joined = TRUE, !.phase = "done", !.result = "exit",
                    !.launched = s.relaunchSet]

TypeOK ==
  /\ s.mode \in {"boot", "cef"} /\ s.phase \in {"open", "requested", "stopping", "done"}
  /\ s.answer \in {"none", "queued", "received"} /\ s.node \in {"alive", "ended"}
  /\ s.stdin \in {"open", "closed"} /\ s.result \in {"none", "failure", "exit"}
  /\ s.code \in {0, 7} /\ s.queue \in Seq({"relaunch", "exit"})
  /\ Len(s.queue) <= 2

ReceiptAfterAcceptance == s.answer = "received" => s.accepted
RelaunchAfterJoin == s.launched => s.joined /\ s.node = "ended" /\ s.relaunchWanted /\ s.accepted
NoPrematureEOF == ~s.prematureEOF
FailureBeforeAcceptance == s.result = "failure" => ~s.accepted /\ ~s.launched

Next == StartCEF \/ QueueRelaunch \/ (\E c \in {0, 7}: RequestExit(c))
        \/ ReadRelaunch \/ AcceptExit \/ DeliverAnswer \/ NodeExit \/ BeginStop
        \/ ObserveEOF \/ UnexpectedDeath \/ TimeoutKill \/ JoinAndFinalize
Spec == Init /\ [][Next]_vars
=============================================================================
