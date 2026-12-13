/**
 * Ask this tab's core for automatic effort over the existing local bridge. Stock's
 * ModelControls.applyAutoThinkingLevel normally awaits a separate model call, and
 * it never runs for a queued steer or between tool rounds. Keep stock in charge
 * of manual settings, explicit effort keywords, model ceilings and the live RPC
 * selection. No context hook (it would copy the full conversation each round).
 */
import { randomUUID } from "node:crypto";
import type { Effort, Message, ToolResultMessage } from "@oh-my-pi/pi-ai";
import type { ExtensionAPI } from "@oh-my-pi/pi-coding-agent";
import type { AgentSession } from "@oh-my-pi/pi-coding-agent/session/agent-session";
import { guard } from "./health";
import { boundEnv, emit, record } from "./modes/shared";
import { lookup } from "./omp/pi-coding-agent/config/registry";
import { containsMagicKeyword } from "./omp/pi-coding-agent/session/magic-keywords";
import { ModelControls } from "./omp/pi-coding-agent/session/model-controls";

const waiting = new Map<string, (level: unknown) => void>();

export const methods = guard("adaptiveEffort", {
	"adaptive_effort.resolve": async params => {
		const { id, level } = record(params);
		const finish = typeof id === "string" ? waiting.get(id) : undefined;
		finish?.(level);
		return !!finish;
	},
});

interface Prompt {
	prompt: string;
	images: boolean;
}

interface Tool {
	name: string;
	error: boolean;
	text: string;
	arguments?: string;
}

/** Bound the local frame even when a prompt or compiler output is many megabytes. */
function sample(text: string, half: number): string {
	// A slice through an emoji would put an unpaired UTF-16 surrogate on the Rust wire.
	return (text.length <= 2 * half ? text : `${text.slice(0, half)}\n${text.slice(-half)}`).toWellFormed();
}

async function classify(levels: Effort[], input: Prompt | { tools: Tool[] }): Promise<Effort | undefined> {
	if (levels.length === 0) return;
	const id = randomUUID();
	const { promise, resolve } = Promise.withResolvers<unknown>();
	waiting.set(id, resolve);
	const timer = setTimeout(() => resolve(undefined), 200);
	try {
		emit({ type: "adaptive_effort", id, levels, ...input });
		const result = await promise;
		return levels.find(level => level === result);
	} finally {
		clearTimeout(timer);
		waiting.delete(id);
	}
}

/** Only the latest batch. Ignore images and keep just the shell command from the corresponding call. */
function toolBatch(messages: readonly Message[], previous?: string): { id: string; tools: Tool[] } | undefined {
	const results: ToolResultMessage[] = [];
	for (let i = messages.length - 1; i >= 0; i--) {
		const message = messages[i];
		if (message.role === "toolResult") {
			if (!results.length && message.toolCallId === previous) return;
			if (results.length < 32) results.push(message);
		} else if (message.role === "assistant") {
			if (!results.length) return;
			const commands = new Map<string, string>();
			for (const block of message.content) {
				if (block.type !== "toolCall") continue;
				const command = block.arguments?.command;
				if (typeof command === "string") commands.set(block.id, command.slice(0, 512).toWellFormed());
			}
			const tools = results.map(result => ({
				name: result.toolName,
				error: result.isError === true,
				text: sample(result.content.find(block => block.type === "text")?.text ?? "", 1024),
				arguments: commands.get(result.toolCallId),
			}));
			return { id: results[0].toolCallId, tools };
		}
	}
}

/**
 * AgentSession keeps its controls private. Capture only this session's receiver
 * during its synchronous getter call, restoring the prototype before returning.
 * The long-lived wrappers below belong solely to the main session's instances.
 */
function controlsOf(session: AgentSession): ModelControls | undefined {
	if (!session.configuredThinkingLevel || !ModelControls.prototype.configuredThinkingLevel) return;
	const prototype = ModelControls.prototype;
	const original = prototype.configuredThinkingLevel;
	let controls: ModelControls | undefined;
	try {
		prototype.configuredThinkingLevel = function () {
			controls = this;
			return original.call(this);
		};
		session.configuredThinkingLevel();
	} finally {
		prototype.configuredThinkingLevel = original;
	}
	return controls;
}

const attached = new WeakSet<AgentSession>();

function attach(session: AgentSession, images: () => boolean): void {
	if (attached.has(session)) return;
	const controls = controlsOf(session);
	if (
		!controls?.applyAutoThinkingLevel ||
		!controls.getAvailableEffortSelectors ||
		!session.sessionManager?.appendThinkingLevelChange ||
		!controls.restoreThinkingSnapshot ||
		!controls.settleAutoThinkingLevel ||
		!controls.applyChillax ||
		!session.agent.streamFn
	)
		return;
	attached.add(session);
	let queued: Prompt | undefined;
	let fixed = false;
	let lastBatch: string | undefined;
	let revision = 0;

	const offered = () => {
		const allowMax = lookup("providers.autoThinkingMaxEffort")?.get(session.settings) === "max";
		return controls
			.getAvailableEffortSelectors()
			.filter((level): level is Effort => level !== "off" && level !== "auto" && (allowMax || level !== "max"));
	};
	const choose = async (input: Prompt | { tools: Tool[] }, signal?: AbortSignal) => {
		const version = ++revision;
		const model = session.model;
		const level = await classify(offered(), input);
		if (
			revision !== version ||
			signal?.aborted ||
			session.isAborting ||
			session.isDisposed ||
			session.model !== model ||
			!controls.isAutoThinking
		)
			return null;
		if (!level || !offered().includes(level)) return;
		if (controls.thinkingLevel !== level) session.sessionManager.appendThinkingLevelChange(level, "auto");
		if (controls.autoResolvedThinkingLevel !== level || "prompt" in input) {
			// Set the agent and session together. Stock's settle emits thinking_level_changed
			// with configured:auto and the resolved level, just as for a normal auto turn.
			controls.restoreThinkingSnapshot(level, true, undefined);
			controls.settleAutoThinkingLevel();
		}
		return level;
	};

	// Stock calls applyChillax on delivery for both direct and queued messages.
	// Only the direct path follows it with applyAutoThinkingLevel.
	const relax = controls.applyChillax.bind(controls);
	controls.applyChillax = prompt => {
		const relaxed = relax(prompt);
		revision++;
		fixed = relaxed || containsMagicKeyword(prompt, "ultrathink");
		queued = controls.isAutoThinking && !fixed ? { prompt: sample(prompt, 4096), images: images() } : undefined;
		return relaxed;
	};
	const stock = controls.applyAutoThinkingLevel.bind(controls);
	controls.applyAutoThinkingLevel = async (prompt, generation, solutionSpace) => {
		const input = queued;
		queued = undefined;
		// An unavailable core leaves the stock classifier intact. A stale request
		// (manual switch, model change, abort) must never start another judge.
		if (!input || (await choose(input)) === undefined) return stock(prompt, generation, solutionSpace);
	};

	// Wrap outside turn-stages so the reply and its journal stamp see what went on the wire.
	const stream = session.agent.streamFn;
	session.agent.streamFn = async function (model, context, options) {
		const input = queued;
		queued = undefined;
		if (controls.isAutoThinking && !fixed && !options?.disableReasoning && !options?.forceReasoningOff) {
			const batch = toolBatch(context.messages, lastBatch);
			if (batch) lastBatch = batch.id;
			const update = input ?? (batch && { tools: batch.tools });
			if (update) {
				const level = await choose(update, options?.signal);
				if (level) options = { ...options, reasoning: level };
			}
		}
		return stream.call(this, model, context, options);
	};
}

export function install(pi: ExtensionAPI): void {
	if (boundEnv()?.pi !== pi) return;
	let images = false;
	const bind = () => {
		const session = pi.pi.AgentRegistry.global().get(pi.pi.MAIN_AGENT_ID)?.session;
		if (session) attach(session, () => images);
	};
	pi.on("before_agent_start", event => {
		images = !!event.images?.length;
		bind();
	});
	pi.on("session_switch", bind);
	bind();
}
