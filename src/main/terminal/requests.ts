/**
 * Terminal operations against the stock helper's PTYs (stock `PtySession`) for a paired device's tab served here
 * (`remote/host-services.ts`) and the read-only reads of this computer's terminals (`local.ts`). This computer's own
 * page requests are the core's (`crates/core/src/ipc/terminal.rs`, `crates/services/src/terminal`).
 */
import operations from "../../../native/momo/crates/core/src/ipc/terminal-operations.json";
import type { TerminalOperation, TerminalRead, TerminalSnapshot } from "../../shared/terminal-types";
import { stockHelperRequest } from "../stock-helper";
import { terminalsQuitting } from "./history";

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

const ownerKey = (owner: TerminalOwner) => (typeof owner === "string" ? owner : `peer:${owner.deviceId}:${owner.rtab}`);

/**
 * One operation on `owner`'s terminals, a new one started in `cwd` with `env` over the worker's own (the control
 * socket's variables, `controlEnv`, the same for a tab run for another device).
 */
export async function terminalRequest(
	owner: TerminalOwner,
	cwd: string,
	operation: TerminalOperation,
	env: Record<string, string>,
): Promise<TerminalSnapshot[]> {
	if (!validTerminalOperation(operation)) throw new Error("Invalid terminal operation");
	const key = ownerKey(owner);
	const generation = generations.get(key) ?? 0;
	const method =
		operation.action === "create" && operation.shell
			? "terminal.create"
			: typeof owner === "string"
				? "terminal.request"
				: "terminal.peerRequest";
	const result = await stockHelperRequest<TerminalSnapshot[]>(method, { owner, cwd, operation, env });
	// The owner's terminals were let go while this was on its way: whatever it created goes too (P89).
	if ((generations.get(key) ?? 0) === generation) return result;
	disposeTerminals(owner);
	return [];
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
