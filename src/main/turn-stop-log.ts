/**
 * One runtime-log line (source `turn-stop`) for every Stop that reaches an omp. The core's `logs.turnStop`
 * (crates/services/src/logs/turn_stop.rs) decides who asked and writes the line; main hands it what it knows: a Stop it
 * issued itself (`recordTurnStop`), or where a dispatcher received one and the command's origin (`dispatchedCommand`).
 * Electron-free: index.ts points it at the core.
 */
import type { RpcCommand, StopOrigin } from "../shared/rpc-types";

type StopCommand = Extract<RpcCommand, { type: "abort" | "abort_and_prompt" | "abort_and_restore_queue" }>;

/** The stock RPC commands that end the running turn; such a turn is never continued (`noteStopped`). */
export const STOP_COMMANDS: Record<string, true> = {
	abort: true,
	abort_and_prompt: true,
	abort_and_restore_queue: true,
};

export function isStopCommand(command: RpcCommand): command is StopCommand {
	return STOP_COMMANDS[command.type] === true;
}

/** Who sent a Stop. The first four come through a command dispatcher; the rest are parts of main that stop a turn. */
export type TurnStopBy =
	| "window"
	| "web-device"
	| "desktop-device"
	| "agent-control"
	| "autopilot"
	| "desktop-slot"
	| "quit"
	| "turn-resume"
	/** "Stop and delete" of a session whose delete a running turn refused (sidebar, `sessions:stop`). */
	| "session-delete"
	/** The Stop of a routine's run that woke a session (`ScheduleService`, agent-control `wakeSession`). */
	| "schedule";

export interface TurnStop {
	command: string;
	tab: string;
	/** The session file (only its name is logged); looked up by tab when left out. */
	session?: string;
	by: TurnStopBy;
	/** The renderer control (`StopSurface`), or why a part of main stopped the turn. */
	surface?: string;
	/** The asking window's routing id (a paired web device's window is negative). */
	window?: number;
	/** The paired device that asked: a web device, or a desktop device whose tab runs here. */
	device?: string;
	/** The tab whose request led to this Stop: an Momo control tool's caller, or the Autopilot run of a child. */
	caller?: string;
	/** The paired host the tab runs on: the host logs the Stop again on its side. */
	host?: string;
	/** The IPC channel a dispatched Stop came in on, when it named no surface. */
	channel?: string;
}

/** What main knows of one Stop: a Stop it issued names `by`; a dispatched one carries its site and origin. */
export type TurnStopFacts =
	| TurnStop
	| (Omit<StopSite, "tab"> & { command: string; tab: string; origin?: StopOrigin; by?: undefined });

export interface TurnStopSink {
	write(stop: TurnStopFacts): void;
	sessionOf(tab: string): string | undefined;
}

let sink: TurnStopSink | null = null;

/** Where `recordTurnStop` writes (index.ts: the core's `logs.turnStop`); null stops it. */
export function setTurnStopLog(next: TurnStopSink | null): void {
	sink = next;
}

export function recordTurnStop(stop: TurnStopFacts): void {
	if (sink) sink.write({ ...stop, session: stop.session ?? sink.sessionOf(stop.tab) });
}

/** Where a dispatcher received a command. `peer`: on a host, the paired desktop device that sent it. */
export interface StopSite {
	tab: string;
	session?: string;
	window?: number;
	webDevice?: string;
	peer?: string;
	/** The tab runs on this paired host: the command goes there with its origin, and the host logs it too. */
	host?: string;
	channel?: string;
}

/**
 * A dispatcher's view of one command: a Stop is logged with where it came in and its `origin` (the core decides who
 * asked) and comes back without its origin, unless it goes on to a paired host, which reads and logs it itself. Any
 * other command comes back as it is.
 */
export function dispatchedCommand(command: RpcCommand, site: StopSite): RpcCommand {
	if (!isStopCommand(command)) return command;
	const { origin } = command;
	recordTurnStop({ ...site, command: command.type, origin });
	if (site.host || origin === undefined) return command;
	const { origin: _origin, ...rest } = command;
	return rest;
}
