/**
 * A running call's output as the core sends it to a page (`PageOutputs`, native/momo/crates/remote/src/remote/events/
 * slim.rs), turned back into the update the omp sent. Stock's bash, eval and task tools put the call's whole output so
 * far on every `tool_execution_update`, so the core sends a page each call's first update whole and every later one as
 * what follows the output the page holds: `partialResult.content = {"~output": {base, from, add}}`, where `base` is the
 * number of the update it continues, `from` where in that update's output the new one picks up and `add` what follows
 * (UTF-16 units, as a JavaScript string counts them). Every update the core numbered carries `"~seq"`.
 *
 * A page that missed an update (its stream was lost, it reloaded) holds another number than `base`: it leaves such an
 * update out instead of building on output it does not hold, and shows the call's output again with its next whole
 * update. Events the core did not number pass as they are.
 *
 * What a page holds goes with the call (its end), with the run (a terminal `agent_end`) and with the tab: one the page
 * closed or left (`forget`), one its window's tab list no longer names (`retain`), so a tab gone mid-call, or with an
 * omp that ended without `agent_end`, keeps nothing for the page's life.
 */

/** The key of an update that numbers its output (`OUTPUT_SEQ` in slim.rs). */
export const OUTPUT_SEQ = "~seq";
/** The key that stands for `content` in an update that continues the last one (`OUTPUT` in refs.rs). */
export const OUTPUT_DELTA = "~output";

/** More running calls than any tab has: past it a tab's held outputs are all forgotten (the core keeps 256). */
const CALLS_KEPT = 1024;

interface Held {
	seq: number;
	text: string;
}

interface OutputDelta {
	base: number;
	from: number;
	add: string;
}

type Wire = Record<string, unknown>;

function isRecord(value: unknown): value is Wire {
	return typeof value === "object" && value !== null && !Array.isArray(value);
}

function outputDelta(content: unknown): OutputDelta | null {
	if (!isRecord(content)) return null;
	const delta = content[OUTPUT_DELTA];
	if (!isRecord(delta)) return null;
	const { base, from, add } = delta;
	if (typeof base !== "number" || typeof from !== "number" || from < 0 || typeof add !== "string") return null;
	return { base, from, add };
}

/** The text of an update whose output is one text block. */
function outputText(partial: unknown): string | null {
	if (!isRecord(partial) || !Array.isArray(partial.content) || partial.content.length !== 1) return null;
	const [block] = partial.content;
	return isRecord(block) && block.type === "text" && typeof block.text === "string" ? block.text : null;
}

function withoutSeq(event: Wire): Wire {
	const { [OUTPUT_SEQ]: _seq, ...rest } = event;
	return rest;
}

/** Left out of the batch: an update continuing output this page does not hold. */
const UNREBUILT = Symbol("unrebuilt");

/** One page's rebuilder: what it holds of each tab's running calls. */
export class ToolOutputRestorer {
	readonly #tabs = new Map<string, Map<string, Held>>();
	/** Each batch as it was rebuilt, for the page's other listeners of the same push. */
	readonly #rebuilt = new WeakMap<object, unknown[]>();

	/** Forgets what the page holds of a tab it no longer shows: it closed or left it. */
	forget(tabId: string): void {
		this.#tabs.delete(tabId);
	}

	/** Forgets every tab but these, the window's whole tab list (`TAB_LIST_CHANGED`). */
	retain(tabIds: Iterable<string>): void {
		const listed = new Set(tabIds);
		for (const tabId of this.#tabs.keys()) if (!listed.has(tabId)) this.#tabs.delete(tabId);
	}

	/** The tabs the page holds some running call's output of (tests). */
	heldTabs(): string[] {
		return [...this.#tabs.keys()];
	}

	/** The tab's batch as the omp sent it; the same array when nothing in it was encoded. */
	restore<T>(tabId: string, events: T): T {
		if (!Array.isArray(events)) return events;
		const known = this.#rebuilt.get(events);
		if (known) return known as T;
		let out: unknown[] | null = null;
		for (let index = 0; index < events.length; index++) {
			const event: unknown = events[index];
			const next = this.#event(tabId, event);
			if (out) {
				if (next !== UNREBUILT) out.push(next);
			} else if (next !== event) {
				out = events.slice(0, index);
				if (next !== UNREBUILT) out.push(next);
			}
		}
		const result = out ?? events;
		this.#rebuilt.set(events, result);
		return result as T;
	}

	#event(tabId: string, event: unknown): unknown {
		if (!isRecord(event)) return event;
		const calls = this.#tabs.get(tabId);
		if (event.type === "tool_execution_end") {
			if (typeof event.toolCallId === "string") this.#drop(tabId, event.toolCallId);
			return event;
		}
		if (event.type === "agent_end") {
			if (event.isTerminal !== false) this.#tabs.delete(tabId);
			return event;
		}
		const seq = event[OUTPUT_SEQ];
		if (event.type !== "tool_execution_update" || typeof seq !== "number" || typeof event.toolCallId !== "string")
			return event;
		const call = event.toolCallId;
		const partial = event.partialResult;
		const delta = isRecord(partial) ? outputDelta(partial.content) : null;
		if (!delta) {
			const text = outputText(partial);
			// Output that is not one text block: the core forgets the call too and sends its next text whole.
			if (text === null) this.#drop(tabId, call);
			else this.#hold(tabId, call, { seq, text });
			return withoutSeq(event);
		}
		const held = calls?.get(call);
		let text: string;
		if (held?.seq === seq) text = held.text;
		else if (held?.seq === delta.base) text = held.text.slice(delta.from) + delta.add;
		else return UNREBUILT;
		this.#hold(tabId, call, { seq, text });
		return { ...withoutSeq(event), partialResult: { ...(partial as Wire), content: [{ type: "text", text }] } };
	}

	/** Forgets a call, and the tab with its last one. */
	#drop(tabId: string, call: string): void {
		const calls = this.#tabs.get(tabId);
		if (calls?.delete(call) && calls.size === 0) this.#tabs.delete(tabId);
	}

	#hold(tabId: string, call: string, held: Held): void {
		let calls = this.#tabs.get(tabId);
		if (!calls) {
			calls = new Map();
			this.#tabs.set(tabId, calls);
		}
		if (!calls.has(call) && calls.size >= CALLS_KEPT) calls.clear();
		calls.set(call, held);
	}
}
