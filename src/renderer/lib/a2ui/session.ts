/**
 * A session's A2UI surfaces, folded from its transcript (docs/design/a2ui.md §2 › Streaming and replay).
 *
 * The transcript is the only state: the surfaces are the `momo_ui` tool calls' `messages` in transcript order through
 * one web_core `MessageProcessor`, plus each answered call's submitted data model on top, so every view and every
 * reload rebuilds the same surfaces. `sync` applies only what is new, so what the person typed (the processor's data
 * model) survives a transcript that only grew; anything else rebuilds from scratch.
 */

import {
	type ActionListener,
	type ActionPayload,
	DataModel,
	MessageProcessor,
	RELAXED_VALIDATION,
	type RendererErrorMessage,
	type SurfaceModel,
} from "@a2ui/web_core";
import {
	A2UI_CATALOG_ID,
	type A2uiAction,
	a2uiToolArgs,
	parseA2uiToolResult,
} from "../../../../resources/gui-bridge/modes/a2ui-contracts";
import { A2UI_LIMITS, A2UI_SIZE_MESSAGE, exceedsByteLimit } from "../../../../resources/gui-bridge/modes/a2ui-limits";
import type { AgentMessage } from "../../../shared/rpc-types";
import { toolEntryKey } from "../../stores/tools";
import { translate } from "../i18n";
import { createA2uiCatalog } from "./catalog";

const ENVELOPE_KINDS = ["createSurface", "updateComponents", "updateDataModel", "deleteSurface"] as const;

/** The person's action as the bridge's tool result carries it (`details.action`, `modes/a2ui-contracts.ts`). */
export interface A2uiAnswer {
	surfaceId?: string;
	sourceComponentId?: string;
	/** That surface's whole data model as the person sent it (only for a surface with `sendDataModel`). */
	dataModel?: unknown;
	[key: string]: unknown;
}

/** One `momo_ui` call as the transcript holds it. */
export interface A2uiCall {
	/** The stock call id; providers may reuse one within a session. */
	id: string;
	/** The tools store's entry key of the call (`toolEntryKey`): what its card is given as `toolCallId`. */
	key: string;
	/** The call's `messages` argument, as far as it arrived. */
	messages: readonly unknown[];
	/** Its arguments are still streaming: the last element may be cut off. */
	streaming: boolean;
	/** The bridge refused the payload, so nothing of it was shown. */
	refused: boolean;
	answer?: A2uiAnswer;
	/** Display-only surfaces confirmed by this tool result. */
	shown?: readonly string[];
}

/** A call whose arguments are still streaming: the tools store's pending entry and its key. */
export interface A2uiStreamingCall {
	id: string;
	key: string;
	args: Record<string, unknown>;
}

/** What one call drew: the surfaces it touched and what of it could not be applied. */
export interface A2uiCallState {
	surfaces: ReadonlySet<string>;
	errors: readonly RendererErrorMessage[];
}

type Step = { kind: "envelope"; value: unknown } | { kind: "answer"; surfaceId: string; dataModel: object };

const messagesOf = (args: Record<string, unknown>): readonly unknown[] =>
	Array.isArray(args.messages) ? args.messages : [];

/**
 * The `momo_ui` calls of a transcript in order, then the calls still streaming that the transcript does not hold yet. A
 * result pairs with the newest call of its id that has none yet, because some providers reuse call ids. Each call is
 * keyed as the tools store keys it, so a card finds its call by the `toolCallId` it is given.
 */
export function a2uiCalls(
	transcript: readonly AgentMessage[],
	streaming: readonly A2uiStreamingCall[] = [],
): A2uiCall[] {
	const calls: A2uiCall[] = [];
	const unanswered = new Map<string, number>();
	for (const message of transcript) {
		if (message.role === "assistant" && Array.isArray(message.content)) {
			for (const block of message.content) {
				if (block.type !== "toolCall") continue;
				const args = a2uiToolArgs(block.name, block.arguments);
				if (!args) {
					unanswered.delete(block.id);
					continue;
				}
				unanswered.set(block.id, calls.length);
				const key = toolEntryKey(block);
				calls.push({ id: block.id, key, messages: messagesOf(args), streaming: false, refused: false });
			}
		} else if (message.role === "toolResult" && message.toolCallId) {
			// A dispatcher result has only its outer name. Its call id identifies the A2UI payload.
			const at = unanswered.get(message.toolCallId);
			const call = at === undefined ? undefined : calls[at];
			if (at === undefined || !call) continue;
			unanswered.delete(message.toolCallId);
			const details = parseA2uiToolResult(message, message.isError);
			// A refused payload returns `{errors}`; a Stop throws, with no details, and its card stays drawn.
			if (message.isError && details && "errors" in details) calls[at] = { ...call, refused: true };
			else if (!message.isError && details && "shown" in details) calls[at] = { ...call, shown: details.shown };
			else if (!message.isError && details && "action" in details)
				calls[at] = { ...call, answer: details.action as unknown as A2uiAnswer };
		}
	}
	const known = new Set(calls.map(call => call.key));
	for (const { id, key, args } of streaming) {
		if (!known.has(key)) calls.push({ id, key, messages: messagesOf(args), streaming: true, refused: false });
	}
	return calls;
}

function isObject(value: unknown): value is Record<string, unknown> {
	return typeof value === "object" && value !== null && !Array.isArray(value);
}

function stepsOf(call: A2uiCall): Step[] {
	// While the arguments stream, the last element may be an envelope cut off mid-way: it waits for the next one.
	const complete = call.streaming ? call.messages.slice(0, -1) : call.messages;
	const steps: Step[] = complete.map(value => ({ kind: "envelope", value }));
	const { answer } = call;
	if (answer && typeof answer.surfaceId === "string" && isObject(answer.dataModel)) {
		steps.push({ kind: "answer", surfaceId: answer.surfaceId, dataModel: answer.dataModel });
	}
	return steps;
}

/** The surface an A2UI v1.0 envelope of an allowed kind names, or the reason it is not one. */
function envelopeTarget(value: unknown): { surfaceId: string; kind: (typeof ENVELOPE_KINDS)[number] } | string {
	if (!isObject(value) || value.version !== "1.0") return translate("a2ui.invalidMessage");
	const kinds = ENVELOPE_KINDS.filter(kind => kind in value);
	const kind = kinds[0];
	if (kinds.length !== 1 || !kind || Object.keys(value).length !== 2) {
		return `a message must hold exactly one of ${ENVELOPE_KINDS.join(", ")}`;
	}
	const body = value[kind];
	if (!isObject(body) || typeof body.surfaceId !== "string") return `${kind} names no surfaceId`;
	return { surfaceId: body.surfaceId, kind };
}

/**
 * Some transcripts carry an Image URL pointer. Replay only confirmed display-only surfaces, as
 * literal strings from the agent's recorded updates. Never bind a URL to the live form, a submitted
 * answer or a function. The catalog and both tool validators still require a literal.
 */
function replayImageUrls(calls: readonly A2uiCall[]) {
	const models = new Map<string, DataModel>();
	function resolve(id: string, path: string): unknown {
		let model = models.get(id);
		if (!model) {
			model = new DataModel();
			for (const call of calls) {
				if (!call.shown?.includes(id) || call.refused) continue;
				for (const message of call.messages) {
					const target = envelopeTarget(message);
					if (typeof target === "string" || target.kind !== "updateDataModel" || target.surfaceId !== id) continue;
					const update = isObject(message) && message.updateDataModel;
					if (!isObject(update)) continue;
					model.set(typeof update.path === "string" ? update.path : "/", update.value);
				}
			}
			models.set(id, model);
		}
		return model.get(path);
	}
	function replay(call: A2uiCall, value: unknown, urls: string[]) {
		if (!call.shown || !isObject(value) || !isObject(value.updateComponents)) return value;
		const update = value.updateComponents;
		const id = update.surfaceId;
		if (typeof id !== "string" || !call.shown.includes(id) || !Array.isArray(update.components)) return value;
		const components = update.components.map((component: unknown) => {
			if (!isObject(component) || component.component !== "Image" || !isObject(component.url)) return component;
			const path = component.url["@path"];
			if (typeof path !== "string" || !path.startsWith("/") || Object.keys(component.url).length !== 1)
				return component;
			try {
				const url = resolve(id, path);
				if (typeof url === "string") {
					urls.push(url);
					return { ...component, url };
				}
			} catch {
				// An invalid pointer or update stays invalid for the processor to report.
			}
			return component;
		});
		return { ...value, updateComponents: { ...update, components } };
	}
	return (call: A2uiCall) => {
		const urls: string[] = [];
		const resolved = call.shown ? { ...call, messages: call.messages.map(value => replay(call, value, urls)) } : call;
		return { id: call.key, steps: stepsOf(resolved), urls };
	};
}

interface Applied {
	id: string;
	urls: string[];
	steps: number;
}

export class A2uiSession {
	readonly #locale: string;
	#processor: MessageProcessor;
	#applied: Applied[] = [];
	#calls = new Map<string, { surfaces: Set<string>; errors: RendererErrorMessage[] }>();
	#owners = new Map<string, string>();
	#version = 0;
	readonly #listeners = new Set<() => void>();
	readonly #actionListeners = new Set<ActionListener>();

	constructor(locale: string) {
		this.#locale = locale;
		this.#processor = this.#createProcessor();
	}

	/** Bumps whenever a surface was created, changed or deleted by `sync`; for `useSyncExternalStore`. */
	get version(): number {
		return this.#version;
	}

	subscribe = (listener: () => void): (() => void) => {
		this.#listeners.add(listener);
		return () => this.#listeners.delete(listener);
	};

	/** Hears every action a surface fires; whether it may reach the agent is the caller's decision. */
	onAction(listener: ActionListener): () => void {
		this.#actionListeners.add(listener);
		return () => this.#actionListeners.delete(listener);
	}

	surface(surfaceId: string): SurfaceModel | undefined {
		return this.#processor.getSurface(surfaceId);
	}

	/** The `key` of the newest call that touched the surface: the one card that draws it. */
	owner(surfaceId: string): string | undefined {
		return this.#owners.get(surfaceId);
	}

	/** What the call with this `key` (`A2uiCall.key`) drew. */
	call(key: string): A2uiCallState | undefined {
		return this.#calls.get(key);
	}

	sync(calls: readonly A2uiCall[]): void {
		const plan = calls.filter(call => !call.refused).map(replayImageUrls(calls));
		const last = this.#applied.length - 1;
		const grows =
			this.#applied.length <= plan.length &&
			this.#applied.every((done, i) => {
				const next = plan[i];
				// Only the newest applied call can still grow (streaming, then its answer); the others are settled.
				return (
					next?.id === done.id &&
					// A confirmed or updated path may change an earlier literal without adding a step there.
					done.urls.length === next.urls.length &&
					done.urls.every((url, i) => url === next.urls[i]) &&
					(i === last ? next.steps.length >= done.steps : next.steps.length === done.steps)
				);
			});
		let changed = false;
		if (!grows) {
			this.#reset();
			changed = true;
		}
		for (const [i, { id, steps, urls }] of plan.entries()) {
			const done = this.#applied[i]?.steps ?? 0;
			if (done === steps.length && this.#applied[i]) continue;
			for (const step of steps.slice(done)) this.#apply(id, step);
			this.#applied[i] = { id, steps: steps.length, urls };
			changed = true;
		}
		if (changed) this.#notify();
	}

	dispose(): void {
		this.#processor.dispose();
		this.#listeners.clear();
		this.#actionListeners.clear();
	}

	#createProcessor(): MessageProcessor {
		// No `outboundListener`: a function the catalog does not implement fails here and never reaches the agent.
		// Relaxed: a surface draws from its root while children still stream, and an unknown component is a
		// placeholder node (an older renderer than the host's bridge), never an element by that name.
		return new MessageProcessor([createA2uiCatalog(this.#locale)], action => this.#action(action), {
			version: "v1.0",
			validationConfig: { ...RELAXED_VALIDATION, targetVersion: "v1.0", allowedMessages: [...ENVELOPE_KINDS] },
		});
	}

	async #action(action: ActionPayload): Promise<void> {
		await Promise.all(Array.from(this.#actionListeners, listener => listener(action)));
	}

	#reset(): void {
		this.#processor.dispose();
		this.#processor = this.#createProcessor();
		this.#applied = [];
		this.#calls.clear();
		this.#owners.clear();
	}

	#apply(callId: string, step: Step): void {
		let state = this.#calls.get(callId);
		if (!state) {
			state = { surfaces: new Set(), errors: [] };
			this.#calls.set(callId, state);
		}
		if (step.kind === "answer") {
			const errors = this.#processor.processMessagesWithErrors({
				version: "1.0",
				updateDataModel: { surfaceId: step.surfaceId, value: step.dataModel },
			});
			state.errors.push(...errors);
			return;
		}
		// Streaming can reach web_core before either tool has checked the full call. Bound each new
		// envelope before schema validation, without re-serializing earlier messages on every token.
		const target = exceedsByteLimit([step.value], A2UI_LIMITS.messagesBytes)
			? A2UI_SIZE_MESSAGE
			: envelopeTarget(step.value);
		if (typeof target === "string") {
			state.errors.push({ version: "1.0", error: { code: "VALIDATION_FAILED", path: "/", message: target } });
			return;
		}
		// Both Momo tools allow the catalog to be omitted. In web_core v1.0 even a single
		// registered catalog is not the surface default unless createSurface names it.
		const value = step.value;
		const create = isObject(value) && value.createSurface;
		const envelope =
			isObject(create) && create.catalogId === undefined
				? { version: "1.0", createSurface: { ...create, catalogId: A2UI_CATALOG_ID } }
				: value;
		const errors = this.#processor.processMessagesWithErrors(envelope);
		state.errors.push(...errors);
		if (errors.length > 0) return;
		state.surfaces.add(target.surfaceId);
		if (target.kind === "deleteSurface") this.#owners.delete(target.surfaceId);
		else this.#owners.set(target.surfaceId, callId);
	}

	#notify(): void {
		this.#version++;
		for (const listener of this.#listeners) listener();
	}
}

/** Builds a Momo `A2uiAction` from a web_core `ActionPayload`, attaching `dataModel` only when the surface asked. */
export function a2uiActionOf(session: A2uiSession, action: ActionPayload): A2uiAction {
	const surface = session.surface(action.surfaceId);
	const answer: A2uiAction = {
		name: action.name,
		surfaceId: action.surfaceId,
		sourceComponentId: action.sourceComponentId,
		timestamp: action.timestamp,
		context: action.context ?? {},
	};
	if (action.userMessage) answer.userMessage = action.userMessage;
	if (surface?.sendDataModel) answer.dataModel = surface.dataModel.get("/") as Record<string, unknown>;
	return answer;
}
