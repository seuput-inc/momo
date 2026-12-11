/**
 * Terminal operations against the stock helper's PTYs (stock `PtySession`), shared by this
 * machine's Terminal IPC (`ipc.ts`) and a paired device's tab served here (`remote/host-services.ts`).
 */
import operations from "../../../native/momo/crates/core/src/ipc/terminal-operations.json";
import type { TerminalOperation, TerminalRead, TerminalSnapshot } from "../../shared/terminal-types";
import { stockHelperRequest } from "../stock-helper";
import { restoreTerminals, terminalsQuitting, watchTerminalHistory } from "./history";

// The core admits page IPC against the same contract. A paired host validates synchronously here
// before binding its PTY, including requests from devices running an earlier Momo.
function validField(
	rule: (typeof operations.fields)[keyof typeof operations.fields],
	value: unknown,
	trusted: boolean,
): boolean {
	if (typeof rule === "object") {
		if ("integer" in rule)
			return (
				typeof value === "number" &&
				Number.isInteger(value) &&
				value >= rule.integer.min &&
				value <= rule.integer.max
			);
		return typeof value === "string" && value.length >= rule.text.min && value.length <= rule.text.max;
	}
	if (rule === "string") return typeof value === "string";
	if (!value || typeof value !== "object") return false;
	if (rule === "object") return true;
	if (rule === "offsets") return Object.values(value).every(n => Number.isSafeInteger(n) && n >= 0);
	return (
		rule === "trustedProgram" &&
		trusted &&
		"path" in value &&
		typeof value.path === "string" &&
		"args" in value &&
		Array.isArray(value.args) &&
		value.args.every(arg => typeof arg === "string")
	);
}

function validOperation(value: TerminalOperation, trusted: boolean): boolean {
	if (
		!value ||
		typeof value !== "object" ||
		typeof value.action !== "string" ||
		!Object.hasOwn(operations.actions, value.action)
	)
		return false;
	return operations.actions[value.action].every(field => {
		const optional = field.startsWith("?");
		const key = (optional ? field.slice(1) : field) as keyof typeof operations.fields;
		const member: unknown = (value as Record<string, unknown>)[key];
		return (optional && member === undefined) || validField(operations.fields[key], member, trusted);
	});
}

export function validTerminalOperation(value: TerminalOperation): boolean {
	return validOperation(value, true);
}

export function validPageOperation(value: TerminalOperation): boolean {
	return validOperation(value, false);
}

type TerminalOwner = string | { deviceId: string; rtab: string };

/** Bumped at each disposal of an owner's terminals: a request that was on its way then must not leave one (P89). */
const generations = new Map<string, number>();
/** Each owner's restore of its saved terminals, run once before its first request in this launch. */
const restoring = new Map<string, Promise<void>>();

const ownerKey = (owner: TerminalOwner) => (typeof owner === "string" ? owner : `peer:${owner.deviceId}:${owner.rtab}`);

/**
 * One operation on `owner`'s terminals, a new one started in `cwd` with `env` over the worker's own (the control
 * socket's variables, `controlEnv`, the same for a tab run for another device). `session`
 * is a window tab's session file (null: none yet), which keeps its terminals across a restart (`history.ts`).
 */
export async function terminalRequest(
	owner: TerminalOwner,
	cwd: string,
	operation: TerminalOperation,
	env: Record<string, string>,
	viewer?: number,
	session?: string | null,
): Promise<TerminalSnapshot[]> {
	if (!validTerminalOperation(operation)) throw new Error("Invalid terminal operation");
	const key = ownerKey(owner);
	const generation = generations.get(key) ?? 0;
	// The owner's terminals were let go while this was on its way (its tab closed while the worker started or its
	// history came back): whatever it restored or created goes too.
	const closed = () => {
		if ((generations.get(key) ?? 0) === generation) return false;
		disposeTerminals(owner);
		return true;
	};
	if (typeof owner === "string" && session) {
		let restore = restoring.get(owner);
		if (!restore) {
			restore = restoreTerminals(owner, cwd, env, session);
			restoring.set(owner, restore);
		}
		await restore;
		if (closed()) return [];
		watchTerminalHistory();
	}
	// The worker reads "" as no session file: a JSON null would read as not said on its way through the core.
	const said = session === undefined ? undefined : (session ?? "");
	const method =
		viewer !== undefined
			? "terminal.pageRequest"
			: operation.action === "create" && operation.shell
				? "terminal.create"
				: typeof owner === "string"
					? "terminal.request"
					: "terminal.peerRequest";
	const result = await stockHelperRequest<TerminalSnapshot[]>(
		method,
		viewer !== undefined
			? { owner, cwd, operation, env, viewer, now: Date.now(), session: said }
			: { owner, cwd, operation, env, session: said },
	);
	return closed() ? [] : result;
}

export function readTerminalOutput(owner: TerminalOwner, cwd: string, read: TerminalRead): Promise<string | null> {
	return stockHelperRequest(typeof owner === "string" ? "terminal.request" : "terminal.peerRequest", {
		owner,
		cwd,
		operation: { action: "list" },
		read,
	});
}

/**
 * Ends `owner`'s terminals; the worker's reader removes their saved history (scrollback can hold secrets). During a
 * quit nothing is ended here: the terminals end with the worker and keep their history for the next launch.
 */
export function disposeTerminals(owner: TerminalOwner): void {
	if (terminalsQuitting()) return;
	const key = ownerKey(owner);
	generations.set(key, (generations.get(key) ?? 0) + 1);
	void stockHelperRequest(typeof owner === "string" ? "terminal.dispose" : "terminal.peerDispose", { owner }).catch(
		() => {},
	);
}
