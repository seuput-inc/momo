/// <reference types="bun" />

import { execFileSync, spawn } from "node:child_process";
import { createHash, randomUUID } from "node:crypto";
import * as fs from "node:fs";
import * as net from "node:net";
import * as os from "node:os";
import * as nodePath from "node:path";
import { createInterface } from "node:readline";
import JSZip from "jszip";
import { hasMailEntry, journaledMarks, sniffImageType } from "../../resources/gui-bridge/agent-control-contracts";
import { DESKTOP_SLOT_STALE_NOTICE } from "../../resources/gui-bridge/desktop-slot-contracts";
import type { ModelSetupFacts } from "../../resources/gui-bridge/model-setup-contracts";
import { A2UI_ANSWER_FIELD, A2UI_CATALOG_ID, a2uiMarkerForm } from "../../resources/gui-bridge/modes/a2ui-contracts";
import { a2uiAnswer } from "../../resources/gui-bridge/modes/a2ui-core";
import {
	AUTO_TITLE_ENTRY,
	type AutoTitleSettings,
	evolveEffective,
	normalizeAutoTitle,
	parseAutoTitleEnv,
	TITLE_TRIGGER,
	titleEffective,
} from "../../resources/gui-bridge/modes/auto-title-contracts";
import { autopilotRunning } from "../../resources/gui-bridge/modes/autopilot-core";
import {
	BOT_ENTRY,
	BOT_HOME_OBSERVATION,
	BOT_HOME_PERSIST,
	BOT_METHOD,
	requireBotHome,
} from "../../resources/gui-bridge/modes/bots-contracts";
import { chatFacts, latestBot, parseBotContext, sameBot } from "../../resources/gui-bridge/modes/bots-core";
import { parseJudgeAssistEnv } from "../../resources/gui-bridge/modes/judge-assist-contracts";
import {
	NEXT_PROMPT_ENTRY,
	type NextPromptLast,
	type NextPromptModelUsed,
	type NextPromptSettings,
	type NextPromptState,
	type NextPromptTrigger,
	type NextPromptUnavailable,
	normalizeNextPrompt,
	parseNextPromptEnv,
} from "../../resources/gui-bridge/modes/next-prompt-contracts";
import { PSTACK_ENV, pstackText, pstackVariant } from "../../resources/gui-bridge/modes/pstack-core";
import {
	labelPromptOrigins,
	PROMPT_ORIGIN_ENTRY,
	parsePromptOriginEnv,
} from "../../resources/gui-bridge/prompt-origin-contracts";
import { redactDiagnosticsFile } from "../../resources/gui-bridge/redactor";
import {
	interruptedJobs,
	journalEnd,
	type JournalEntry as RestartJournalEntry,
	requestCutAtExit,
	restartFollowUp,
	revivedSubagents,
	stoppedSubagents,
} from "../../resources/gui-bridge/restart-core";
import { type ForkEntry, forkCut } from "../../resources/gui-bridge/session-fork-core";
import type { TodoDriftState } from "../../resources/gui-bridge/todo-drift-contracts";
import {
	latestTurnStart,
	transcriptPageMessages,
	transcriptRunStart,
} from "../../resources/gui-bridge/transcript-page";
import { STRESS_PROMPT, stressReplyText } from "../../src/renderer/dev-harness/fixture";
import { blockedAccountUsage, creditAccountUsage } from "../../src/renderer/dev-harness/fixture-usage";
import { REPLY_SHOWCASE } from "../../src/renderer/dev-harness/reply-showcase";
import { parseAccountRotationPref } from "../../src/shared/account-rotation";
import type {
	AgentMessage,
	ImageContent,
	MessageContent,
	RpcSecurityDashboardResult,
	SubagentSnapshot,
} from "../../src/shared/rpc-types";
import { recordHistory } from "../history-store-fixture";
import { tinyPdf } from "../tiny-pdf";
import { createAutopilotFake } from "./autopilot";
import { bridgeRequest, removeBridgeAddress } from "./bridge";
import { createCheckoutFake } from "./checkout-peers";
import { fixtureEnv } from "./fixture-env";
import { NARRATION_TEXT, STEER_ANSWER, STEER_REASONING, STEER_TEXT } from "./narration";
import { FIXTURE_MIN_OMP_VERSION, FIXTURE_OMP_VERSION } from "./version";

/** `e2e/`: the recordings, media and `../resources` the fixture reads sit beside the specs, not in `fixture/`. */
const E2E_DIR = nodePath.dirname(import.meta.dir);

// The standalone fake has no stock imports. Stock's serializeTitleSlot reserves 256 UTF-8 bytes including LF.
function titleSlot(title: string, source?: "auto" | "user") {
	const slot = { type: "title", v: 1, title: "", source, updatedAt: new Date().toISOString(), pad: "" };
	let room = 255 - Buffer.byteLength(JSON.stringify(slot));
	for (const char of title) {
		const bytes = Buffer.byteLength(JSON.stringify(char)) - 2;
		if (bytes > room) break;
		slot.title += char;
		room -= bytes;
	}
	slot.pad = " ".repeat(room);
	return slot;
}

/**
 * `MOMO_README_SCENE=1` (`scripts/readme-media`): every prompt starts a `fixture flow` turn, which the scene script
 * plays op by op with its own text, so the README clips show a natural prompt and answer instead of a fixture phrase.
 */
const README_SCENE = process.env.MOMO_README_SCENE === "1";

/**
 * `MOMO_TEST_PREVIEW_START=1` (the `preview-start` parity surface): this omp starts a dev server, as an agent's
 * `bun run dev` would, so the Preview's start page lists the session's port. It is a child of this omp (it carries the
 * tab's tag, `procs.ports`) and ends when this omp is gone.
 */
function startDevServer(): void {
	const server = `const http = require("node:http");
const page = "<!doctype html><title>Fixture app</title><h1>Fixture app</h1><p>Served by the session's dev server.</p>";
http.createServer((_req, res) => { res.setHeader("content-type", "text/html"); res.end(page); }).listen(0, "127.0.0.1");
const parent = ${process.pid};
setInterval(() => { try { process.kill(parent, 0); } catch { process.exit(0); } }, 500);`;
	spawn(process.execPath, ["-e", server], { stdio: "ignore", windowsHide: true }).unref();
}

/**
 * The fake omp's `--mode rpc-ui`: stock RPC on stdin/stdout, plus the gui-bridge extension's socket (loaded
 * with `-e`, address in `MOMO_BRIDGE`) answering the bridge methods the e2e suites reach.
 */
export function runRpcUi(): void {
	// Stock omp exits on flags it does not know (cli/args.ts `reportUnrecognizedFlags`);
	// mirror that so a fork-only launch flag fails here the way it fails for real.
	const VALUE_FLAGS: Record<string, true> = {
		"--mode": true,
		"--session": true,
		"--config": true,
		"--model": true,
		"--thinking": true,
		"--extension": true,
		"-e": true,
	};
	const BOOLEAN_FLAGS: Record<string, true> = { "--no-tools": true, "--no-session": true, "--no-title": true };
	const flags: Record<string, string> = {};
	/** Every `-e`/`--extension` value in order: the bridge entry, then Momo's own roots. */
	const extensionRoots: string[] = [];
	for (let index = 2; index < process.argv.length; index++) {
		const arg = process.argv[index];
		if (VALUE_FLAGS[arg]) {
			flags[arg] = process.argv[++index] ?? "";
			if (arg === "-e" || arg === "--extension") extensionRoots.push(flags[arg]);
		} else if (BOOLEAN_FLAGS[arg]) flags[arg] = "";
		else {
			console.error(`Unknown option: ${arg}`);
			process.exit(1);
		}
	}
	if (flags["--mode"] !== "rpc-ui") {
		console.error(`fixture: unsupported mode ${flags["--mode"]}`);
		process.exit(1);
	}
	const extension = flags["-e"] ?? flags["--extension"];
	for (const file of [extension, flags["--config"]]) {
		if (file !== undefined && !fs.existsSync(file)) {
			console.error(`fixture: no such file: ${file}`);
			process.exit(1);
		}
	}

	// The session journal as stock `get_entries` exposes it: one linear branch.
	interface Entry {
		type: string;
		id: string;
		parentId: string | null;
		timestamp: string;
		[key: string]: unknown;
	}
	// Unique per process, not only its pid: Windows reuses pids, and a record file spans every launch of a spec, so two
	// omps of one spec could otherwise share an id (`fixtureSessionPid` reads the pid back).
	const sessionId = `fixture-${process.pid}-${randomUUID().slice(0, 8)}`;
	/** `MOMO_PROMPT_ORIGIN`: the paired device a host runs this omp for (A85). */
	const promptOrigin = parsePromptOriginEnv(process.env.MOMO_PROMPT_ORIGIN);
	const entries: Entry[] = [];
	let activeLeafId: string | null = null;
	let holdHistory = false;
	let releaseHistory: (() => void) | undefined;
	const activeBranch = (): Entry[] => {
		const byId = new Map(entries.map(entry => [entry.id, entry]));
		const branch: Entry[] = [];
		let id = activeLeafId;
		while (id) {
			const entry = byId.get(id);
			if (!entry) break;
			branch.push(entry);
			id = entry.parentId;
		}
		return branch.reverse();
	};
	const messagesOf = (source: readonly Entry[]) =>
		source.flatMap(entry => (entry.type === "message" ? [entry.message as AgentMessage] : []));
	const stockEntries = (source: readonly Entry[]) =>
		source.map(entry =>
			entry.type === "message" && (entry.message as AgentMessage).role === "custom"
				? { ...(entry.message as AgentMessage), type: "custom_message" }
				: entry,
		);
	/** A message's text blocks joined by `separator` (stock's branch picker joins with none). */
	const messageText = (message: AgentMessage, separator: string) =>
		typeof message.content === "string"
			? message.content
			: (message.content ?? [])
					.filter(block => block.type === "text")
					.map(block => block.text)
					.join(separator);
	/**
	 * `MOMO_TEST_SESSION_FILES=1`: the journal is also a stock session file
	 * (title slot, header, entries) under `$PI_CODING_AGENT_DIR/sessions/`,
	 * created with the first entry and reported by get_state, so the GUI's
	 * session index lists it the way it lists real omp sessions.
	 */
	const journalName = (id: string) => `${Date.now()}_${id}.jsonl`;
	const sessionFile =
		fixtureEnv.MOMO_TEST_SESSION_FILES === "1" && process.env.PI_CODING_AGENT_DIR
			? nodePath.join(process.env.PI_CODING_AGENT_DIR, "sessions", "fixture", journalName(sessionId))
			: undefined;
	const sessionCreated = new Date().toISOString();
	let sessionTitle = "";
	/** Stock's `titleSource` of `sessionTitle`, written in the title slot as stock does: "user" after a typed name. */
	let titleSource: "auto" | "user" | undefined;
	/**
	 * The session stock `new_session` started (`/new`): the
	 * journal's identity and file from then on, until a `switch_session`.
	 */
	let fresh: { id: string; file: string | undefined; created: string } | undefined;
	let freshCount = 0;
	/**
	 * The stored session `--session` or `switch_session` opened (a restored tab, a relaunch reopening a run it
	 * cut off): stock's SessionManager keeps writing that file, under its own header, never a second one.
	 */
	let resumed: { id: string; file: string; created?: string; cwd?: string } | undefined;
	/**
	 * The journal is rewritten whole on every entry, so it goes through a temp file and a rename: stock appends, and a
	 * reader (another omp opening the session across a relaunch) never sees an emptied file, which a plain truncating
	 * write let it load as a session with no entries (send-outbox-remote, e2e run 44656382129: d1 erased). Windows
	 * refuses the rename while a reader has the file open: retried briefly.
	 */
	const writeJournal = (file: string, text: string) => {
		const temp = `${file}.${process.pid}.tmp`;
		fs.writeFileSync(temp, text);
		for (let attempt = 0; ; attempt++) {
			try {
				fs.renameSync(temp, file);
				return;
			} catch (error) {
				const code = (error as NodeJS.ErrnoException).code;
				if (attempt >= 50 || (code !== "EPERM" && code !== "EACCES" && code !== "EBUSY")) throw error;
				Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 20);
			}
		}
	};
	// As in agent-control.ts, the instance belongs to this process for its whole lifetime.
	const ompInstance = `${process.pid}-${Math.round(performance.timeOrigin)}`;
	/** Which process loaded or wrote which journal, with how many entries: a spec names a second writer with it. */
	const journalTrace = (op: "load" | "exit", file: string) => {
		if (fixtureEnv.MOMO_TEST_RECORD)
			fs.appendFileSync(
				fixtureEnv.MOMO_TEST_RECORD,
				`${JSON.stringify({ type: "fixture.journal", op, ompInstance, file: nodePath.basename(file), entries: entries.length, at: Date.now(), recordedBy: sessionId })}\n`,
			);
	};
	const persistSession = (force = false) => {
		const file = fresh ? fresh.file : resumed && sessionFile ? resumed.file : sessionFile;
		if (!file || (!entries.length && !force)) return;
		const lines = [
			titleSlot(sessionTitle, titleSource),
			{
				type: "session",
				version: 3,
				id: fresh?.id ?? resumed?.id ?? sessionId,
				timestamp: fresh?.created ?? resumed?.created ?? sessionCreated,
				cwd: (!fresh && resumed?.cwd) || process.cwd(),
			},
			...entries,
		];
		fs.mkdirSync(nodePath.dirname(file), { recursive: true });
		writeJournal(file, `${lines.map(line => JSON.stringify(line)).join("\n")}\n`);
	};
	const append = (fields: { type: string; [key: string]: unknown }, time: number | string, persist = true) => {
		entries.push({
			...fields,
			id: `entry-${entries.length + 1}`,
			parentId: activeLeafId,
			timestamp: new Date(time).toISOString(),
		});
		activeLeafId = entries.at(-1)?.id ?? null;
		if (persist) persistSession();
	};
	const appendMessage = (message: AgentMessage) =>
		append({ type: "message", message }, message.timestamp ?? Date.now());
	/**
	 * Stock's `#recordSessionExit("dispose")` as its host closes stdin: a `normal` exit record naming the tool calls
	 * still without a result, none for a session that never had a reply. Nothing the cut turn would write after it
	 * (its abort record) reaches the journal: the v0.41.0 update restart's journal.
	 */
	const recordSessionExit = () => {
		const messages = messagesOf(entries);
		const answered = new Set(
			messages.flatMap(message => (message.role === "toolResult" ? [message.toolCallId] : [])),
		);
		const pendingToolCalls = messages.flatMap(message =>
			message.role === "assistant" && Array.isArray(message.content)
				? message.content.flatMap(block =>
						block.type === "toolCall" && !answered.has(block.id)
							? [{ toolCallId: block.id, toolName: block.name }]
							: [],
					)
				: [],
		);
		if (pendingToolCalls.length === 0 && !messages.some(message => message.role === "assistant")) return;
		const recordedAt = new Date().toISOString();
		append(
			{
				type: "custom",
				customType: "session_exit",
				data: {
					reason: "dispose",
					kind: "normal",
					recordedAt,
					...(pendingToolCalls.length ? { pendingToolCalls } : {}),
				},
			},
			recordedAt,
		);
		const file = fresh ? fresh.file : resumed && sessionFile ? resumed.file : sessionFile;
		if (file) journalTrace("exit", file);
	};
	const seedLongSession = () => {
		entries.length = 0;
		activeLeafId = null;
		for (let turn = 0; turn < 250; turn++) {
			const time = 1700000000000 + turn * 6000;
			const messages: AgentMessage[] = [
				{ role: "user", content: `Long session turn ${String(turn).padStart(3, "0")}`, timestamp: time },
				{
					role: "assistant",
					content: [{ type: "toolCall", id: `long-${turn}-a`, name: "read", arguments: { path: "a.ts" } }],
					timestamp: time + 1,
					stopReason: "toolUse",
				},
				{
					role: "toolResult",
					toolCallId: `long-${turn}-a`,
					toolName: "read",
					content: [{ type: "text", text: "const a = 1;" }],
					timestamp: time + 2,
					isError: false,
				},
				{
					role: "assistant",
					content: [{ type: "toolCall", id: `long-${turn}-b`, name: "read", arguments: { path: "b.ts" } }],
					timestamp: time + 3,
					stopReason: "toolUse",
				},
				{
					role: "toolResult",
					toolCallId: `long-${turn}-b`,
					toolName: "read",
					content: [{ type: "text", text: "const b = 2;" }],
					timestamp: time + 4,
					isError: false,
				},
				{
					role: "assistant",
					content: [{ type: "text", text: `Long session answer ${String(turn).padStart(3, "0")}` }],
					timestamp: time + 5,
					stopReason: "stop",
				},
			];
			for (const message of messages) append({ type: "message", message }, message.timestamp ?? time, false);
		}
		persistSession();
	};
	if (fixtureEnv.MOMO_TEST_LONG_SESSION === "1") seedLongSession();
	/**
	 * A stock session file becomes the journal (its last entry the leaf). Custom
	 * messages join the branch as stock's session context lists them.
	 * `MOMO_TEST_SEED_SESSION=<file>` starts from a private copy of one (opt-in
	 * audits), so the transcript the GUI pages through is real; `switch_session`
	 * loads the file it is given.
	 */
	const loadJournal = (file: string) => {
		entries.length = 0;
		const header: { id?: string; title?: string; created?: string; cwd?: string } = {};
		for (const line of fs.readFileSync(file, "utf8").split("\n")) {
			if (!line) continue;
			const entry = JSON.parse(line) as Entry;
			if (entry.type === "session") {
				header.id = entry.id;
				header.created = entry.timestamp;
				if (typeof entry.cwd === "string") header.cwd = entry.cwd;
				// Stock keeps a renamed session's title in its header too (`setSessionName`).
				if (typeof entry.title === "string") header.title = entry.title;
			}
			if (entry.type === "title") header.title = String(entry.title ?? "");
			if (entry.type === "session" || entry.type === "title") continue;
			if (entry.type !== "custom_message") {
				entries.push(entry);
				continue;
			}
			const { customType, content, display, details } = entry;
			entries.push({
				type: "message",
				id: entry.id,
				parentId: entry.parentId,
				timestamp: entry.timestamp,
				message: { role: "custom", customType, content, display, details, timestamp: Date.parse(entry.timestamp) },
			});
		}
		activeLeafId = entries.at(-1)?.id ?? null;
		journalTrace("load", file);
		return header;
	};
	// A seeded session is a stock file from the start, as a real session with a transcript is: the index lists it.
	// A process booting on `--session` (a fork's tab) opens that file instead and writes no copy of the seed.
	if (fixtureEnv.MOMO_TEST_SEED_SESSION) {
		sessionTitle = loadJournal(fixtureEnv.MOMO_TEST_SEED_SESSION).title ?? "";
		if (!(flags["--session"] && fs.existsSync(flags["--session"]))) persistSession();
	}

	const count = Math.min(50_000, Number(fixtureEnv.MOMO_TEST_HISTORY ?? 0));
	for (let index = 0; index < count; index++) {
		const timestamp = 1700000000000 + index * 1000;
		if (index > 0 && index % 1000 === 0)
			append(
				{
					type: "compaction",
					summary: `Compacted history ${index}`,
					firstKeptEntryId: entries.at(-1)?.id,
					tokensBefore: 90000,
					tokensAfter: 12000,
				},
				timestamp,
			);
		else if (index % 1000 === 2)
			appendMessage({
				timestamp,
				role: "user",
				content: [
					{ type: "text", text: `Image question ${index}` },
					{
						type: "image",
						mimeType: "image/png",
						data: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+a6VQAAAAASUVORK5CYII=",
					},
				],
			});
		else if (index % 10 === 5)
			appendMessage({
				timestamp,
				role: "assistant",
				content: [{ type: "toolCall", id: `tool-${index}`, name: "read", arguments: { path: "example.ts" } }],
				stopReason: "toolUse",
			});
		else if (index % 10 === 6)
			appendMessage({
				timestamp,
				role: "toolResult",
				toolCallId: `tool-${index - 1}`,
				toolName: "read",
				content: [{ type: "text", text: `Result ${index}\nconst value = ${index};` }],
				isError: false,
			});
		else if (index % 2 === 0)
			appendMessage({ timestamp, role: "user", content: [{ type: "text", text: `History question ${index}` }] });
		else
			appendMessage({
				timestamp,
				role: "assistant",
				content: [
					{ type: "thinking", thinking: `Consider context ${index}.` },
					{ type: "text", text: `History answer ${index}. This is a bounded local performance fixture.` },
				],
				stopReason: "stop",
			});
	}

	const model = {
		id: "local-fixture",
		name: process.env.MOMO_README_SCENE ? "Example model" : "Local fixture",
		provider: "fixture",
		reasoning: true,
		contextWindow: 128000,
		maxTokens: 4096,
		input: ["text"],
		cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
	};
	// `MOMO_TEST_STAND_IN=1`: a retry fallback runs the session (stock's live model is GPT-6.1 SOL) while the
	// person's model stays the fixture's; the bridge's `model_choice` names it until a pick ends the stand-in, as
	// stock's `setModel` does (e2e/fallback-chip.e2e.ts).
	let standIn: { provider: string; id: string; name: string } | null =
		fixtureEnv.MOMO_TEST_STAND_IN === "1" ? { provider: model.provider, id: model.id, name: model.name } : null;
	if (standIn) Object.assign(model, { provider: "openai-codex", id: "gpt-6.1-sol", name: "GPT-6.1 SOL" });
	const lanes: Record<"steering" | "followUp", string[]> = { steering: [], followUp: [] };
	let isStreaming = false;
	/** A `fixture flow` run's compaction is under way (`compact-start` until `compact-end` or the turn's end). */
	let isCompacting = false;
	/** The thinking selector and effort; `fixture reply actions` turns stock auto on and classifies the turn high. */
	let thinking = { level: "medium", configured: "medium" };
	/** `fixture usage limit` and `fixture rate limit` stop a turn on the provider's quota; its account resets at this time. */
	let usageLimitResetAt: number | undefined;
	/** `fixture rate limit`: the provider refuses every request until the account resets, a `/retry` included. */
	let rateLimited = false;
	/** `fixture network error` ends a turn on a dropped connection; stock `/retry` runs it again. */
	let networkFailed = false;
	/** `fixture socket drop`: stock's auto-retry saga in flight (its timer and attempt), until it gives up or `abort_retry`. */
	let socketRetry: { timer: NodeJS.Timeout; attempt: number; failed: AgentMessage } | undefined;
	const SOCKET_CLOSED = "The socket connection was closed unexpectedly before the response completed";
	/** The wait the provider names for `fixture rate limit` (`MOMO_TEST_RETRY_AFTER_MS`; default a model's weekly limit). */
	const RETRY_AFTER_MS = Number(fixtureEnv.MOMO_TEST_RETRY_AFTER_MS ?? 319_918_000);
	/** A reply refused at an account limit as stock journals it: the provider's body, then the wait its header named. */
	const RATE_LIMIT_ERROR = `429 {"type":"error","error":{"type":"rate_limit_error","message":"This request would exceed your account's rate limit. Please try again later."},"request_id":"req_fixture"} retry-after-ms=${RETRY_AFTER_MS}`;
	// Stock `--session <file>`: the process boots on that stored session (a tab
	// opened on a fork, a restored tab), so get_state already names it.
	if (flags["--session"] && fs.existsSync(flags["--session"])) {
		const header = loadJournal(flags["--session"]);
		resumed = { ...header, id: header.id ?? sessionId, file: flags["--session"] };
		sessionTitle = header.title ?? "";
		// Stock `/retry` reads the failed reply from the session, not from process memory: an omp
		// started on a session whose last reply lost the connection still retries it.
		const last = [...entries].reverse().find(entry => entry.type === "message")?.message as AgentMessage | undefined;
		networkFailed = last?.role === "assistant" && /fetch failed/.test(last.errorMessage ?? "");
	}
	/** Stock `/btw` history, newest first. */
	const btwRecords: object[] = [];
	/** The session's todo list and the bridge's reading of it (todo-drift.ts), set by `fixture todo behind`. */
	let todoPhases: Array<{ name: string; tasks: Array<{ content: string; status: string }> }> = [];
	const noDrift: TodoDriftState = { changedAt: null, stale: null, received: [], receivedCount: 0 };
	let todoDrift = noDrift;
	// Stock `get_state`: cwd and the pause gate come from the bridge's `composer.state`.
	const state = () => ({
		model,
		thinkingLevel: thinking.level,
		isStreaming,
		isCompacting,
		steeringMode: "all",
		followUpMode: "all",
		interruptMode: "immediate",
		sessionId: fresh?.id ?? resumed?.id ?? sessionId,
		...(fresh
			? fresh.file
				? { sessionFile: fresh.file }
				: {}
			: resumed
				? { sessionFile: resumed.file }
				: sessionFile
					? { sessionFile }
					: {}),
		// Stock reports no name for an unnamed session; a made-up one would read as the session's real name.
		...(sessionTitle ? { sessionName: sessionTitle } : {}),
		autoCompactionEnabled: true,
		queuedMessageCount: lanes.steering.length + lanes.followUp.length,
		hasPendingAsyncWork: false,
		isSettled: !isStreaming,
		queuedMessages: { steering: [...lanes.steering], followUp: [...lanes.followUp] },
		todoPhases,
		fastModeEnabled: false,
		tokensPerSecond: null,
		fastModeActive: false,
		slowModeSupported,
		slowModeEnabled,
		...(slowModeSupported ? { slowModeScope: "session" } : {}),
		messageCount: entries.length,
		systemPrompt: [],
		dumpTools: autopilot.dumpTools() ?? [],
		contextUsage: { tokens: 74_800, contextWindow: 128_000, percent: 58 },
	});
	const botHome = () => {
		const live = state();
		return {
			cwd: (!fresh && resumed?.cwd) || process.cwd(),
			sessionId: live.sessionId,
			sessionPath: live.sessionFile,
		};
	};
	/** Stock `/slow` applies to the model only with `MOMO_TEST_SLOW_MODE=1` (other suites keep their Run settings). */
	const slowModeSupported = fixtureEnv.MOMO_TEST_SLOW_MODE === "1";
	let slowModeEnabled = false;
	/** The subagent of `fixture background subagent` still works (until `fixture:finish-background`). */
	let backgroundSubagent = false;
	/** A user `!` bash held open by `fixture:hold-bash` until `abort_bash` settles it. */
	let heldBash: ((data: unknown) => void) | undefined;
	let streamTimer: Timer | undefined;
	let streamChunks = 0;
	/** The reply `fixture stream parts` streams, held open until `fixture:finish:parts` commits it. */
	let streamedParts: AgentMessage | undefined;
	/** `fixture stream parts paused` holds its stream at these steps, one `fixture:parts:resume` each. */
	let partsGates: number[] = [];
	/** Ends the `fixture narrated then work` reply held after its text, and runs on (`fixture:narrated:resume`). */
	let narratedResume: (() => void) | undefined;
	let streamTick: (() => void) | undefined;
	/** get_subagents roster; `fixture:subagents` fills it (running, finished, nested). */
	let subagentRoster: SubagentSnapshot[] = [];
	/** The goal `fixture:board` sets, as `goal` reports it. */
	let boardGoal: Record<string, unknown> | undefined;
	/** `fixture:board` gives the fixture provider a subscription account with two usage windows. */
	let boardUsage = false;
	/** `fixture:usage-accounts:N` (1..5): that many subscription accounts, the second of the fixture's own provider. */
	let usageAccounts: Array<Record<string, unknown>> | undefined;
	/**
	 * `MOMO_TEST_USAGE_ACCOUNTS=many`: the owner's shape, four Claude accounts and four ChatGPT accounts (made-up
	 * addresses), the session on one Claude account: a Fable window beside 5H and 7D on Claude, one account without a
	 * 5H window, one at its limit, one near it, one with an address too long for a line. `fixture:usage-accounts:N`
	 * replaces it.
	 */
	const ownerUsage = (): Array<Record<string, unknown>> | undefined => {
		if (fixtureEnv.MOMO_TEST_USAGE_ACCOUNTS === "credits")
			return creditAccountUsage()
				.filter(report => report.provider === "anthropic")
				.map(report => ({ ...report }));
		if (fixtureEnv.MOMO_TEST_USAGE_ACCOUNTS === "blocked")
			return blockedAccountUsage().map(report => ({ ...report }));
		if (fixtureEnv.MOMO_TEST_USAGE_ACCOUNTS !== "many") return undefined;
		const now = Date.now();
		const HOUR = 3_600_000;
		interface Row {
			provider: string;
			id: number;
			account: string;
			/** Window id, share used, hours until it resets, and the model a model's own window belongs to. */
			windows: Array<[span: string, used: number, resetsInHours: number, model?: string]>;
			rest?: Record<string, unknown>;
		}
		const rows: Row[] = [
			{
				provider: "anthropic",
				id: 1,
				account: "work@example.com",
				windows: [
					["5h", 0.62, 2.1],
					["7d", 0.41, 100],
					["7d", 0.12, 90, "Fable"],
				],
			},
			{
				provider: "anthropic",
				id: 2,
				account: "home@example.com",
				windows: [
					["5h", 0.15, 4.1],
					["7d", 0.39, 96],
					["7d", 0.07, 90, "Fable"],
				],
				rest: { active: true, lastUsedAt: now - 30_000 },
			},
			{
				provider: "anthropic",
				id: 3,
				account: "a.very.long.address.that.must.wrap.whole@subdomain.example-company.example.com",
				windows: [
					["7d", 0.92, 72],
					["7d", 0.88, 90, "Fable"],
				],
			},
			{
				provider: "anthropic",
				id: 4,
				account: "spare@example.com",
				windows: [
					["5h", 0.3, 3],
					["7d", 1, 48],
				],
				rest: { resetAt: now + 48 * HOUR },
			},
			{
				provider: "openai-codex",
				id: 11,
				account: "codex1@example.com",
				windows: [
					["5h", 0.3, 3],
					["7d", 0.97, 120],
				],
			},
			{
				provider: "openai-codex",
				id: 12,
				account: "codex2@example.com",
				windows: [
					["5h", 1, 1],
					["7d", 0.61, 72],
				],
				rest: { resetAt: now + HOUR },
			},
			{
				provider: "openai-codex",
				id: 13,
				account: "codex3@example.com",
				windows: [
					["5h", 0.05, 4],
					["7d", 0.2, 144],
				],
			},
			{
				provider: "openai-codex",
				id: 14,
				account: "codex4@example.com",
				windows: [
					["5h", 0, 5],
					["7d", 0, 168],
				],
			},
		];
		const label = (span: string, model?: string) => {
			if (model) return `Claude 7 Day (${model})`;
			return span === "5h" ? "5 hour" : "7 day";
		};
		return rows.map(({ provider, id, account, windows, rest }) => ({
			provider,
			fetchedAt: now - 90_000,
			account,
			credentialId: id,
			limits: windows.map(([span, used, hours, model]) => ({
				id: `${provider}:${span}${model ? `:${model.toLowerCase()}` : ""}`,
				label: label(span, model),
				windowId: span,
				usedFraction: used,
				resetsAt: now + hours * HOUR,
			})),
			...rest,
		}));
	};
	/** Stock's `RpcSubagentsTracker`: the stream starts off and writes no `subagent_*` frame until the GUI asks. */
	let subagentSubscription = "off";
	/**
	 * `MOMO_TEST_LOGIN=1`: Anthropic is a signed-out OAuth provider the
	 * providers screen can sign in to; other suites keep the one fixture provider.
	 * `MOMO_TEST_MODELS=1` (with it) gives Settings › Models data to show:
	 * Anthropic starts signed in with two accounts and their quota, and the
	 * model roles and usage reads answer.
	 */
	const loginProvider = fixtureEnv.MOMO_TEST_LOGIN === "1";
	const modelsData = loginProvider && fixtureEnv.MOMO_TEST_MODELS === "1";
	const firstRunSignIn = fixtureEnv.MOMO_TEST_SIGNED_OUT === "1";
	const firstRunDir = firstRunSignIn ? process.env.PI_CODING_AGENT_DIR : undefined;
	// Only the fact of a successful fixture login survives a relaunch, never its paste or callback.
	const loginMarker = firstRunDir && nodePath.join(firstRunDir, "fixture-claude-signed-in");
	let anthropicSignedIn = modelsData || Boolean(loginMarker && fs.existsSync(loginMarker));
	let anthropicAccounts = modelsData
		? [
				{ credentialId: 1, label: "work@example.com", detail: "Claude Max · Work", type: "oauth", active: true },
				{ credentialId: 2, label: "home@example.com", detail: "Claude Pro", type: "oauth", active: false },
			]
		: [];
	// `MOMO_TEST_MANY_PROVIDERS=1` (with MOMO_TEST_MODELS) starts with several long-tail providers
	// connected and one the brand marks do not know, for the provider list's captures and tests.
	// `MOMO_TEST_OPENROUTER=1` (with MOMO_TEST_MODELS) starts with OpenRouter connected by API key and
	// offering models that read like the Anthropic subscription's (the model lists' provider groups).
	const openRouterModels = modelsData && fixtureEnv.MOMO_TEST_OPENROUTER === "1";
	// `MOMO_TEST_FALLBACK=1` (with MOMO_TEST_MODELS): the owner's fallback setup of 12 Nov 2026. Default on Claude
	// Fable 5.2, Task on Opus 5.5, ChatGPT connected with GPT-6.1 SOL, and stock's retry settings as his config.yml has
	// them (`retry.fallbackOn: usage-limit`, one wildcard row per provider), each from the global layer.
	const fallbackData = modelsData && fixtureEnv.MOMO_TEST_FALLBACK === "1";
	/** Long-tail providers connected through the API-key sign-in below (`login` with an `input` for the key). */
	const apiKeyProviders = new Set<string>([
		...(fixtureEnv.MOMO_TEST_MANY_PROVIDERS === "1" ? ["deepseek", "groq", "openrouter", "acme-gateway"] : []),
		...(openRouterModels ? ["openrouter"] : []),
		...(fallbackData ? ["openai-codex"] : []),
	]);
	/** Ids a later "Add another account" sign-in hands out, after the two seeded accounts. */
	let nextCredentialId = 3;
	/** Background jobs `composer.cancel_job` stopped; they then list as cancelled, the way stock reports them. */
	const cancelledJobs = new Set<string>();
	/** The `login` in flight: its open_url and input request ids, and how it ends. */
	let pendingLogin: { urlId: string; inputId: string; finish: (value: string | undefined) => void } | undefined;
	/** Code-paste requests a finished browser sign-in left open; stock resolves their late answers silently. */
	const leftoverLoginInputs = new Set<string>();
	const values: Record<string, unknown> = {
		"approval.mode": "ask",
		"tools.approvalMode": "yolo",
		hideThinkingBlock: false,
		proseOnlyThinking: true,
		omitThinking: false,
		"display.showTokenUsage": false,
		"display.collapseCompacted": true,
		"goal.statusInFooter": true,
		"speech.enabled": false,
		"stt.enabled": false,
		"paste.largeMenuThreshold": 100,
		emojiAutocomplete: true,
		"theme.dark": "dark",
		"theme.light": "light",
		"theme.mode": "dark",
		"security.enabled": false,
		"compaction.reserveTokens": 8192,
	};
	// MOMO_TEST_WORKTREE_LIFECYCLE=<onStart>:<onExit> sets stock's per-session
	// worktree settings (worktree-lifecycle.e2e.ts); unset leaves them out, so no
	// tab starts in a worktree.
	const worktreeLifecycle = /^(off|ask|create):(keep|ask|remove)$/.exec(fixtureEnv.MOMO_TEST_WORKTREE_LIFECYCLE ?? "");
	if (worktreeLifecycle) {
		values["worktree.onStart"] = worktreeLifecycle[1];
		values["worktree.onExit"] = worktreeLifecycle[2];
	}
	if (fallbackData) {
		values["retry.modelFallback"] = true;
		values["retry.fallbackOn"] = "usage-limit";
		values["retry.fallbackChains"] = {
			"anthropic/*": ["openai-codex/gpt-6.1-sol"],
			"openai-codex/*": ["anthropic/claude-fable-5-2"],
		};
	}
	const stats = {
		sessionId,
		userMessages: 0,
		assistantMessages: 0,
		toolCalls: 0,
		toolResults: 0,
		totalMessages: 0,
		tokens: { input: 0, output: 0, reasoning: 0, cacheRead: 0, cacheWrite: 0, total: 0 },
		cost: 0,
		premiumRequests: 0,
	};
	/**
	 * Every stdin command and bridge request, one JSON line each, keyed by `type`
	 * (bridge: the method name) and tagged `recordedBy` with this process's
	 * session id, so a multi-tab test can tell which tab's omp received it. The
	 * first line of each process is its `launch`: argv and working directory.
	 */
	const record = (frame: object) => {
		if (fixtureEnv.MOMO_TEST_RECORD)
			fs.appendFileSync(fixtureEnv.MOMO_TEST_RECORD, `${JSON.stringify({ ...frame, recordedBy: sessionId })}\n`);
	};
	record({
		type: "launch",
		argv: process.argv.slice(2),
		cwd: process.cwd(),
	});

	/**
	 * `MOMO_TEST_RECAP={"text": "...", "delayMs": 300}` stands in for stock's idle recap as the bridge shows it
	 * (resources/gui-bridge/idle-maintenance.ts): after a turn ends, a `recap` custom message arrives once the window has
	 * passed, unless the composer holds a draft; `idle_maintenance_draft` reports the draft like the real bridge.
	 * Unset: no recap.
	 */
	const recapScript = JSON.parse(fixtureEnv.MOMO_TEST_RECAP ?? "null") as {
		text: string;
		delayMs?: number;
	} | null;
	let recapDraftEmpty = true;
	let recapPending = false;
	let recapTimer: NodeJS.Timeout | undefined;
	const cancelRecap = () => {
		clearTimeout(recapTimer);
		recapTimer = undefined;
	};
	const scheduleRecap = () => {
		cancelRecap();
		if (!recapScript || !recapPending || !recapDraftEmpty) return;
		recapTimer = setTimeout(() => {
			recapTimer = undefined;
			recapPending = false;
			const message: AgentMessage = {
				role: "custom",
				customType: "recap",
				content: recapScript.text,
				display: true,
				details: { recap: recapScript.text },
				timestamp: Date.now(),
			};
			write({ type: "message_start", message });
			appendMessage(message);
			write({ type: "message_end", message });
		}, recapScript.delayMs ?? 300);
	};
	// Stock framing (rpc-frame.ts): under protocol v2 a frame over 1 MiB is split into base64 `rpc_chunk` lines.
	const MAX_FRAME_BYTES = 1_048_576;
	const MAX_REASSEMBLED_BYTES = 67_108_864;
	const CHUNK_PAYLOAD_BYTES = 262_144;
	let protocolVersion = 1;
	let chunkSequence = 0;
	/**
	 * `MOMO_TEST_REPLAY_FRAMES` (e2e/event-replay.e2e.ts): every message and tool frame goes
	 * out a second time behind the next frame, so the GUI sees each one late and twice.
	 */
	const replayFrames = fixtureEnv.MOMO_TEST_REPLAY_FRAMES === "1";
	let pendingReplay = "";
	const write = (frame: object) => {
		if ("type" in frame && frame.type === "agent_start") {
			cancelRecap();
			// The bridge's next-prompt engine: a new run makes the session's last suggestion stale.
			nextPromptRunStarted();
		}
		if ("type" in frame && typeof frame.type === "string" && frame.type.startsWith("subagent_")) {
			if (subagentSubscription === "off") return;
			if (frame.type === "subagent_event" && subagentSubscription !== "events") return;
		}
		const json = JSON.stringify(frame);
		const bytes = Buffer.from(json, "utf8");
		if (protocolVersion < 2 || bytes.byteLength <= MAX_FRAME_BYTES) {
			if (!replayFrames) {
				process.stdout.write(`${json}\n`);
				return;
			}
			process.stdout.write(`${json}\n${pendingReplay}`);
			const replayable =
				"type" in frame && typeof frame.type === "string" && /^(message|tool_execution)_/.test(frame.type);
			pendingReplay = replayable ? `${json}\n` : "";
			return;
		}
		const chunkId = `fixture-${++chunkSequence}`;
		const total = Math.ceil(bytes.byteLength / CHUNK_PAYLOAD_BYTES);
		let lines = "";
		for (let index = 0; index < total; index++) {
			const data = bytes.subarray(index * CHUNK_PAYLOAD_BYTES, (index + 1) * CHUNK_PAYLOAD_BYTES).toString("base64");
			lines += `${JSON.stringify({ type: "rpc_chunk", chunkId, index, count: total, byteLength: bytes.byteLength, data })}\n`;
		}
		process.stdout.write(lines);
	};
	const emitQueue = () =>
		write({ type: "queue_update", steering: [...lanes.steering], followUp: [...lanes.followUp] });
	const endTurn = (messages: AgentMessage[]) => {
		isStreaming = false;
		write({ type: "agent_end", messages });
		recapPending = true;
		noteTitleTurn();
		scheduleRecap();
		scheduleNextPrompt("turn");
	};
	/** Stock `abortRetry` during the saga's backoff: "Retry cancelled", then the terminal `agent_end`. False when no saga waits. */
	const cancelSocketRetry = (): boolean => {
		if (!socketRetry) return false;
		clearTimeout(socketRetry.timer);
		write({ type: "auto_retry_end", success: false, attempt: socketRetry.attempt, finalError: "Retry cancelled" });
		const failed = socketRetry.failed;
		socketRetry = undefined;
		endTurn([failed]);
		return true;
	};
	/**
	 * Stock's goal continuation (rpc-goal.ts `#scheduleContinuation`): `goal create` on an idle session starts the goal's
	 * own turn at once, ahead of a prompt the host sends right after it. Only with `MOMO_TEST_GOAL_TURN` (JSON
	 * `{holdMs?, complete?}`): the turn runs `holdMs` (default 300), takes the queued steers as stock's loop does, and
	 * with `complete` ends the goal as stock's `goal` tool does (`goal_updated` complete, state exiting, then no goal).
	 */
	const goalTurnScript: { holdMs?: number; complete?: boolean } | undefined = (() => {
		try {
			return fixtureEnv.MOMO_TEST_GOAL_TURN ? JSON.parse(fixtureEnv.MOMO_TEST_GOAL_TURN) : undefined;
		} catch {
			return undefined;
		}
	})();
	let goalTurnRunning = false;
	const startGoalTurn = () => {
		if (!goalTurnScript || isStreaming || boardGoal?.status !== "active") return;
		isStreaming = true;
		goalTurnRunning = true;
		write({ type: "agent_start" });
		setTimeout(() => {
			const turn: AgentMessage[] = [];
			const steers = lanes.steering.splice(0);
			if (steers.length > 0) emitQueue();
			for (const text of steers) {
				const message: AgentMessage = {
					role: "user",
					content: [{ type: "text", text }],
					steering: true,
					timestamp: Date.now(),
				};
				appendMessage(message);
				write({ type: "message_start", message });
				write({ type: "message_end", message });
				turn.push(message);
			}
			const answer: AgentMessage = {
				role: "assistant",
				content: [{ type: "text", text: "Local fixture reply" }],
				timestamp: Date.now(),
				provider: model.provider,
				model: model.id,
				stopReason: "stop",
			};
			appendMessage(answer);
			write({ type: "message_end", message: answer });
			turn.push(answer);
			if (goalTurnScript.complete && boardGoal) {
				const completed = { ...boardGoal, status: "complete" };
				write({
					type: "goal_updated",
					goal: completed,
					state: { enabled: false, mode: "exiting", reason: "completed", goal: completed },
				});
				boardGoal = undefined;
			}
			goalTurnRunning = false;
			endTurn(turn);
		}, goalTurnScript.holdMs ?? 300);
	};
	/** Stock's `subagent_lifecycle` frame for one roster subagent (any subscription level but `off`). */
	const writeLifecycle = (agent: SubagentSnapshot, status: "started" | "completed") =>
		write({
			type: "subagent_lifecycle",
			payload: {
				id: agent.id,
				agent: agent.agent,
				agentSource: "bundled",
				description: agent.description,
				status,
				parentSubagentId: agent.parentSubagentId,
				index: agent.index,
			},
		});

	// The gui-bridge extension's end of `MOMO_BRIDGE`: `{id, method, params}` in,
	// `{id, ok, result|error}` and pushed `{event}` out (resources/gui-bridge/index.ts).
	type Params = Record<string, unknown>;
	type Reply = (result: unknown) => void;
	const bridgeClients = new Set<net.Socket>();
	/** The bridge's settings and role writes push config_update, as `resources/gui-bridge/settings.ts` does. */
	const emitConfigUpdate = () => {
		const frame = `${JSON.stringify({ event: { type: "config_update", model, thinkingLevel: "medium" } })}\n`;
		for (const socket of bridgeClients) socket.write(frame);
	};
	/**
	 * The built-in prompt suggestions (gui-bridge modes/next-prompt.ts). Switches come from
	 * `MOMO_NEXT_PROMPT` and `next_prompt_set`; `MOMO_TEST_NEXT_PROMPT` scripts the model's answers:
	 * `candidates` (best first), `inline` (the ghost continuation, null for none), `fail` (every suggestion
	 * request is refused with that reason), `legacy` (state.legacyExtension), `latencyMs`, `model`.
	 */
	const nextPromptScript: {
		candidates?: string[];
		inline?: string | null;
		fail?: NextPromptUnavailable;
		legacy?: boolean;
		latencyMs?: number;
		model?: string;
	} = (() => {
		try {
			return JSON.parse(fixtureEnv.MOMO_TEST_NEXT_PROMPT ?? "{}");
		} catch {
			return {};
		}
	})();
	let nextPromptSettings: NextPromptSettings = parseNextPromptEnv(process.env.MOMO_NEXT_PROMPT);
	/** The user's composer draft is empty (`next_prompt_draft`); a suggestion is only made over an empty one. */
	let nextPromptDraftEmpty = true;
	/**
	 * Main says a window, phone or paired device shows the tab (`next_prompt_shown`): a hidden tab's trigger asks
	 * nothing (`nextPromptSkipped` remembers it) and showing the tab asks then, as the bridge's gate does.
	 */
	let nextPromptShown = true;
	let nextPromptSkipped: NextPromptTrigger | undefined;
	let nextPromptFailure: { reason: NextPromptUnavailable; detail: string } | undefined;
	let nextPromptTimer: NodeJS.Timeout | undefined;
	const nextPromptRequests = { suggest: 0, inline: 0 };
	const nextPromptUsed = (): NextPromptModelUsed => ({
		model: nextPromptScript.model ?? "fixture/smol",
		role: "smol",
	});
	const nextPromptState = (): NextPromptState => ({
		...nextPromptSettings,
		legacyExtension: nextPromptScript.legacy === true,
		...(nextPromptFailure
			? { unavailable: nextPromptFailure.reason, detail: nextPromptFailure.detail }
			: { model: nextPromptUsed() }),
		requests: { ...nextPromptRequests },
	});
	/**
	 * The session's last suggestion (the bridge's `kept`): set by every ready frame, emptied by a new run, and read
	 * once from the journal (`NEXT_PROMPT_ENTRY`, written only with `MOMO_TEST_SESSION_FILES`) by an omp started
	 * on the session, valid while no message followed it. `undefined`: the journal was not read yet.
	 */
	let nextPromptKept: Omit<NextPromptLast, "sessionFile" | "sessionId"> | null | undefined;
	const nextPromptFromJournal = (): Omit<NextPromptLast, "sessionFile" | "sessionId"> | null => {
		const branch = activeBranch();
		for (let index = branch.length - 1; index >= 0; index--) {
			const entry = branch[index];
			if (entry?.type === "message") return null;
			if (entry?.type === "custom" && entry.customType === NEXT_PROMPT_ENTRY) {
				const data = entry.data as { id?: unknown; candidates?: unknown; at?: unknown } | undefined;
				return Array.isArray(data?.candidates) && typeof data.at === "number"
					? {
							...(typeof data.id === "string" ? { id: data.id } : {}),
							candidates: data.candidates.map(String),
							at: data.at,
							used: nextPromptUsed(),
						}
					: null;
			}
		}
		return null;
	};
	const nextPromptLastState = (): NextPromptState => {
		const state = nextPromptState();
		if (!nextPromptSettings.suggestions) return state;
		if (nextPromptKept === undefined) nextPromptKept = nextPromptFromJournal();
		return nextPromptKept ? { ...state, last: { ...nextPromptKept, ...nextPromptSession() } } : state;
	};
	const nextPromptRunStarted = () => {
		nextPromptKept = { candidates: [], at: Date.now() };
		nextPromptSkipped = undefined;
	};
	const pushBridgeEvent = (event: object) => {
		const frame = `${JSON.stringify({ event })}\n`;
		for (const socket of bridgeClients) socket.write(frame);
	};
	/** Sessions sharing a checkout (./checkout-peers.ts): main's pushes, and agent turns played through the bridge's guard. */
	const checkout = createCheckoutFake({ write, appendMessage, endTurn, model });
	/** Autopilot's bridge methods, frames and Goal continuation (./autopilot.ts; `MOMO_TEST_AUTOPILOT` scripts the cycles). */
	const autopilot = createAutopilotFake({
		write,
		pushBridgeEvent,
		record,
		entries: () => entries,
		appendCustom: (customType, data) => append({ type: "custom", customType, data }, Date.now()),
		appendModeChange: mode => append({ type: "mode_change", mode }, Date.now()),
		modeChanges: () =>
			entries.flatMap(entry =>
				entry.type === "mode_change" && typeof entry.mode === "string"
					? [{ type: entry.type, mode: entry.mode, timestamp: entry.timestamp }]
					: [],
			),
		appendMessage,
		isStreaming: () => isStreaming,
		setStreaming: streaming => {
			isStreaming = streaming;
		},
		endTurn,
		getGoal: () => boardGoal,
		setGoal: goal => {
			boardGoal = goal;
		},
		takeSteers: () => {
			const steers = lanes.steering.splice(0);
			if (steers.length > 0) emitQueue();
			return steers;
		},
		stats,
		model,
		setUsageLimitResetAt: at => {
			usageLimitResetAt = at;
		},
		cwd: () => process.cwd(),
	});
	autopilot.load();
	const emitNextPromptConfig = () => pushBridgeEvent({ type: "next_prompt_config", ...nextPromptState() });
	/**
	 * Automatic session titles (gui-bridge modes/auto-title.ts). Only with `MOMO_TEST_AUTO_TITLE` (JSON `{latencyMs?,
	 * fail?}`): every other spec keeps its untitled session. The fixture names the session "Auto N: <prompt>" as the
	 * bridge does: after the first prompt, and again after two more finished turns while the sub-switch is on. A typed
	 * name (`set_session_name`) stays: later titles are journaled beside it (`momo.auto-title`) and reported as
	 * `session_info_update.autoTitle`, as is the automatic title a typed name went over; `regenerate_title` names the
	 * session again and makes it automatic. Titles are journaled as stock does (`title_change`) so the session list reads
	 * them. `MOMO_AUTO_TITLE` and `auto_title_set` carry the switches.
	 */
	const autoTitleScript: { latencyMs?: number; fail?: boolean } | undefined = (() => {
		try {
			return fixtureEnv.MOMO_TEST_AUTO_TITLE ? JSON.parse(fixtureEnv.MOMO_TEST_AUTO_TITLE) : undefined;
		} catch {
			return undefined;
		}
	})();
	const autoTitleLatency = Math.max(1, autoTitleScript?.latencyMs ?? 1);
	let autoTitleSettings: AutoTitleSettings = parseAutoTitleEnv(process.env.MOMO_AUTO_TITLE);
	let titleIsAuto = false;
	/** The newest automatic title beside a typed name (or the one the typed name went over). */
	let autoBeside = "";
	let titleGeneration = 0;
	let titleTurns = 0;
	let lastPromptText = "";
	const autoTitleRequests = { first: 0, evolve: 0, regenerate: 0 };
	/** The title the fixture keeps current: the name while automatic, else the automatic title beside it. */
	const currentAuto = () => (titleIsAuto ? sessionTitle : sessionTitle ? autoBeside : "");
	const nameAuto = (kind: keyof typeof autoTitleRequests): string => {
		autoTitleRequests[kind]++;
		titleGeneration++;
		const next = `Auto ${titleGeneration}: ${lastPromptText.slice(0, 40)}`;
		titleTurns = 0;
		if (sessionTitle && !titleIsAuto && kind !== "regenerate") {
			autoBeside = next;
			append({ type: "custom", customType: AUTO_TITLE_ENTRY, data: { title: next } }, Date.now());
			pushBridgeEvent({ type: "session_info_update", autoTitle: next, sessionId: state().sessionId });
			return next;
		}
		const typedOver = sessionTitle && !titleIsAuto;
		sessionTitle = next;
		titleIsAuto = true;
		titleSource = typedOver ? "user" : "auto";
		append(
			{ type: "title_change", title: next, source: titleSource, ...(typedOver ? { trigger: TITLE_TRIGGER } : {}) },
			Date.now(),
		);
		pushBridgeEvent({ type: "session_info_update", title: sessionTitle, sessionId: state().sessionId });
		if (typedOver) pushBridgeEvent({ type: "session_info_update", autoTitle: null, sessionId: state().sessionId });
		return sessionTitle;
	};
	const noteTitlePrompt = (message: string) => {
		lastPromptText = message;
		if (!autoTitleScript || !titleEffective(autoTitleSettings) || currentAuto()) return;
		setTimeout(() => {
			if (!currentAuto()) nameAuto("first");
		}, autoTitleLatency);
	};
	const noteTitleTurn = () => {
		if (!autoTitleScript || !currentAuto() || !evolveEffective(autoTitleSettings)) return;
		if (++titleTurns < 2) return;
		setTimeout(() => {
			if (currentAuto()) nameAuto("evolve");
		}, autoTitleLatency);
	};
	/**
	 * Judge-model assists (gui-bridge modes/judge-assist.ts). `MOMO_TEST_JUDGE_ASSIST` is JSON that makes the fake
	 * judge decide: `{"preview": "error"|"blank"}`
	 * answers `judge_assist.preview_check` with that problem (`judged: true`). `{"available": true}`, or any `preview`
	 * value, makes `judge_assist.available` answer true (a native judge that takes images); otherwise it is false, as
	 * with no native judge, and the callers skip their extra work. Unset: nothing is decided. The switch
	 * (`MOMO_JUDGE_ASSIST`, `judge_assist_set`) turns the fake judge off like the real one, and
	 * `judge_assist_set` refuses a non-boolean `enabled` like the real bridge.
	 */
	const judgeAssistScript: { preview?: "error" | "blank"; available?: boolean } = (() => {
		try {
			return fixtureEnv.MOMO_TEST_JUDGE_ASSIST ? JSON.parse(fixtureEnv.MOMO_TEST_JUDGE_ASSIST) : {};
		} catch {
			return {};
		}
	})();
	let judgeAssistEnabled = parseJudgeAssistEnv(process.env.MOMO_JUDGE_ASSIST);
	/** The session identity as get_state reports it: what the renderer keys the memory by. */
	const nextPromptSession = () => {
		const current = state();
		return {
			sessionId: current.sessionId,
			...("sessionFile" in current ? { sessionFile: current.sessionFile } : {}),
		};
	};
	const emitNextPrompt = (trigger: NextPromptTrigger) => {
		nextPromptTimer = undefined;
		if (!nextPromptSettings.suggestions || !nextPromptDraftEmpty) return;
		nextPromptRequests.suggest++;
		const ms = Math.max(1, nextPromptScript.latencyMs ?? 1);
		if (nextPromptScript.fail) {
			nextPromptFailure = { reason: nextPromptScript.fail, detail: `fixture: ${nextPromptScript.fail}` };
			pushBridgeEvent({
				type: "next_prompt_update",
				status: "unavailable",
				trigger,
				reason: nextPromptFailure.reason,
				detail: nextPromptFailure.detail,
				ms,
				...nextPromptSession(),
			});
			emitNextPromptConfig();
			return;
		}
		const recovered = nextPromptFailure !== undefined;
		nextPromptFailure = undefined;
		const candidates = nextPromptScript.candidates ?? [
			"Run the tests",
			"Commit these changes",
			"Explain what you changed",
		];
		const id = randomUUID();
		nextPromptKept = { id, candidates, at: Date.now(), used: nextPromptUsed() };
		if (sessionFile) append({ type: "custom", customType: NEXT_PROMPT_ENTRY, data: nextPromptKept }, Date.now());
		pushBridgeEvent({
			type: "next_prompt_update",
			status: "ready",
			id,
			trigger,
			candidates,
			used: nextPromptUsed(),
			ms,
			...nextPromptSession(),
		});
		if (recovered) emitNextPromptConfig();
	};
	/** One suggestion after `trigger`, unless a draft is in the way or nobody shows the tab; typing aborts it while pending. */
	const scheduleNextPrompt = (trigger: NextPromptTrigger) => {
		if (!nextPromptSettings.suggestions || !nextPromptDraftEmpty) return;
		if (!nextPromptShown) {
			nextPromptSkipped = trigger;
			return;
		}
		clearTimeout(nextPromptTimer);
		nextPromptTimer = setTimeout(() => emitNextPrompt(trigger), nextPromptScript.latencyMs ?? 0);
	};
	/** Security off and nothing scanned; the page's other states are component-tested (SecuritySection.test.tsx). */
	const securityDashboard = (): RpcSecurityDashboardResult => ({
		enabled: false,
		modelReady: true,
		modelLabel: "Local fixture",
		repositoryRoot: process.cwd(),
		scans: [],
		operations: [],
	});
	const SCHEMA_TABS = ["context", "model", "providers", "tasks", "files", "shell", "tools", "memory", "interaction"];
	/** `MOMO_TEST_MODELS`: the catalog's long tail, signed out, as a real omp lists it. */
	const MODELS_PAGE_PROVIDERS = [
		["openai-codex", "OpenAI Codex"],
		["github-copilot", "GitHub Copilot"],
		["openrouter", "OpenRouter"],
		["deepseek", "DeepSeek"],
		["groq", "Groq"],
		["mistral", "Mistral"],
		["xai", "xAI"],
		["cerebras", "Cerebras"],
		["fireworks", "Fireworks"],
		["together", "Together AI"],
		["perplexity", "Perplexity"],
		...(fixtureEnv.MOMO_TEST_MANY_PROVIDERS === "1" ? [["acme-gateway", "Acme Gateway"]] : []),
	].map(([id, name]) => ({ id, name, authenticated: false, loginAvailable: true, disabled: false, modelCount: 0 }));
	const claudeModels = [
		{ ...model, id: "claude-opus-4-1", name: "Claude Opus 4.1", provider: "anthropic", contextWindow: 200000 },
		{ ...model, id: "claude-sonnet-4-5", name: "Claude Sonnet 4.5", provider: "anthropic", contextWindow: 1000000 },
	];
	/** `MOMO_TEST_FEATURED=1` (with MOMO_TEST_LOGIN): the catalog's sign-in rows beside Anthropic, signed out, as stock lists them (Grok has both its SuperGrok `xai-oauth` and API-key `xai` logins). */
	const FEATURED_PAGE_PROVIDERS = [
		...MODELS_PAGE_PROVIDERS,
		{
			id: "xai-oauth",
			name: "xAI Grok OAuth (SuperGrok or X Premium+)",
			authenticated: false,
			loginAvailable: true,
			disabled: false,
			modelCount: 0,
		},
	];
	// OpenRouter's catalog names models as their makers do. Stock appends a model a provider discovers after the
	// bundled ones (model-registry `#mergeResolvedModels`), so Anthropic's newest model comes after OpenRouter's.
	const routerModels = [
		{
			...model,
			id: "anthropic/claude-opus-4.1",
			name: "Claude Opus 4.1",
			provider: "openrouter",
			contextWindow: 200000,
		},
		{ ...model, id: "openai/gpt-5.4", name: "GPT-5.4", provider: "openrouter", contextWindow: 400000 },
		{
			...model,
			id: "anthropic/claude-sonnet-4.5",
			name: "Claude Sonnet 4.5",
			provider: "openrouter",
			contextWindow: 1000000,
		},
	];
	const discoveredClaude = {
		...model,
		id: "claude-opus-5",
		name: "Claude Opus 5",
		provider: "anthropic",
		contextWindow: 1000000,
	};
	// Report the manual models actually written by the first-run form. No provider is contacted.
	const firstRunKeys = () => {
		const file = firstRunDir && nodePath.join(firstRunDir, "models.yml");
		if (!file || !fs.existsSync(file)) return [];
		const config: unknown = Bun.YAML.parse(fs.readFileSync(file, "utf8"));
		if (!isTree(config) || !isTree(config.providers)) return [];
		return Object.entries(config.providers).flatMap(([id, entry]) => {
			if (!isTree(entry) || !entry.apiKey || !Array.isArray(entry.models)) return [];
			const models = entry.models.flatMap((row: unknown) =>
				isTree(row) && typeof row.id === "string"
					? [{ ...model, provider: id, id: row.id, name: typeof row.name === "string" ? row.name : row.id }]
					: [],
			);
			return [{ id, name: id, authenticated: true, authKind: "apikey", modelCount: models.length, models }];
		});
	};
	const fallbackModels = fallbackData
		? [
				{
					...model,
					id: "claude-fable-5-2",
					name: "Claude Fable 5.2",
					provider: "anthropic",
					contextWindow: 1000000,
				},
				{ ...model, id: "claude-opus-5-5", name: "Claude Opus 5.5", provider: "anthropic", contextWindow: 1000000 },
				{ ...model, id: "gpt-6.1-sol", name: "GPT-6.1 SOL", provider: "openai-codex", contextWindow: 400000 },
			]
		: [];
	// Keep the first model available for a return pick even after a live set_model.
	const startFile = fixtureEnv.MOMO_TEST_START_FILE;
	const original = { ...model };
	if (flags["--model"] === "fixture/handoff-fixture")
		Object.assign(model, { id: "handoff-fixture", name: "Handoff fixture" });
	const catalogModels = (keys = firstRunKeys()) => {
		const claude = (modelsData || firstRunSignIn) && anthropicSignedIn ? claudeModels : [];
		// While a fallback stands in, the person's own model is still one the picker lists.
		const own = standIn
			? [{ ...model, ...standIn }, model]
			: [startFile && model.provider !== original.provider ? original : model];
		for (const entry of keys) own.push(...entry.models);
		if (!openRouterModels || !apiKeyProviders.has("openrouter")) return [...own, ...claude, ...fallbackModels];
		return [...own, ...claude, ...routerModels, ...(claude.length > 0 ? [discoveredClaude] : [])];
	};
	const accountQuota: Record<
		number,
		{
			credentialId: number;
			state: string;
			remainingFraction: number;
			resetsAt?: number;
			/** Stock's shape (pi-ai `usage/claude.ts`): ids, English labels and canonical window ids. */
			limits: Array<{
				id: string;
				label: string;
				usedFraction: number;
				windowId: string;
				windowLabel: string;
				resetsAt?: number;
			}>;
			resetPasses?: Record<string, unknown>;
		}
	> = {
		1: {
			credentialId: 1,
			state: "healthy",
			remainingFraction: 0.62,
			limits: [
				{ id: "anthropic:5h", label: "Claude 5 Hour", usedFraction: 0.38, windowId: "5h", windowLabel: "5 Hour" },
				{ id: "anthropic:7d", label: "Claude 7 Day", usedFraction: 0.21, windowId: "7d", windowLabel: "7 Day" },
			],
		},
		2: {
			credentialId: 2,
			state: "depleted",
			remainingFraction: 0,
			resetsAt: Date.now() + 2 * 3_600_000,
			limits: [
				{ id: "anthropic:5h", label: "Claude 5 Hour", usedFraction: 1, windowId: "5h", windowLabel: "5 Hour" },
				{ id: "anthropic:7d", label: "Claude 7 Day", usedFraction: 0.64, windowId: "7d", windowLabel: "7 Day" },
			],
		},
	};
	// `MOMO_TEST_RESET_TICKETS=1` (with MOMO_TEST_MODELS): home@ holds two kinds of reset pass, as a real account
	// did (11 Nov 2026): a full reset Claude names next and a Fable launch reset, and a Fable window.
	if (modelsData && fixtureEnv.MOMO_TEST_RESET_TICKETS === "1") {
		const day = 86_400_000;
		const full = {
			clears: ["anthropic:5h", "anthropic:7d", "anthropic:7d:fable"],
			title: "One full limit reset",
			early: true,
			creditId: "full",
		};
		accountQuota[2].limits.push({
			id: "anthropic:7d:fable",
			label: "Claude 7 Day (Fable)",
			usedFraction: 0.12,
			windowId: "7d",
			windowLabel: "Claude 7 Day",
		});
		accountQuota[2].resetPasses = {
			...full,
			count: 2,
			usableCount: 1,
			expiresAt: Date.now() + 30 * day,
			redeemable: true,
			tickets: [
				{ ...full, count: 1, expiresAt: Date.now() + 30 * day },
				{
					clears: ["anthropic:5h", "anthropic:7d:fable"],
					title: "New model launch: one Fable reset",
					count: 1,
					expiresAt: Date.now() + 120 * day,
					early: false,
					creditId: "fable",
				},
			],
		};
	}
	/**
	 * `MOMO_TEST_USAGE_DRIFT=1` (with MOMO_TEST_MODELS): the quota moves
	 * between reads the way a live account does. Each window names its reset,
	 * and every usage read after the first spends 5% more of work@'s 5h window,
	 * so a surface that polls shows new numbers without being reopened.
	 */
	const usageDrift = modelsData && fixtureEnv.MOMO_TEST_USAGE_DRIFT === "1";
	let usageReads = 0;
	if (usageDrift) {
		for (const quota of Object.values(accountQuota)) {
			quota.limits = quota.limits.map(limit => ({
				...limit,
				resetsAt: Date.now() + (limit.windowId === "5h" ? 3 * 3_600_000 : 4 * 86_400_000),
			}));
		}
	}
	const readUsage = () => {
		if (!usageDrift || usageReads++ === 0) return;
		accountQuota[1].limits = accountQuota[1].limits.map(limit =>
			limit.windowId === "5h" ? { ...limit, usedFraction: Math.min(1, limit.usedFraction + 0.05) } : limit,
		);
	};
	const modelRoles: Record<string, string | undefined> = {
		default: "anthropic/claude-sonnet-4-5",
		slow: "anthropic/claude-opus-4-1",
		commit: "fixture/local-fixture",
	};
	if (fallbackData) {
		modelRoles.default = "anthropic/claude-fable-5-2";
		modelRoles.task = "anthropic/claude-opus-5-5";
	}
	/**
	 * `MOMO_TEST_CONFIG_YML=1`: settings and model roles persist in `$PI_CODING_AGENT_DIR/config.yml`, as stock keeps
	 * them: read when this omp starts (nested keys become setting paths, `modelRoles` the roles) and written on every
	 * `settings_set` and `model_role_set`, so the next omp of that agent dir starts with them. The schema then also
	 * lists a credential (`CREDENTIAL_SETTING`, stock `isCredential`: `secret`) and every entry carries its value, as
	 * stock's does; `settings_get` leaves the credential out, as stock's write-only secrets are.
	 */
	const configFile =
		fixtureEnv.MOMO_TEST_CONFIG_YML === "1" && process.env.PI_CODING_AGENT_DIR
			? nodePath.join(process.env.PI_CODING_AGENT_DIR, "config.yml")
			: undefined;
	const CREDENTIAL_SETTING = "search.apiKey";
	const isTree = (value: unknown): value is Record<string, unknown> =>
		value !== null && typeof value === "object" && !Array.isArray(value);
	const config: Record<string, unknown> = (() => {
		if (!configFile || !fs.existsSync(configFile)) return {};
		const parsed: unknown = Bun.YAML.parse(fs.readFileSync(configFile, "utf8"));
		return isTree(parsed) ? parsed : {};
	})();
	const loadConfig = (tree: Record<string, unknown>, prefix: string) => {
		for (const [key, value] of Object.entries(tree)) {
			if (prefix === "" && key === "modelRoles") continue;
			if (isTree(value)) loadConfig(value, `${prefix}${key}.`);
			else values[`${prefix}${key}`] = value;
		}
	};
	loadConfig(config, "");
	if (isTree(config.modelRoles))
		for (const [role, id] of Object.entries(config.modelRoles)) if (typeof id === "string") modelRoles[role] = id;
	/** Stock's global settings layer: `value` at the dotted `path` of config.yml (`undefined` removes it). */
	const saveConfig = (path: string, value: unknown) => {
		if (!configFile) return;
		const keys = path.split(".");
		let node = config;
		for (const key of keys.slice(0, -1)) {
			if (!isTree(node[key])) node[key] = {};
			node = node[key] as Record<string, unknown>;
		}
		const last = keys.at(-1) ?? path;
		if (value === undefined) Reflect.deleteProperty(node, last);
		else node[last] = value;
		fs.writeFileSync(configFile, Bun.YAML.stringify(config, null, 2));
	};
	/** With `configFile`: a schema answer that also lists the credential, and each entry's value, as stock's does. */
	const schemaOf = (schema: { tabs: unknown[]; entries: Array<{ path: string; [field: string]: unknown }> }) =>
		configFile
			? {
					...schema,
					entries: [
						...schema.entries,
						{
							path: CREDENTIAL_SETTING,
							type: "string",
							tab: "providers",
							label: "Search API key",
							description: "Credential of the search provider",
							secret: true,
						},
					].map(entry => ({ ...entry, value: values[entry.path] })),
				}
			: schema;
	/** A setting set in the global layer alone, as the bridge's `provenanceReader` reports it. */
	const globalProvenance = (path: string) =>
		values[path] === undefined ? { layers: [] } : { layers: ["global"], globalValue: values[path] };
	/** Like stock: the advisor runs when it is on and a model resolves (its own role, else the Thinking role). */
	const advisorState = (settings: Record<string, unknown>) => {
		const advisorEnabled = settings["advisor.enabled"] === true;
		return { advisorEnabled, advisorActive: advisorEnabled && Boolean(modelRoles.advisor ?? modelRoles.slow) };
	};
	const ROLE_META = [
		{ id: "default", name: "Default", section: "chat" },
		{ id: "smol", name: "Fast", tag: "SMOL", color: "success", section: "chat" },
		{ id: "slow", name: "Thinking", tag: "SLOW", color: "accent", section: "chat" },
		{ id: "plan", name: "Plan", tag: "PLAN", color: "info", section: "chat" },
		{ id: "advisor", name: "Advisor", tag: "ADVISOR", color: "accent", section: "chat" },
		...(fallbackData ? [{ id: "task", name: "Task", tag: "TASK", section: "chat" }] : []),
		{ id: "commit", name: "Commit messages", section: "kind" },
	];
	const modelsPageMethods: Record<string, (params: Params, reply: Reply) => unknown> = {
		model_roles: () => ({
			roles: ROLE_META.map(meta => ({
				...meta,
				...(modelRoles[meta.id] ? { model: modelRoles[meta.id] } : {}),
				// What the bridge's role-effective.ts adds: the model a role really runs on (here its own pick).
				...(fallbackData && modelRoles[meta.id]
					? { effective: { model: modelRoles[meta.id], source: "configured" } }
					: {}),
				source: modelRoles[meta.id] ? "global" : "default",
				candidates: catalogModels().map(entry => ({
					provider: entry.provider,
					id: entry.id,
					name: entry.name,
					kind: "chat",
				})),
			})),
		}),
		model_role_metadata: () => ({ roles: ROLE_META }),
		model_role_set: params => {
			modelRoles[String(params.role)] = typeof params.modelId === "string" ? params.modelId : undefined;
			saveConfig(`modelRoles.${String(params.role)}`, modelRoles[String(params.role)]);
			emitConfigUpdate();
			return { role: params.role, modelId: params.modelId ?? null };
		},
		usage: () => {
			readUsage();
			return {
				reports: anthropicAccounts.map(account => ({
					provider: "anthropic",
					fetchedAt: Date.now(),
					account: account.label,
					credentialId: account.credentialId,
					active: account.credentialId === 1,
					limits: accountQuota[account.credentialId].limits,
				})),
				session: {
					input: 0,
					output: 0,
					cacheRead: 0,
					cacheWrite: 0,
					totalTokens: 0,
					orchestrationTokens: 0,
					premiumRequests: 0,
					cost: 0,
				},
			};
		},
		provider_accounts: params => {
			readUsage();
			return {
				providerId: params.providerId,
				...(anthropicAccounts.some(account => account.credentialId === 1) ? { pinnedCredentialId: 1 } : {}),
				accounts:
					params.providerId === "anthropic"
						? anthropicAccounts.map(account => ({ ...accountQuota[account.credentialId], fetchedAt: Date.now() }))
						: [],
			};
		},
		provider_logout: params => {
			if (params.providerId === "anthropic") {
				anthropicAccounts = [];
				anthropicSignedIn = false;
				if (loginMarker) fs.rmSync(loginMarker, { force: true });
			}
			apiKeyProviders.delete(String(params.providerId));
			return { providerId: params.providerId };
		},
	};
	const gitIn = (cwd: string, ...args: string[]) =>
		execFileSync("git", args, { cwd, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] }).trim();
	/** The primary checkout's root when `cwd` is one with commits (stock `canAutoCreateWorktree`), else null. */
	const primaryCheckout = (cwd: string): string | null => {
		try {
			const gitDir = fs.realpathSync(gitIn(cwd, "rev-parse", "--absolute-git-dir"));
			const common = fs.realpathSync(nodePath.resolve(cwd, gitIn(cwd, "rev-parse", "--git-common-dir")));
			if (gitDir !== common) return null;
			gitIn(cwd, "rev-parse", "--verify", "--quiet", "HEAD");
			return nodePath.dirname(common);
		} catch {
			return null;
		}
	};
	/** Stock's worktree-lifecycle bridge methods over the git CLI, shaped like `createSessionWorktree`. */
	const worktreeLifecycleMethods: Record<string, (params: Params, reply: Reply) => unknown> = {
		worktree_lifecycle_settings: () => ({
			onStart: values["worktree.onStart"],
			onExit: values["worktree.onExit"],
			eligible: primaryCheckout(process.cwd()) !== null,
		}),
		worktree_lifecycle_create: params => {
			const cwd = process.cwd();
			const primary = primaryCheckout(cwd);
			const root = process.env.OMP_WORKTREE_DIR;
			// Never the user's ~/.omp/wt from a test.
			if (!primary || !root)
				throw new Error("fixture worktree_lifecycle_create needs a repository and OMP_WORKTREE_DIR");
			const now = new Date();
			const pad = (n: number) => String(n).padStart(2, "0");
			const stamp = `${now.getFullYear()}${pad(now.getMonth() + 1)}${pad(now.getDate())}-${pad(now.getHours())}${pad(now.getMinutes())}${pad(now.getSeconds())}`;
			// Two tabs can start in the same second; stock would refuse the second name.
			const branch = `${typeof params.branchPrefix === "string" ? params.branchPrefix : "wt/"}${stamp}-${process.pid}`;
			const baseCommit = gitIn(cwd, "rev-parse", "HEAD");
			const target = nodePath.join(
				root,
				`${branch.replaceAll(/[^A-Za-z0-9._-]+/g, "-")}-${createHash("sha1").update(primary).digest("hex").slice(0, 7)}`,
			);
			fs.mkdirSync(root, { recursive: true });
			gitIn(cwd, "branch", branch, baseCommit);
			gitIn(primary, "worktree", "add", "-q", target, branch);
			return { path: fs.realpathSync(target), branch, sourceCwd: cwd, baseCommit, root };
		},
	};
	// Prompt history is the shared file the stock helper reads (../history-store-fixture.ts).
	/** Stock's blob store: base64 bytes by sha256 hex, behind the `blob:sha256:` refs a journal persists. */
	const imageBlobs = new Map<string, string>();
	/** The delegation strength the GUI holds on this tab (gui-bridge modes/delegation.ts); spawn env first. */
	let delegationMode = process.env.MOMO_DELEGATION ?? "default";
	/**
	 * The bridge's `pstack` prompt section for this fake session (modes/pstack-core.ts, the packaged rules): the main
	 * agent of a Code session gets it, an Autopilot run does not get the full one. `MOMO_TEST_PSTACK=1`
	 * shows it in the context inspector; without it the fixture's inspector stays as the other suites expect.
	 */
	const pstackSectionText = (): string | undefined =>
		pstackText(
			pstackVariant({
				enabled: process.env[PSTACK_ENV] === "1",
				kind: "main",
				autopilot: autopilotRunning(activeBranch()),
				solo: delegationMode === "solo",
			}),
		);
	/** The skills of every `-e` root that has a `skills/` folder, as stock lists an extension root's skills (`get_skills`). */
	const rootSkills = () =>
		extensionRoots.flatMap(root => {
			const dir = nodePath.join(root, "skills");
			if (!fs.existsSync(dir)) return [];
			return fs.readdirSync(dir, { withFileTypes: true }).flatMap(entry => {
				const file = nodePath.join(dir, entry.name, "SKILL.md");
				if (!entry.isDirectory() || !fs.existsSync(file)) return [];
				const head = /^---\n([\s\S]*?)\n---/.exec(fs.readFileSync(file, "utf8"))?.[1] ?? "";
				const field = (key: string) =>
					new RegExp(`^${key}:\\s*(.*)$`, "m").exec(head)?.[1]?.replace(/^"(.*)"$/, "$1") ?? "";
				return [
					{
						name: field("name"),
						description: field("description"),
						source: "omp-plugins:user",
						enabled: true,
						location: file,
						provider: "omp-plugins",
						providerName: "Extension roots",
						level: "user",
						managed: false,
						hidden: field("disable-model-invocation") === "true",
					},
				];
			});
		});
	/** The spec owns a private real stock session; only its relay methods cross this fixture boundary. */
	const stockRelay = async (method: "browser.relay_start" | "browser.relay_stop") => {
		const address = process.env.OMP_E2E_STOCK_RELAY;
		if (!address) throw new Error("OMP_E2E_STOCK_RELAY is not set");
		const result = await bridgeRequest<{ url?: string }>(address, method);
		if (result.url && process.env.OMP_E2E_RELAY_FILE)
			fs.writeFileSync(process.env.OMP_E2E_RELAY_FILE, JSON.stringify({ url: result.url }));
		return result;
	};
	/** `prompt_origin_set` calls whose prompt has not been sent yet. */
	const pendingOrigins: Array<{ deviceId: string; name: string; text: string }> = [];
	/**
	 * gui-bridge turn-origin.ts: the text main last said a person typed (`typed_prompt`), and whether the person's typed
	 * message started the current run (a prompt that starts one with that text; a report's woken turn never).
	 */
	let typedNext: string | undefined;
	let personRun = false;
	/** Momo control tools' confirmation cards (`agent_control.confirm`) waiting for the person's answer. */
	const agentCards = new Map<string, Reply>();
	/** `fixture a2ui form`'s marker forms (stock's blocking form channel) waiting for the person's answer, by request id. */
	const a2uiForms = new Map<string, (answer: Record<string, unknown>) => void>();
	/**
	 * `MOMO_TEST_START_FILE`: a JSON file read on every `get_state` and every 100 ms while a hold waits. While it holds
	 * `{"holdGetState": true}` the omp starts as a real one loading its models does: it prints one stderr line when it
	 * boots and leaves every `get_state` unanswered; the held ones are answered as usual once the file no longer says
	 * so (a spec that writes another script, or removes the file, ends the wait). `{"holdExit": true}` makes an omp that is
	 * stopped (SIGTERM, or its stdin ending) keep running, as one slow to wind down does, and exit as usual once the file
	 * no longer says so; a stop that waits too long is SIGKILLed by main, as a real one is. `{"holdResume": true}` keeps
	 * the turn `composer.restore_interrupted` continues from starting (the tab's "continuing" row stays up) until the
	 * file no longer says so, so a spec sees the row however late its window mounts. Model-switch tests hold
	 * reads or set_model replies separately. Decide each fault at arrival so a release cannot change its result.
	 */
	type Hold = "holdGetState" | "holdExit" | "holdResume" | "holdMessages" | "holdModel";
	const startHeld = (
		hold: Hold | "refuseModel" | "refuseMessages" | "throwMessages" | "loseMessages" = "holdGetState",
	): boolean => {
		try {
			return startFile ? JSON.parse(fs.readFileSync(startFile, "utf8"))[hold] === true : false;
		} catch {
			return false;
		}
	};
	/** Runs `run` now, or once the start file no longer holds `hold`. */
	const whenReleased = (hold: Hold, run: () => void) => {
		if (!startHeld(hold)) {
			run();
			return;
		}
		const timer = setInterval(() => {
			if (startHeld(hold)) return;
			clearInterval(timer);
			run();
		}, 100);
	};
	if (startFile) {
		process.on("SIGTERM", () =>
			whenReleased("holdExit", () => {
				process.removeAllListeners("SIGTERM");
				process.kill(process.pid, "SIGTERM");
			}),
		);
	}
	const heldStates = new Set<() => void>();
	let heldStateTimer: NodeJS.Timeout | undefined;
	const holdState = (answer: () => void) => {
		heldStates.add(answer);
		heldStateTimer ??= setInterval(() => {
			if (startHeld()) return;
			for (const held of [...heldStates]) {
				heldStates.delete(held);
				held();
			}
			clearInterval(heldStateTimer);
			heldStateTimer = undefined;
		}, 100);
	};
	/**
	 * gui-bridge voice.ts. `stt_prepare` always answers (the dictation model is ready, as on a machine with it cached);
	 * with `MOMO_TEST_VOICE_FILE` composer dictation's `transcribe_audio` answers too, scripted by that JSON file, read
	 * on every call so a spec can change it between calls: `{prepare?: {language, percent}}` keeps the language's model
	 * downloading at that percent (and `transcribe_audio`, which waits for that download as the real bridge does,
	 * unanswered while it is set), `language` names the take's language, `transcript` is what the take was;
	 * `holdTranscribe: true` leaves `transcribe_audio` unanswered while it is set, with the model here (the take being
	 * transcribed). A held reply is answered with no text once the script no longer holds it (a spec that writes another
	 * script ends the wait), so nothing leaks past a surface.
	 */
	const voiceFile = fixtureEnv.MOMO_TEST_VOICE_FILE;
	interface VoiceScript {
		prepare?: { language: string; percent: number };
		language?: string;
		transcript?: string;
		holdTranscribe?: boolean;
	}
	const voiceScript = (): VoiceScript => {
		try {
			return voiceFile ? JSON.parse(fs.readFileSync(voiceFile, "utf8")) : {};
		} catch {
			return {};
		}
	};
	/** A reply a voice script holds back; it is answered, with no text, once `held(script)` is false. */
	interface HeldVoiceReply {
		held: (script: VoiceScript) => boolean;
		reply: Reply;
	}
	const heldVoice = new Set<HeldVoiceReply>();
	let heldVoiceTimer: NodeJS.Timeout | undefined;
	const answerEmpty = (held: HeldVoiceReply) => {
		heldVoice.delete(held);
		try {
			held.reply({ text: "" });
		} catch {
			// The caller went away.
		}
	};
	const holdVoice = (held: HeldVoiceReply) => {
		heldVoice.add(held);
		heldVoiceTimer ??= setInterval(() => {
			const script = voiceScript();
			for (const entry of [...heldVoice]) if (!entry.held(script)) answerEmpty(entry);
			if (heldVoice.size === 0) {
				clearInterval(heldVoiceTimer);
				heldVoiceTimer = undefined;
			}
		}, 200);
	};
	const voiceMethods: Record<string, (params: Params, reply: Reply) => unknown> = {
		stt_prepare: () => {
			const script = voiceScript();
			return script.prepare
				? { ...script.prepare, modelKey: "whisper-large-v3-turbo", state: "downloading" }
				: { language: script.language ?? "en", modelKey: "parakeet-tdt-0.6b-v3", state: "ready" };
		},
		...(voiceFile
			? {
					// The whole take at once. The real bridge waits inside it for the language's model.
					transcribe_audio: (_params, reply) => {
						const holds = (script: VoiceScript) => script.prepare !== undefined || script.holdTranscribe === true;
						if (!holds(voiceScript())) return { text: voiceScript().transcript ?? "" };
						holdVoice({ held: holds, reply });
						return undefined;
					},
				}
			: {}),
	};
	/**
	 * `fixture:bot-form` (inside a message, an agent's arrives wrapped): the run raises stock's `form` card with this
	 * HTML, and its answer ends the run with a reply naming the data (`Form answered: {"color":"red"}`). The bridge's
	 * `project_ask_form` (resources/gui-bridge/ask-form.ts) is stood in for this one form: one radio question.
	 */
	const BOT_FORM_HTML =
		'<form><p>Which color should the badge be?</p><label><input type="radio" name="color" value="red"> Red</label><label><input type="radio" name="color" value="blue"> Blue</label></form>';
	const BOT_FORM_OPTIONS = ["Red", "Blue"];
	const botForms = new Set<string>();
	let botFormSeq = 0;
	/** A handler returning `undefined` replies itself (deferred, or ahead of the events it pushes). */
	const bridgeMethods: Record<string, (params: Params, reply: Reply) => unknown> = {
		project_ask_form: params => {
			if (!Array.isArray(params.answers))
				return {
					questions: [
						{
							id: "field-0",
							question: "Which color should the badge be?",
							options: BOT_FORM_OPTIONS.map(label => ({ label })),
							formField: { custom: false, multiline: false, initialText: "", checked: [] },
						},
					],
				};
			const picked = (params.answers[0] as { selectedOptions?: unknown } | undefined)?.selectedOptions;
			const label = Array.isArray(picked) ? picked[0] : undefined;
			if (typeof label !== "string" || !BOT_FORM_OPTIONS.includes(label))
				return { problem: "Choose a color", index: 0 };
			return { data: { color: label.toLowerCase() } };
		},
		...voiceMethods,
		// gui-bridge agent-control.ts: stock's extension-UI confirm, answered by the person (extension_ui_response).
		"agent_control.confirm": (params, reply) => {
			const id = `agent-card-${agentCards.size + 1}-${Date.now()}`;
			agentCards.set(id, reply);
			write({
				type: "extension_ui_request",
				id,
				method: "confirm",
				title: String(params.title),
				message: String(params.message),
			});
			return undefined;
		},
		"agent_control.note": () => ({}),
		// gui-bridge agent-control.ts: a managed worker (an item's) answers with the item fence the core requires.
		"agent_control.worker": params => (params.managed === true ? { itemFence: 1 } : {}),
		// gui-bridge modes/bots.ts `agent_control.bot`: the bot chat's context, and what its branch says for the core's
		// first run (bots-core.ts `chatFacts`, over the entries viewed in stock's shape as `agent_control.mail` does).
		[BOT_HOME_OBSERVATION]: params => ({
			...botHome(),
			...(typeof params.id === "string"
				? { journaled: hasMailEntry(stockEntries(entries), params.id), queued: false }
				: {}),
		}),
		[BOT_HOME_PERSIST]: expected => {
			requireBotHome(expected, botHome());
			persistSession(true);
			return {};
		},
		[BOT_METHOD]: params => {
			if (params.expectedHome !== undefined) requireBotHome(params.expectedHome, botHome());
			const context = parseBotContext(params);
			if (!context) throw new Error(`${BOT_METHOD} needs a bot context`);
			const branch = activeBranch();
			const changed = !sameBot(latestBot(branch), context);
			if (changed) append({ type: "custom", customType: BOT_ENTRY, data: context }, Date.now());
			const kickoff = typeof params.kickoff === "string" ? params.kickoff : undefined;
			return { changed, ...chatFacts(stockEntries(branch), kickoff, isStreaming) };
		},
		// gui-bridge agent-control.ts `agent_control.attachment`: a file in this omp's folder, or its n-th newest picture.
		"agent_control.attachment": params => {
			const wire = (name: string, mimeType: string, bytes: Buffer) => ({
				name,
				mimeType,
				dataBase64: bytes.toString("base64"),
				sha256: createHash("sha256").update(bytes).digest("hex"),
			});
			if (typeof params.path === "string") {
				const file = nodePath.resolve(process.cwd(), params.path);
				const bytes = fs.readFileSync(file);
				return wire(nodePath.basename(file), sniffImageType(bytes) ?? "application/octet-stream", bytes);
			}
			const pictures = entries
				.flatMap(entry =>
					entry.type === "message" ? ((entry.message as { content?: unknown }).content ?? []) : [],
				)
				.filter(
					(block): block is { type: "image"; data: string; mimeType: string } =>
						typeof block === "object" && block !== null && (block as { type?: unknown }).type === "image",
				)
				.reverse();
			const picture = pictures[Number(params.image) - 1];
			if (!picture) throw new Error(`this conversation holds ${pictures.length} pictures`);
			return wire(`image-${params.image}.png`, picture.mimeType, Buffer.from(picture.data, "base64"));
		},
		"agent_control.turn": () => ({ person: personRun }),
		// gui-bridge agent-control.ts: which markers of main's messages the journal holds, and this process. As stock,
		// a follow-up queued while a turn runs lives only in this process (`lanes`): a quit loses it.
		"agent_control.sent": params => ({
			instance: ompInstance,
			journaled: journaledMarks(entries, Array.isArray(params.marks) ? params.marks.map(String) : []),
		}),
		// gui-bridge agent-control.ts `agent_control.aside` → stock's aside: another session's message read at the next
		// step with every other one waiting, never shown in the person's queue; an idle session gets nothing here and
		// main sends it the prompt that starts its turn.
		"agent_control.aside": params => {
			if (!isStreaming) return { idle: true };
			lanes.steering.push(String(params.message ?? ""));
			return {};
		},
		// gui-bridge agent-control.ts `agent_control.mail` → stock `sendMessage`: the report becomes a displayed custom
		// message in the journal; with `triggerTurn` an idle session takes a turn on it (the parent reacts by itself),
		// a running one reads it at its next step (stock's `aside`), whatever its kind. The woken turn's reply names the
		// report it read.
		"agent_control.mail": params => {
			const { peerBotHome, itemSession, ...details } = (params.details ?? {}) as Record<string, unknown>;
			// The bridge's fence: an item's mail belongs to one chat file, and is refused once the tab holds another.
			if (itemSession !== undefined && (typeof itemSession !== "string" || itemSession !== state().sessionFile))
				throw new Error("The item's chat changed before delivery.");
			const bot = latestBot(activeBranch())?.bot;
			if (peerBotHome !== undefined) {
				requireBotHome(peerBotHome, botHome());
				if (!bot || bot.id !== peerBotHome.botId || !bot.firstRun || bot.paused)
					throw new Error("The bot's active branch changed.");
			}
			// As the bridge: a report whose id the journal holds (delivered before a relaunch) is not repeated. The
			// fixture journals custom messages as `message` entries; the bridge's rule reads stock's `custom_message`
			// shape, so the entries are viewed in that shape.
			if (
				typeof details.id === "string" &&
				hasMailEntry(stockEntries(peerBotHome || itemSession ? entries : activeBranch()), details.id)
			)
				return { duplicate: true, journaled: true, ...(itemSession === undefined ? {} : { itemSession }) };
			const mail = {
				role: "custom",
				customType: "momo.mail",
				content: String(params.content ?? ""),
				display: true,
				details,
				timestamp: Date.now(),
			} as unknown as AgentMessage;
			appendMessage(mail);
			write({ type: "message_end", message: mail });
			if (params.triggerTurn === true && !isStreaming) {
				isStreaming = true;
				personRun = false;
				write({ type: "agent_start" });
				const answer: AgentMessage = {
					role: "assistant",
					content: [
						{
							type: "text",
							// A first-run home chat answers Momo's kickoff as its rules say: a greeting and one question.
							text:
								bot?.firstRun && (peerBotHome !== undefined || String(details.id).startsWith("kickoff-"))
									? "Hi! What should I start on?"
									: `Read the ${String(details.kind)} report from ${String(details.from)}.`,
						},
					],
					timestamp: Date.now(),
					provider: model.provider,
					model: model.id,
					stopReason: "stop",
				};
				appendMessage(answer);
				write({ type: "message_end", message: answer });
				endTurn([answer]);
			}
			return {};
		},
		// `momo_compare` with criteria: the judge ranks the sessions in the order the evidence names them and
		// picks the first, so a spec can tell the verdict reached the agent.
		"agent_control.judge": params => {
			const ids = [...String(params.user ?? "").matchAll(/<session id="([^"]+)">/g)].map(match => match[1]);
			return {
				text: JSON.stringify({
					ranking: ids.map((session, index) => ({
						session,
						score: 90 - index * 20,
						criteria: [{ criterion: "fixture criterion", met: index === 0 ? "yes" : "no", why: "fixture" }],
						reasons: `fixture rank ${index + 1}`,
					})),
					winner: ids[0] ?? null,
					why: "fixture judge picks the first",
				}),
				model: "fixture/judge",
			};
		},
		// gui-bridge prompt-origin.ts: main names the device of the next prompt with this text (a paired web device).
		prompt_origin_set: params => {
			const origin = params.origin as { deviceId: string; name: string };
			pendingOrigins.push({ deviceId: origin.deviceId, name: origin.name, text: String(params.text) });
			return { pending: pendingOrigins.length };
		},
		// gui-bridge typed-prompts.ts: main's word that a person typed the message about to come, and whether it joins the
		// running turn (recorded like every bridge request: specs read `typed_prompt {text, steer}` before the command).
		typed_prompt: params => {
			typedNext = String(params.text ?? "").trim();
			return { ok: true };
		},
		capabilities: () => ({
			ompVersion: FIXTURE_OMP_VERSION,
			unavailable:
				FIXTURE_OMP_VERSION !== FIXTURE_MIN_OMP_VERSION && fixtureEnv.MOMO_TEST_UNAVAILABLE_AFTER_UPDATE
					? [{ feature: fixtureEnv.MOMO_TEST_UNAVAILABLE_AFTER_UPDATE, missing: ["fixture"] }]
					: [],
		}),
		// gui-bridge desktop-slot.ts: main grants an acting run's `desktop_slot_acquire`, and takes the screen back
		// with a revoke that answers only after a short delay (stock's `revokeControl()`); the recorded
		// `desktop_slot.revoke_answered` line lets a spec check that main's next grant came after it.
		"desktop_slot.grant": params => {
			const run = desktopRuns.get(String(params.requestId));
			desktopRuns.delete(String(params.requestId));
			run?.(params.waited === true);
			return { granted: run !== undefined };
		},
		"desktop_slot.revoke": (params, reply) => {
			setTimeout(() => {
				desktopHolding = false;
				record({ type: "desktop_slot.revoke_answered", reason: params.reason });
				reply({ revoked: true });
			}, 400);
			return undefined;
		},
		// gui-bridge extensions/update.ts: the requests land in MOMO_TEST_RECORD like every bridge request.
		"extension_update.reload": () => ({ ok: true }),
		"extension_update.reconnect": params => ({
			reconnected: Array.isArray(params.names) ? params.names : [],
			skipped: [],
		}),
		"browser.relay_start": () => stockRelay("browser.relay_start"),
		"browser.relay_stop": () => stockRelay("browser.relay_stop"),
		read_image_blob: params => {
			const hash = /^blob:sha256:([a-f0-9]{64})$/.exec(String(params.ref))?.[1];
			if (!hash) throw new Error("Invalid image blob reference");
			return { data: imageBlobs.get(hash) ?? null };
		},
		history_record: params => {
			const prompt = String(params.prompt);
			const skipped = /^\/(?:login|join)[\s:]/.test(prompt) || /^\/mcp[\s:]add\b.*--token\s/.test(prompt);
			if (!skipped) recordHistory(prompt, typeof params.cwd === "string" ? params.cwd : undefined);
			return { skipped };
		},
		"stream_metadata.start": () => {
			write({ type: "token_rate", rate: 64 });
			return null;
		},
		model_choice: () => ({ chosen: standIn }),
		"todoDrift.state": () => todoDrift,
		"composer.state": () => ({
			cwd: process.cwd(),
			autoRetryEnabled: true,
			thinkingConfigured: thinking.configured,
			prewalkArmed: false,
			agentsPaused: false,
		}),
		"composer.cycle_model_backward": () => {
			model.id = model.id === "local-fixture" ? "local-fixture-alt" : "local-fixture";
			return { model, thinkingLevel: "medium", isScoped: false };
		},
		// `/open`: no assistant link in the fixture transcript (opening one would start the user's browser).
		"composer.last_link": () => ({ href: null }),
		"composer.copy_targets": () => ({
			targets: [
				{
					id: "msg:1",
					label: "Fixture copy target",
					preview: "Fixture copy target",
					content: "Fixture copy target",
				},
			],
		}),
		// Context inspector (gui-bridge context-inspect.ts): stock's anchored totals split by
		// source, one entry per tool, context file, prompt block and message, an xd:// tool
		// deferred. `MOMO_TEST_CONTEXT_OVER` makes the context outgrow the window.
		"context.inspect": params => {
			const over = Boolean(fixtureEnv.MOMO_TEST_CONTEXT_OVER);
			const entries = [
				{ id: "prompt:0", category: "systemPrompt", label: "You are omp, a coding agent…", tokens: 4_100 },
				{ id: "file:AGENTS.md", category: "memoryFiles", label: "AGENTS.md", tokens: 1_020 },
				{ id: "prompt:1", category: "systemContext", label: "Project: fixture-project", tokens: 430 },
				{ id: "tool:read", category: "builtinTools", label: "read", tokens: 1_850 },
				{ id: "tool:bash", category: "builtinTools", label: "bash", tokens: 2_300 },
				{ id: "tool:edit", category: "builtinTools", label: "edit", tokens: 1_650 },
				{ id: "tool:mcp__docs__search", category: "mcpTools", label: "mcp__docs__search", tokens: 640 },
				{
					id: "deferred:mcp__docs__lookup",
					category: "mcpTools",
					label: "mcp__docs__lookup",
					tokens: 0,
					deferred: true,
				},
				{ id: "tool:gui_terminal_read", category: "extensionTools", label: "gui_terminal_read", tokens: 460 },
				{ id: "skill:review", category: "skills", label: "review", tokens: 820 },
				{ id: "msg:0:1", category: "messages", role: "user", label: "Map the settings code", tokens: 1_530 },
				{
					id: "msg:1:2",
					category: "messages",
					role: "assistant",
					label: "The settings live in src/renderer/components/settings…",
					tokens: 58_200,
				},
				{
					id: "msg:2:3",
					category: "messages",
					role: "toolResult",
					label: "[read] settings-catalog.ts",
					tokens: 1_800,
				},
			];
			const pstack = fixtureEnv.MOMO_TEST_PSTACK === "1" ? pstackSectionText() : undefined;
			if (pstack) {
				entries.push({
					id: "prompt:2",
					category: "systemContext",
					label: "<pstack>",
					tokens: Math.ceil(pstack.length / 4),
				});
			}
			return {
				model: model.id,
				contextWindow: 128_000,
				usedTokens: over ? 141_300 : 74_800,
				anchored: true,
				categories: {
					systemPrompt: 4_100,
					systemContext: 430,
					memoryFiles: 1_020,
					builtinTools: 5_800,
					mcpTools: 640,
					extensionTools: 460,
					skills: 820,
					messages: over ? 128_030 : 61_530,
				},
				entries: params.entries === false ? [] : entries,
			};
		},
		"context.entry": params => {
			const id = String(params.id);
			if (id === "prompt:2") {
				const text = pstackSectionText() ?? "";
				return { text, totalChars: text.length, truncated: false };
			}
			if (id === "file:AGENTS.md")
				return { text: "# Fixture rules\n\nKeep every change small.", totalChars: 40, truncated: false };
			if (id === "msg:1:2") {
				const text = "The settings live in src/renderer/components/settings. ".repeat(800);
				return { text: text.slice(0, 32_000), totalChars: text.length, truncated: true };
			}
			return { text: `Provider text of ${id}`, totalChars: id.length + 17, truncated: false };
		},
		"composer.context_report": () => ({
			contextWindow: 128_000,
			model: model.id,
			breakdown: {
				contextWindow: 128_000,
				anchored: true,
				usedTokens: 74_800,
				systemPromptTokens: 4_100,
				systemToolsTokens: 6_900,
				systemContextTokens: 950,
				instructionFilesTokens: 500,
				skillsTokens: 820,
				messagesTokens: 61_530,
			},
		}),
		"composer.jobs": () => {
			type FixtureJob = { id: string } & Record<string, unknown>;
			const row = (job: FixtureJob, depth = 0) => ({ kind: "job" as const, job, depth, cancellable: depth === 0 });
			const now = Date.now();
			return [
				...(fixtureEnv.MOMO_TEST_PANEL_JOBS
					? [
							row({
								id: "watch",
								type: "bash",
								label: "Watching the delivery build",
								status: "running",
								startTime: now - 12_000,
								resultPreview: "\u001b[32mCompiled renderer\u001b[0m\nWatching for file changes…",
							}),
						]
					: []),
				// `fixture background subagent` with `MOMO_TEST_BACKGROUND_JOB=1`: its subagent keeps working.
				...(fixtureEnv.MOMO_TEST_BACKGROUND_JOB === "1" && backgroundSubagent
					? [
							row({
								id: "Watcher",
								type: "task",
								label: "Watcher",
								status: "running",
								agentId: "Watcher",
								startTime: now - 5_000,
							}),
						]
					: []),
				// `MOMO_TEST_JOB_TREE=1`: stock's jobs tree with subagents (`fixture:subagents` roster: sa-explore,
				// its nested sa-nested, sa-review) owning jobs of their own, which the session may not cancel.
				...(fixtureEnv.MOMO_TEST_JOB_TREE === "1"
					? [
							row({ id: "dev", type: "bash", label: "bun run dev", status: "running", startTime: now - 94_000 }),
							row({
								id: "sa-explore",
								type: "task",
								label: "sa-explore",
								status: "running",
								agentId: "sa-explore",
								startTime: now - 61_000,
							}),
							row(
								{
									id: "sh-rg",
									type: "bash",
									label: "rg -n settings src",
									status: "running",
									ownerId: "sa-explore",
									startTime: now - 33_000,
									resultPreview: "src/settings.ts:12: export const settings\nsrc/lib/prefs.ts:4: settings",
								},
								1,
							),
							row(
								{
									id: "sa-nested",
									type: "task",
									label: "sa-nested",
									status: "running",
									agentId: "sa-nested",
									ownerId: "sa-explore",
									startTime: now - 27_000,
								},
								1,
							),
							row(
								{
									id: "sh-locales",
									type: "bash",
									label: "bun test locales",
									status: "running",
									ownerId: "sa-nested",
									startTime: now - 9_000,
								},
								2,
							),
							row({
								id: "sa-review",
								type: "task",
								label: "sa-review",
								status: "completed",
								agentId: "sa-review",
								startTime: now - 120_000,
								endTime: now - 70_000,
							}),
							row(
								{
									id: "sh-diff",
									type: "eval",
									label: "diff stat",
									status: "completed",
									ownerId: "sa-review",
									startTime: now - 110_000,
									endTime: now - 100_000,
								},
								1,
							),
							{ kind: "agent" as const, agentId: "sa-evicted", depth: 0 },
							row(
								{
									id: "sh-lint",
									type: "bash",
									label: "biome check",
									status: "failed",
									ownerId: "sa-evicted",
									startTime: now - 200_000,
									endTime: now - 190_000,
									resultPreview: "2 errors",
								},
								1,
							),
						]
					: []),
				row({
					id: "done",
					type: "bash",
					label: "Completed local job",
					status: "completed",
					startTime: 1000,
					endTime: 3000,
					resultPreview: fixtureEnv.MOMO_TEST_PANEL_JOBS ? "Build completed successfully." : undefined,
				}),
			].map(entry =>
				entry.kind === "job" && cancelledJobs.has(entry.job.id)
					? { ...entry, job: { ...entry.job, status: "cancelled", endTime: now } }
					: entry,
			);
		},
		"composer.cancel_job": params => {
			cancelledJobs.add(String(params.id));
			return { cancelled: true };
		},
		"composer.tool_extras": () => ({ sources: {}, mounted: [] }),
		"composer.skill_count": () => ({ skills: 0 }),
		// Stock `restoreSession` (what `omp --restore` runs): a journal whose last entry is a user
		// message with no reply was cut off mid-run; the turn goes on and answers. A subagent the replaced process
		// left working in the background (`fixture background subagent`, never delivered) is revived.
		"composer.restore_interrupted": () => {
			const autopilotRestore = autopilot.restore();
			if (autopilotRestore) return autopilotRestore;
			// Like stock's hasRestorableTurn: custom entries after it (a prompt origin) are not the turn, and a clean exit
			// record after it with nothing pending (`recordSessionExit`) reads as a turn that ended, unless the bridge
			// closes it first as one cut before its model call (restart-core `requestCutAtExit`).
			const journal = entries as readonly RestartJournalEntry[];
			const last = [...entries].reverse().find(entry => entry.type === "message");
			const lastRole = last?.type === "message" ? (last.message as AgentMessage | undefined)?.role : undefined;
			const lastAt = last ? entries.lastIndexOf(last) : -1;
			const exitAfter = entries.slice(lastAt + 1).findLast(entry => entry.customType === "session_exit");
			const exitData = exitAfter?.data as { kind?: string; pendingToolCalls?: unknown[] } | undefined;
			const endedCleanly = exitData?.kind === "normal" && !exitData.pendingToolCalls?.length;
			const cutBeforeRequest = requestCutAtExit(journal, performance.timeOrigin) !== undefined && !isStreaming;
			const cutOff =
				((lastRole === "user" || lastRole === "toolResult") && !isStreaming && !endedCleanly) || cutBeforeRequest;
			// The bridge's `jobs`: background bash jobs the replaced process left unsettled (restart-core's rule).
			const stopped = interruptedJobs(journal, performance.timeOrigin);
			const jobs = stopped.map(job => job.id);
			const subagents = journal.flatMap(entry => {
				const details = entry.type === "message" ? entry.message?.details : undefined;
				const background =
					details && typeof details === "object" && "background" in details ? details.background : undefined;
				return Array.isArray(background) ? background.filter(id => typeof id === "string") : [];
			});
			// The bridge's follow-up: a displayed custom message the transcript shows as muted lines; with no cut-off turn
			// it starts the turn, as stock's idle follow-up does. A restored turn names revived subagents too (composer.ts).
			const followUp = restartFollowUp(
				stopped,
				revivedSubagents(journal, subagents),
				cutOff ? "restored" : "idle",
				stoppedSubagents(journal, performance.timeOrigin, subagents),
			);
			if (followUp) {
				const notice: AgentMessage = {
					role: "custom",
					...followUp,
					display: true,
					attribution: "agent",
					timestamp: Date.now(),
				};
				appendMessage(notice);
				write({ type: "message_start", message: notice });
				write({ type: "message_end", message: notice });
			}
			if (!cutOff && !followUp)
				return { turn: false, subagents, jobs, followUp: false, cutBeforeRequest, journal: journalEnd(journal) };
			// A model that is slow to start (the relaunch's spawn and first request): the tab's "continuing" row stays
			// up for the whole wait, so a spec observes it instead of racing a resume that finishes in a frame. A spec
			// that must see the row holds the start with `holdResume` (a loaded runner mounts the window seconds late).
			whenReleased("holdResume", () =>
				setTimeout(
					() => {
						isStreaming = true;
						write({ type: "agent_start" });
						setTimeout(() => {
							const answer: AgentMessage = {
								role: "assistant",
								// After a restart-job notice the answer is tall, so the transcript overflows and "stays at the bottom" means something.
								content: [
									{
										type: "text",
										text:
											stopped.length > 0
												? `Continued after the interruption.\n\n${Array.from({ length: 30 }, (_, index) => `- Checked item ${index + 1}`).join("\n")}`
												: followUp
													? "Watcher is still on the release build; I'll report when it is green."
													: "Continued after the interruption.",
									},
								],
								timestamp: Date.now(),
								provider: model.provider,
								model: model.id,
								stopReason: "stop",
							};
							appendMessage(answer);
							write({ type: "message_end", message: answer });
							endTurn([answer]);
						}, 600);
					},
					followUp ? 1500 : 0,
				),
			);
			return { turn: cutOff, subagents, jobs, followUp: followUp !== undefined, cutBeforeRequest };
		},
		"composer.share_preview": () => ({
			snapshotId: "fixture",
			preview: JSON.stringify({ entries }),
			serverUrl: "http://127.0.0.1/local-share",
			store: "blob",
			redactionEnabled: true,
		}),
		"composer.share": () => ({ url: "http://127.0.0.1/shared#local" }),
		settings_schema: () =>
			schemaOf({
				tabs: SCHEMA_TABS.map(id => ({ id, label: id, groups: [] })),
				entries: [
					...SCHEMA_TABS.map(tab => ({
						path: tab === "context" ? "compaction.enabled" : `fixture.${tab}`,
						type: "boolean",
						tab,
						label: tab === "context" ? "Auto compaction" : `Fixture ${tab}`,
						description: "Isolated audit setting",
						default: true,
					})),
					{
						path: "compaction.reserveTokens",
						type: "number",
						tab: "context",
						label: "Reserve tokens",
						description: "Isolated numeric audit setting",
						default: 8192,
					},
					// A safeguard the user turned on: Settings › Permissions asks before turning it off.
					{
						path: "secrets.enabled",
						type: "boolean",
						tab: "interaction",
						label: "Hide secrets",
						description: "Obfuscate configured secrets before sending to AI providers",
						default: true,
					},
					// Settings › Features renders the advisor row only when the schema has the setting.
					...(modelsData
						? [
								{
									path: "advisor.enabled",
									type: "boolean",
									tab: "model",
									label: "Advisor",
									description: "A second model reviews the main model's turns.",
									default: false,
								},
							]
						: []),
					...(worktreeLifecycle
						? [
								{
									path: "worktree.onStart",
									type: "enum",
									tab: "tasks",
									group: "Isolation",
									label: "Worktree on Start",
									description: "Whether fresh interactive sessions start in a new linked worktree",
									default: "off",
									options: [
										{ value: "off", label: "Off" },
										{ value: "ask", label: "Ask" },
										{ value: "create", label: "Create" },
									],
								},
								{
									path: "worktree.onExit",
									type: "enum",
									tab: "tasks",
									group: "Isolation",
									label: "Worktree on Exit",
									description:
										"What to do on exit with worktrees created since omp started (on start or with `/wt`)",
									default: "keep",
									options: [
										{ value: "keep", label: "Keep" },
										{ value: "ask", label: "Ask" },
										{ value: "remove", label: "Remove" },
									],
								},
							]
						: []),
					// Stock's three, each from the global layer only (provenance as the bridge's provenanceReader answers).
					...(fallbackData
						? [
								{ path: "retry.modelFallback", type: "boolean", default: true },
								{
									path: "retry.fallbackOn",
									type: "enum",
									default: "any",
									options: [
										{ value: "any", label: "Any error" },
										{ value: "usage-limit", label: "Usage limits only" },
										{ value: "except-usage-limit", label: "All but usage limits" },
									],
								},
								{ path: "retry.fallbackChains", type: "record", default: {} },
							].map(entry => ({
								...entry,
								tab: "model",
								group: "Retry & Fallback",
								label: entry.path,
								value: values[entry.path],
								provenance: globalProvenance(entry.path),
							}))
						: []),
				],
			}),
		settings_get: () => ({
			values: configFile
				? Object.fromEntries(Object.entries(values).filter(([path]) => path !== CREDENTIAL_SETTING))
				: values,
			...advisorState(values),
		}),
		settings_set: params => {
			const path = String(params.path);
			values[path] = params.value;
			saveConfig(path, params.value);
			emitConfigUpdate();
			return {
				path,
				value: params.value,
				savedValue: params.value,
				...(path === "advisor.enabled" ? advisorState(values) : {}),
				...(fallbackData && path.startsWith("retry.") ? { provenance: globalProvenance(path) } : {}),
			};
		},
		models_catalog: () => ({ models: catalogModels(), discoveryStates: [], refreshPending: false, generation: 1 }),
		providers: () => {
			const keys = firstRunKeys();
			return {
				providers: [
					// A first-time user has no provider until a fixture sign-in or a saved custom key.
					{
						id: "fixture",
						name: "Local fixture",
						hasAuth: !firstRunSignIn,
						authenticated: !firstRunSignIn,
						modelCount: 1,
					},
					...keys.map(({ models: _models, ...provider }) => provider),
					...(loginProvider
						? [
								{
									id: "anthropic",
									name: "Anthropic",
									authenticated: anthropicSignedIn,
									authKind: anthropicSignedIn ? "oauth" : undefined,
									loginAvailable: true,
									disabled: false,
									modelCount: (modelsData || firstRunSignIn) && anthropicSignedIn ? 2 : 0,
								},
								...(modelsData
									? MODELS_PAGE_PROVIDERS.map(row =>
											apiKeyProviders.has(row.id)
												? { ...row, authenticated: true, authKind: "apikey" }
												: row,
										)
									: fixtureEnv.MOMO_TEST_FEATURED === "1"
										? FEATURED_PAGE_PROVIDERS
										: []),
							]
						: []),
				],
				models: catalogModels(keys),
				discoveryStates: [],
				refreshPending: false,
				generation: 1,
			};
		},
		security_dashboard: securityDashboard,
		ssh_hosts: () => ({ hosts: [], warnings: [], openSshAvailable: true }),
		// No Claude Code or Codex sessions to import (ImportForeignDialog.test.tsx covers the dialog).
		"sessions.foreign_list": () => ({ sessions: [] }),
		"sessions.transcript": (params, reply) => {
			const messages = activeBranch()
				.filter(entry => entry.type === "message")
				.map(entry => ({ ...(entry.message as AgentMessage), entryId: entry.id }));
			const offset =
				typeof params.offset === "number" && Number.isInteger(params.offset) && params.offset >= 0
					? Math.min(params.offset, messages.length)
					: 0;
			const limit =
				typeof params.limit === "number" && Number.isInteger(params.limit) && params.limit >= 0
					? params.limit
					: messages.length;
			const end = Math.min(messages.length, offset + limit);
			// The bridge's own rule: a page starts at a turn, never at a steer inside one.
			const start = params.snapToTurn === true ? transcriptRunStart(messages, offset, end) : offset;
			const result = {
				leafId: activeLeafId,
				total: messages.length,
				startIndex: start,
				...(params.turnStart === true ? { turnStart: latestTurnStart(messages) } : {}),
				// The bridge's labels (gui-bridge/sessions.ts): prompts another device typed, for this omp's viewer.
				messages: transcriptPageMessages(
					labelPromptOrigins(
						messages.map(message => ({
							message,
							role: message.role,
							timestamp: typeof message.timestamp === "number" ? message.timestamp : undefined,
						})),
						entries,
						promptOrigin,
					)
						.map(item =>
							"promptFrom" in item || "promptFromId" in item
								? {
										...item.message,
										...("promptFrom" in item ? { promptFrom: item.promptFrom } : {}),
										...("promptFromId" in item ? { promptFromId: item.promptFromId } : {}),
									}
								: item.message,
						)
						.slice(start, end),
				),
			};
			if (limit > 0 && holdHistory) {
				holdHistory = false;
				releaseHistory = () => reply(result);
				return undefined;
			}
			return result;
		},
		// Like the bridge: stock entries match the delivered message, and the reply carries the
		// read metadata the transcript has (the live delivery never does).
		"sessions.attach_entry_ids": params => ({
			messages: (params.messages as AgentMessage[]).map(message => {
				const bare = (value: unknown) =>
					JSON.stringify(value, (key, field) => (key === "__ompReadGroup" ? undefined : field));
				const entry = entries.find(
					candidate => candidate.type === "message" && bare(candidate.message) === bare(message),
				);
				return entry ? { ...(entry.message as AgentMessage), entryId: entry.id } : message;
			}),
		}),
		"sessions.tree": () => {
			const visible = entries.filter(
				entry => entry.type === "message" && ["user", "assistant"].includes((entry.message as AgentMessage).role),
			);
			const branchIds = new Set(activeBranch().map(entry => entry.id));
			const visibleIds = new Set(visible.map(entry => entry.id));
			const byId = new Map(entries.map(entry => [entry.id, entry]));
			const visibleParent = (entry: Entry) => {
				let parent = entry.parentId;
				while (parent && !visibleIds.has(parent)) parent = byId.get(parent)?.parentId ?? null;
				return parent;
			};
			const parents = new Set(visible.map(visibleParent));
			return {
				activeLeafId,
				tree: visible.map(entry => {
					const message = entry.message as AgentMessage;
					const text = messageText(message, " ");
					return {
						entryId: entry.id,
						parentId: visibleParent(entry),
						role: message.role,
						textPreview: text.replace(/\s+/g, " ").trim().slice(0, 200),
						timestamp: Date.parse(entry.timestamp),
						onActiveBranch: branchIds.has(entry.id),
						isLeaf: !parents.has(entry.id),
					};
				}),
			};
		},
		"sessions.switch_leaf": params => {
			if (typeof params.entryId !== "string" || !entries.some(entry => entry.id === params.entryId)) {
				throw new Error("Unknown session entry");
			}
			activeLeafId = params.entryId;
			return { cancelled: false, activeLeafId };
		},
		// Stock `fork_from` (the bridge's `sessions.fork_from`): a new session file holding the root→entry path,
		// cut by the bridge's rule (session-fork-core.ts: before a prompt, which comes back as the draft).
		"sessions.fork_from": params => {
			const byId = new Map(entries.map(entry => [entry.id, entry as ForkEntry]));
			const pathTo = (id: string): ForkEntry[] => {
				const path: ForkEntry[] = [];
				for (let entry = byId.get(id); entry; entry = entry.parentId ? byId.get(entry.parentId) : undefined)
					path.unshift(entry);
				return path;
			};
			const cut = forkCut(
				{
					entry: id => byId.get(id),
					path: pathTo,
					children: id => [...byId.values()].filter(entry => entry.parentId === id),
				},
				String(params.entryId),
			);
			const path = pathTo(cut.leafId);
			const forkId = `fixture-fork-${process.pid}-${Date.now()}`;
			const dir = sessionFile
				? nodePath.dirname(sessionFile)
				: fs.mkdtempSync(nodePath.join(os.tmpdir(), "omp-fork-"));
			const sessionPath = nodePath.join(dir, journalName(forkId));
			// Stock `createBranchedSession` gives the fork the source's title (the fixture's title line, as `persistSession`).
			const title = sessionTitle ? [titleSlot(sessionTitle)] : [];
			const header = {
				type: "session",
				version: 3,
				id: forkId,
				timestamp: new Date().toISOString(),
				cwd: process.cwd(),
			};
			fs.mkdirSync(dir, { recursive: true });
			fs.writeFileSync(sessionPath, `${[...title, header, ...path].map(line => JSON.stringify(line)).join("\n")}\n`);
			return { sessionPath, sessionId: forkId, ...(cut.draft ? { draft: cut.draft } : {}) };
		},
		"sessions.arg_completions": () => ({ items: [] }),
		// Stock resolves `local://` under the session's artifacts; the fixture uses `<cwd>/local`.
		"sessions.resolve_local_url": params => {
			const url = String(params.url);
			if (!/^local:/i.test(url)) throw new Error("resolve_local_url requires a local:// URL");
			return { path: nodePath.join(process.cwd(), "local", url.replace(/^local:\/*/i, "")) };
		},
		"sessions.usage_history": () => ({
			input: 0,
			output: 0,
			cacheRead: 0,
			cacheWrite: 0,
			totalTokens: 0,
			orchestrationInput: 0,
			orchestrationOutput: 0,
			orchestrationCacheRead: 0,
			premiumRequests: 0,
			// `MOMO_TEST_SESSION_COST`: what the session's journal has cost (family cost, work tree).
			cost: Number(fixtureEnv.MOMO_TEST_SESSION_COST ?? 0),
			sampledAt: Date.now(),
		}),
		"workspace.directories": () => ({ directories: [] }),
		"workspace.resolve_path": params => ({ path: nodePath.resolve(process.cwd(), String(params.path)) }),
		image_generation_sync: () => ({}),
		reply_language_set: params => ({ language: typeof params.language === "string" ? params.language : null }),
		// gui-bridge modes/next-prompt.ts (contracts in resources/gui-bridge/modes/next-prompt-contracts.ts).
		next_prompt_set: params => {
			nextPromptSettings = normalizeNextPrompt(params);
			if (!nextPromptSettings.suggestions) {
				clearTimeout(nextPromptTimer);
				nextPromptTimer = undefined;
				nextPromptKept = { candidates: [], at: Date.now() };
				pushBridgeEvent({ type: "next_prompt_update", status: "cleared", ...nextPromptSession() });
			}
			emitNextPromptConfig();
			return nextPromptState();
		},
		next_prompt_state: () => nextPromptLastState(),
		// gui-bridge modes/auto-title.ts (contracts in resources/gui-bridge/modes/auto-title-contracts.ts).
		auto_title_set: params => {
			autoTitleSettings = normalizeAutoTitle(params);
			return { ...autoTitleSettings, requests: { ...autoTitleRequests } };
		},
		// gui-bridge modes/judge-assist.ts (contracts in resources/gui-bridge/modes/judge-assist-contracts.ts).
		// Without `MOMO_TEST_JUDGE_ASSIST` the judge never decides (`judged: false`,
		// `available: false`), as with no native judge model.
		judge_assist_set: params => {
			if (typeof params.enabled !== "boolean") throw new Error("judge_assist_set needs a boolean `enabled`");
			judgeAssistEnabled = params.enabled;
			return { enabled: judgeAssistEnabled, requests: 0 };
		},
		"judge_assist.available": () => ({
			available:
				judgeAssistEnabled && (judgeAssistScript.available === true || judgeAssistScript.preview !== undefined),
		}),
		"judge_assist.preview_check": () => {
			const problem = judgeAssistEnabled ? (judgeAssistScript.preview ?? null) : null;
			return { problem, judged: problem !== null };
		},
		session_dump_redacted: (params, reply) => {
			const output = params.output;
			if (typeof output !== "string") throw new Error("missing dump output");
			const messages = messagesOf(activeBranch());
			if (messages.length === 0) return null;
			const anonymized = params.anonymized === true;
			const zip = new JSZip();
			const member = (name: string, text: string) => zip.file(name, redactDiagnosticsFile(name, text));
			if (anonymized) {
				member("session.jsonl", `${messages.map(message => JSON.stringify({ role: message.role })).join("\n")}\n`);
			} else {
				member(
					"session.md",
					`${messages.map(message => `## ${message.role}\n\n${messageText(message, "\n")}`).join("\n\n")}\n`,
				);
				member("llm-request.json", `${JSON.stringify({ messages: messages.length })}\n`);
			}
			void zip.generateAsync({ type: "nodebuffer" }).then(bytes => {
				fs.writeFileSync(output, bytes, { flag: "r+" });
				reply({
					path: output,
					redacted: true,
					files: anonymized ? ["session.jsonl"] : ["session.md", "llm-request.json"],
					subagentCount: 0,
					anonymized,
				});
			});
			return undefined;
		},
		regenerate_title: (_params, reply) => {
			if (autoTitleScript?.fail) throw new Error("title model unavailable");
			if (!lastPromptText) return { title: null, reason: "none" };
			setTimeout(() => reply({ title: nameAuto("regenerate") }), autoTitleLatency);
			return undefined;
		},
		// gui-bridge idle-maintenance.ts: the draft report that holds back (or lets go of) the idle recap.
		idle_maintenance_draft: params => {
			recapDraftEmpty = params.empty === true;
			if (!recapDraftEmpty) cancelRecap();
			else scheduleRecap();
			return { empty: recapDraftEmpty };
		},
		next_prompt_draft: params => {
			nextPromptDraftEmpty = params.empty === true;
			if (!nextPromptDraftEmpty) {
				clearTimeout(nextPromptTimer);
				nextPromptTimer = undefined;
			}
			return { empty: nextPromptDraftEmpty };
		},
		// The sessions this one opened that still run (the bridge puts them in the suggestion prompt; the scripted
		// answers here need none of them).
		next_prompt_children: params => {
			if (!Array.isArray(params.children))
				throw new Error("next_prompt_children needs {children: {title, waiting?}[]}");
			return { children: params.children.length };
		},
		next_prompt_shown: params => {
			nextPromptShown = params.shown === true;
			if (nextPromptShown && nextPromptSkipped) {
				nextPromptSkipped = undefined;
				scheduleNextPrompt("shown");
			}
			return { shown: nextPromptShown };
		},
		next_prompt_refresh: params => {
			scheduleNextPrompt(params.reason === "bash" || params.reason === "switch" ? params.reason : "refresh");
			return { ok: true };
		},
		next_prompt_cancel: params => {
			if (params.scope !== "inline") {
				clearTimeout(nextPromptTimer);
				nextPromptTimer = undefined;
			}
			return { ok: true };
		},
		next_prompt_inline: (params, reply) => {
			nextPromptRequests.inline++;
			const effective = nextPromptSettings.suggestions && nextPromptSettings.inline;
			const draft = typeof params.draft === "string" ? params.draft : "";
			const text =
				effective && draft.trim() !== ""
					? "inline" in nextPromptScript
						? nextPromptScript.inline
						: " and explain why"
					: null;
			const answer = {
				requestId: String(params.requestId),
				text: text ?? null,
				used: nextPromptUsed(),
				ms: Math.max(1, nextPromptScript.latencyMs ?? 1),
			};
			if (!nextPromptScript.latencyMs) return answer;
			setTimeout(() => reply(answer), nextPromptScript.latencyMs);
			return undefined;
		},
		"modes.get_delegation": () => ({ mode: delegationMode }),
		"modes.set_delegation": params => {
			delegationMode = typeof params.mode === "string" ? params.mode : "default";
			return { mode: delegationMode };
		},
		user_profile_set: params => ({
			name: typeof params.name === "string" ? params.name : "",
			experience: typeof params.experience === "string" ? params.experience : null,
		}),
		// The mode the bridge's `setAccountRotation` applies: legacy "even" is "drain".
		account_rotation_set: params => ({ mode: parseAccountRotationPref(params.mode) }),
		get_gui_themes: () => ({ themes: [] }),
		get_plugins: () => ({ plugins: [] }),
		get_marketplaces: () => ({ marketplaces: [] }),
		get_prompt_templates: () => ({ templates: [] }),
		get_hooks: () => ({ hooks: [] }),
		get_mcp_servers: () => ({ servers: [] }),
		get_skills: () => ({ skills: fixtureEnv.MOMO_TEST_PSTACK === "1" ? rootSkills() : [] }),
		get_agent_definitions: () => ({ agents: [] }),
		model_roles: () => ({
			roles: ROLE_META.map(meta => ({
				...meta,
				// A fallback stands in for the model the person saved as their default (`MOMO_TEST_STAND_IN`).
				...(standIn && meta.id === "default"
					? { model: `${standIn.provider}/${standIn.id}`, source: "global" }
					: { source: "default" }),
				candidates: [{ provider: "fixture", id: "local-fixture", name: "Local fixture", kind: "chat" }],
			})),
		}),
		// gui-bridge model-setup-facts.ts: billing per provider from stock's auth data, the facts of every model in
		// the roles' pools. Signed in: Anthropic and OpenAI Codex are subscriptions; OpenRouter (API key) is metered;
		// Apple's on-device runtime is free. The fixture's own local model is keyless and local.
		model_setup_facts: (): ModelSetupFacts => ({
			providers: {
				anthropic: { billing: "subscription", basis: "oauth" },
				"openai-codex": { billing: "subscription", basis: "oauth" },
				openrouter: { billing: "metered", basis: "api-key" },
				apple: { billing: "free", basis: "local-keyless" },
				fixture: { billing: "free", basis: "local-keyless" },
			},
			models: Object.fromEntries(
				catalogModels().map(entry => {
					const anthropic = entry.provider === "anthropic";
					const opus = entry.id.includes("opus");
					return [
						`${entry.provider}/${entry.id}`,
						{
							provider: entry.provider,
							id: entry.id,
							name: entry.name,
							kind: "chat",
							family: anthropic ? "anthropic" : "unknown",
							...(anthropic ? { int: opus ? 62 : 55, tps: opus ? 38 : 70 } : {}),
							contextWindow: entry.contextWindow,
							inputPrice: anthropic ? (opus ? 15 : 3) : 0,
							outputPrice: anthropic ? (opus ? 75 : 15) : 0,
							image: anthropic,
						},
					];
				}),
			),
			roles: Object.fromEntries(
				ROLE_META.map(meta => [meta.id, modelRoles[meta.id] ? { persisted: modelRoles[meta.id] } : {}]),
			),
			judgePins: [],
		}),
		// gui-bridge model-setup-facts.ts `session_spend`: the journal's spend per provider and the billing classes
		// above. `MOMO_TEST_SESSION_SPEND` (JSON of `providers`) sets what the journal spent; without it the journal's
		// `MOMO_TEST_SESSION_COST` (sessions.usage_history) was spent on an Anthropic subscription.
		session_spend: () => ({
			providers: fixtureEnv.MOMO_TEST_SESSION_SPEND
				? JSON.parse(fixtureEnv.MOMO_TEST_SESSION_SPEND)
				: Number(fixtureEnv.MOMO_TEST_SESSION_COST ?? 0) > 0
					? {
							anthropic: {
								billing: "subscription",
								name: "Anthropic (Claude Pro/Max)",
								cost: Number(fixtureEnv.MOMO_TEST_SESSION_COST),
								today: Number(fixtureEnv.MOMO_TEST_SESSION_COST),
							},
						}
					: {},
			billing: { anthropic: "subscription", "openai-codex": "subscription", openrouter: "metered", fixture: "free" },
		}),
		// Stock `fetchUsageReports` for the fixture provider: limited only after `fixture usage limit`.
		usage: () => ({
			reports:
				usageAccounts ??
				ownerUsage() ??
				(usageLimitResetAt === undefined
					? boardUsage
						? [
								{
									provider: "fixture",
									fetchedAt: Date.now(),
									account: "work@example.com",
									active: true,
									limits: [
										{
											id: "fixture:5h",
											label: "5 hour",
											windowId: "5h",
											usedFraction: 0.62,
											resetsAt: Date.now() + 2 * 3_600_000 + 60_000,
										},
										{
											id: "fixture:7d",
											label: "7 day",
											windowId: "7d",
											usedFraction: 0.41,
											resetsAt: Date.now() + 4 * 86_400_000,
										},
									],
								},
							]
						: []
					: [{ provider: "fixture", fetchedAt: Date.now(), limits: [], resetAt: usageLimitResetAt }]),
			session: {
				input: 0,
				output: 0,
				cacheRead: 0,
				cacheWrite: 0,
				totalTokens: 0,
				orchestrationTokens: 0,
				premiumRequests: 0,
				cost: 0,
			},
		}),
		...(modelsData || firstRunSignIn ? modelsPageMethods : {}),
		...autopilot.bridgeMethods,
		...checkout.bridgeMethods,
		...(worktreeLifecycle ? worktreeLifecycleMethods : {}),
	};
	// As the bridge: an item's notice is `agent_control.mail` under a name an older bridge refuses.
	bridgeMethods["agent_control.item_notice"] = bridgeMethods["agent_control.mail"];
	const serveBridge = (socket: net.Socket, line: string) => {
		const request: { id?: unknown; method?: unknown; params?: Params } = JSON.parse(line);
		const method = String(request.method);
		const params = request.params ?? {};
		record({
			type: method,
			...params,
			...(method === "agent_control.aside" || method === "agent_control.sent" ? { ompInstance } : {}),
		});
		const reply = (result: unknown) => socket.write(`${JSON.stringify({ id: request.id, ok: true, result })}\n`);
		const fail = (error: string) => socket.write(`${JSON.stringify({ id: request.id, ok: false, error })}\n`);
		const handler = Object.hasOwn(bridgeMethods, method) ? bridgeMethods[method] : undefined;
		if (!handler) {
			fail(`Fixture bridge does not implement ${method}`);
			return;
		}
		try {
			const result = handler(params, reply);
			if (result instanceof Promise) void result.then(reply, error => fail(String(error)));
			else if (result !== undefined) reply(result);
		} catch (error) {
			fail(error instanceof Error ? error.message : String(error));
		}
	};

	const MATH_REPLY = `只有统计口径相同时，才有：

\\[\\boxed{TPM = TPS \\times 60}\\]

- \\(P\\)：参数数量，例如 \\(8\\times10^9\\)。

那么，纯权重带宽模型下：

\\[
\\boxed{TPS_{\\text{decode}}\\approx \\frac{\\text{显存有效带宽，byte/s}}{\\text{每步读取的权重，byte}}}
\\]

纯生成阶段 TPS：

\\[
TPS_{\\text{decode}}
=
\\frac{500-1}{12-2}
=
49.9
\\]

减 1 是因为，第一个 token 已经在第 2 秒收到。

\\[
T_{\\text{请求}} = T_{\\text{排队等待}} + T_{\\text{网络传输}} + T_{\\text{输入预处理}} + T_{\\text{输入分词}} + T_{\\text{首令牌等待}} + \\frac{N_{\\text{输出令牌总数}}-1}{TPS_{\\text{decode}}} + T_{\\text{结果后处理}} + T_{\\text{客户端渲染}}
\\]`;
	// Only the three explicit embeds draw cards. The deck link and quoted path stay inline.
	const DOCUMENTS_REPLY = [
		"See [the deck](docs/deck.pptx). `docs/gone.docx` was removed.",
		"![](docs/q3.xlsx) ![](docs/table.csv) ![](docs/deck.pptx)",
	].join("\n\n");
	// Bare path mentions (MixA A116/A117): a file with a line, a folder in inline
	// code, a Korean line reference, and a path that does not exist.
	const PATHS_REPLY = [
		"Updated local/PLAN.md:3 and wrote the notes into `local/`.",
		"",
		"local/PLAN.md 1번 줄 is the title; src/gone.ts was never created.",
	].join("\n");
	// Reply actions (MixA A113/A114, A118, A120): a web, a mail and a path link,
	// Korean glued to bold and to a bare URL, and a shell fence.
	const ACTIONS_REPLY = [
		"Read [the docs](http://127.0.0.1:9/docs), write to [the team](mailto:team@example.com) or open src/app.ts.",
		"",
		"결과는 **0.118%**이며 자세한 내용은 https://example.com/report에서 확인해요.",
		"",
		"```bash",
		"echo momo-run-in-terminal",
		"```",
	].join("\n");
	// GitHub-flavored structure as a model writes it: anchors, local/mail links,
	// task list, aligned table, the five alerts, a plain quote, unlabeled and
	// labeled fences, a mermaid fence and footnotes.
	const MARKDOWN_REPLY = [
		"## Release checklist",
		"",
		"Jump to [the notes](#notes), open [the plan](local://PLAN.md), or write to [the team](mailto:team@example.com).",
		"",
		"- [x] Types pass",
		"- [ ] Captures in both themes",
		"",
		"| Step | Count | Owner |",
		"|:-----|:-----:|------:|",
		"| Build | 3 | ci |",
		"| Review | 12 | Kim |",
		"",
		"> [!NOTE]",
		"> Notes stay readable.",
		"",
		"> [!TIP]",
		"> Tips mark their rule only.",
		"",
		"> [!IMPORTANT]",
		"> Important carries the accent.",
		"",
		"> [!WARNING]",
		"> Back up first.",
		"",
		"> [!CAUTION]",
		"> This cannot be undone.",
		"",
		"> A plain quote stays upright.",
		"",
		"```",
		"function plain() { return 'no guessed colors'; }",
		"```",
		"",
		"```ts",
		"const answer: number = 42; // a long line that runs past the edge of the block so wrapping has something to do",
		"```",
		"",
		"```mermaid",
		"graph LR",
		"  Plan --> Build --> Ship",
		"```",
		"",
		"### Notes",
		"",
		"Footnotes link both ways.[^1]",
		"",
		"[^1]: Refs and backrefs point at each other.",
	].join("\n");
	// Streamed and then held mid-paragraph: the live tail must render, not show markers.
	const MARKDOWN_STREAM =
		"## Live answer\n\nThe first block is done.\n\nStreaming **bold**, `code` and a [link](https://example.com) render live while the";

	// An svg fence as stock omp teaches models to write it (theme tokens), plus
	// a script and an onload handler the preview must never run.
	const SVG_REPLY = [
		"Here is the badge:",
		"",
		"```svg",
		'<svg viewBox="0 0 120 60" width="240" height="120" onload="window.__svgPwned = 1">',
		"  <script>window.__svgPwned = 2</script>",
		'  <rect x="4" y="4" width="112" height="52" rx="10" fill="none" stroke="var(--accent)" stroke-width="4"/>',
		'  <circle cx="30" cy="30" r="12" fill="var(--success)"/>',
		'  <text x="50" y="36" font-size="14" fill="var(--fg)">OMP</text>',
		"</svg>",
		"```",
	].join("\n");
	// The figure kind of the empty-box report: viewBox only (no width/height),
	// every theme token stock teaches, Korean labels.
	const SVG_VIEWBOX_REPLY = [
		"요청 흐름입니다:",
		"",
		"```svg",
		'<svg viewBox="0 0 760 470" xmlns="http://www.w3.org/2000/svg">',
		'  <rect x="10" y="10" width="740" height="450" rx="14" fill="var(--surface)" stroke="var(--border)" stroke-width="2"/>',
		'  <text x="40" y="58" font-size="24" font-weight="600" fill="var(--fg)">요청 흐름</text>',
		'  <text x="40" y="88" font-size="15" fill="var(--muted)">브라우저에서 데이터베이스까지</text>',
		'  <rect x="40" y="130" width="200" height="90" rx="10" fill="none" stroke="var(--accent)" stroke-width="3"/>',
		'  <text x="140" y="182" font-size="18" text-anchor="middle" fill="var(--fg)">브라우저</text>',
		'  <rect x="280" y="130" width="200" height="90" rx="10" fill="none" stroke="var(--c2)" stroke-width="3"/>',
		'  <text x="380" y="182" font-size="18" text-anchor="middle" fill="var(--fg)">API 서버</text>',
		'  <rect x="520" y="130" width="200" height="90" rx="10" fill="none" stroke="var(--c3)" stroke-width="3"/>',
		'  <text x="620" y="182" font-size="18" text-anchor="middle" fill="var(--fg)">데이터베이스</text>',
		'  <path d="M240 175 H280 M480 175 H520" stroke="var(--border)" stroke-width="3"/>',
		'  <circle cx="80" cy="300" r="16" fill="var(--success)"/>',
		'  <text x="110" y="306" font-size="16" fill="var(--fg)">성공</text>',
		'  <circle cx="260" cy="300" r="16" fill="var(--error)"/>',
		'  <text x="290" y="306" font-size="16" fill="var(--fg)">실패</text>',
		'  <rect x="40" y="360" width="100" height="60" fill="var(--c1)"/>',
		'  <rect x="160" y="380" width="100" height="40" fill="var(--c2)"/>',
		'  <rect x="280" y="340" width="100" height="80" fill="var(--c3)"/>',
		'  <rect x="400" y="390" width="100" height="30" fill="var(--c4)"/>',
		'  <rect x="520" y="350" width="100" height="70" fill="var(--c5)"/>',
		"</svg>",
		"```",
	].join("\n");
	// The answer to "show me the changed look" (owner, 5 Nov 2026): a before/after pair and a gallery of three, as
	// absolute paths in the session's folder, the way an agent names the screenshots it took.
	const replyImages = (): string => {
		const shots = nodePath.join(process.cwd(), "shots");
		fs.mkdirSync(shots, { recursive: true });
		const docs = nodePath.join(E2E_DIR, "../native/memory/docs");
		const files = {
			"before.png": nodePath.join(docs, "web-projects-home.png"),
			"after.png": nodePath.join(docs, "web-project-view.png"),
			"social.png": nodePath.join(E2E_DIR, "../resources/brand/social-preview.png"),
		};
		for (const [name, from] of Object.entries(files)) fs.copyFileSync(from, nodePath.join(shots, name));
		const shot = (name: string) => nodePath.join(shots, name);
		return [
			"Here is the changed look.",
			"",
			`![Before: the projects home](${shot("before.png")})`,
			`![After: one project open](${shot("after.png")})`,
			"",
			"The project view now opens from the home list.",
			"",
			`![Home](${shot("before.png")})`,
			`![Project](${shot("after.png")})`,
			`![Social preview](${shot("social.png")})`,
		].join("\n");
	};
	// The rest of what a reply can show by file or fence: an svg figure, a video, a sound and a table file's card, the
	// files written into the session's folder (parity surfaces `reply-media`, `reply-media-zoom`).
	const replyMedia = (): string => {
		const out = nodePath.join(process.cwd(), "shots");
		fs.mkdirSync(out, { recursive: true });
		for (const name of ["clip.webm", "tone.mp3"])
			fs.copyFileSync(nodePath.join(E2E_DIR, "media", name), nodePath.join(out, name));
		fs.writeFileSync(nodePath.join(out, "results.csv"), "check,before,after\nfirst screen JS,2156302,2158239\n");
		return [
			"## Media",
			"",
			"```svg",
			'<svg viewBox="0 0 360 120" xmlns="http://www.w3.org/2000/svg">',
			'  <rect x="10" y="20" width="100" height="80" rx="10" fill="none" stroke="var(--accent)" stroke-width="3"/>',
			'  <text x="60" y="66" font-size="16" text-anchor="middle" fill="var(--fg)">Before</text>',
			'  <path d="M120 60 H230" stroke="var(--border)" stroke-width="3"/>',
			'  <rect x="240" y="20" width="100" height="80" rx="10" fill="none" stroke="var(--success)" stroke-width="3"/>',
			'  <text x="290" y="66" font-size="16" text-anchor="middle" fill="var(--fg)">After</text>',
			"</svg>",
			"```",
			"",
			`![The recorded run](${nodePath.join(out, "clip.webm")})`,
			"",
			`![The alert sound](${nodePath.join(out, "tone.mp3")})`,
			"",
			`The numbers: ![results](${nodePath.join(out, "results.csv")})`,
		].join("\n");
	};

	// One reply holding every kind of figure box: a mermaid fence, an svg fence and a code block.
	const FIGURES_REPLY = [
		"Three boxes, one header each:",
		"",
		"```mermaid",
		"graph LR",
		"  Plan --> Build --> Ship",
		"```",
		"",
		"```svg",
		'<svg viewBox="0 0 120 60" width="240" height="120">',
		'  <rect x="4" y="4" width="112" height="52" rx="10" fill="none" stroke="var(--accent)" stroke-width="4"/>',
		'  <circle cx="30" cy="30" r="12" fill="var(--success)"/>',
		'  <text x="50" y="36" font-size="14" fill="var(--fg)">OMP</text>',
		"</svg>",
		"```",
		"",
		"```ts",
		"export const answer: number = 42;",
		"```",
	].join("\n");

	// Deterministic, held stages: the test advances only after observing the
	// current surface. This avoids racing screenshots against fixture timers.
	let advanceWork: (() => void) | undefined;
	let appendWorkOutput: (() => void) | undefined;
	/** `fixture:work-stream`: stream the current step's output and its subagents' events until the step moves on. */
	let streamWork: (() => void) | undefined;
	let workStreamTimer: Timer | undefined;
	let workTicks = 0;
	const recordedMessages = new Map<string, AgentMessage[]>();
	const startWorkView = (user: AgentMessage) => {
		const screenshot = Buffer.from(
			'<svg xmlns="http://www.w3.org/2000/svg" width="720" height="320" viewBox="0 0 720 320"><rect width="720" height="320" fill="#faf9f6"/><rect width="720" height="38" fill="#eceae5"/><circle cx="20" cy="19" r="5" fill="#b8b3a9"/><text x="44" y="24" font-family="sans-serif" font-size="12" fill="#69665e">example.com · Workspace</text><text x="48" y="94" font-family="sans-serif" font-size="28" fill="#35332e">Project overview</text><text x="48" y="124" font-family="sans-serif" font-size="14" fill="#827d73">A calm workspace for the next step.</text><rect x="48" y="158" width="288" height="110" rx="8" fill="#efede7"/><rect x="358" y="158" width="314" height="110" rx="8" fill="#efede7"/><text x="70" y="192" font-family="sans-serif" font-size="15" fill="#69665e">Implementation</text><text x="380" y="192" font-family="sans-serif" font-size="15" fill="#69665e">Review</text><text x="70" y="228" font-family="sans-serif" font-size="12" fill="#827d73">Ready to continue</text><text x="380" y="228" font-family="sans-serif" font-size="12" fill="#827d73">Reading source files</text></svg>',
		).toString("base64");
		type WorkFixtureStep = {
			name: string;
			args: Record<string, unknown>;
			result: { content: AgentMessage["content"]; details?: Record<string, unknown> };
		};
		// MOMO_TEST_WORK_TYPES_FAIL=1: the run's type check fails, as stock records a non-zero exit.
		const typesFail = fixtureEnv.MOMO_TEST_WORK_TYPES_FAIL === "1";
		// MOMO_TEST_WORK_RICH=1: the card's captures show its chips and grouped steps — the search
		// steps share one intent, the eval step becomes a test run (a Tests chip) and the last step starts a dev server (a Preview chip).
		const workRich = fixtureEnv.MOMO_TEST_WORK_RICH === "1";
		const typesFailure: WorkFixtureStep["result"] = {
			content: [
				{
					type: "text",
					text: "$ tsc --noEmit\nsrc/workspace.ts(3,3): error TS2322: Type 'string' is not assignable to type 'boolean'.\nerror: script \"check:types\" exited with code 2",
				},
			],
			details: { exitCode: 2 },
		};
		// The edit step's two changes, each taller than the stage: following must land on the newest
		// one's first changed line, which neither the stage's top nor its bottom shows.
		const readyLines = ["  ready: false,", ...Array.from({ length: 16 }, (_, i) => `  check${i + 1}: true,`)];
		const startLines = [
			"export function start() {",
			...Array.from({ length: 16 }, (_, i) => `  run('step ${i + 1}');`),
			"}",
		];
		const editDiff = [
			`@@ -1,4 +1,${3 + readyLines.length} @@`,
			" export const workspace = {",
			"   title: 'Live work',",
			"-  ready: true,",
			...readyLines.map(line => `+${line}`),
			" };",
			`@@ -30,3 +${29 + readyLines.length},${2 + startLines.length} @@`,
			" // Starts the workspace.",
			"-export function start() {}",
			...startLines.map(line => `+${line}`),
			" export default workspace;",
		].join("\n");
		const steps: WorkFixtureStep[] = [
			{
				name: "bash",
				args: { command: "bun run check:types", intent: "Checking the workspace types" },
				result: typesFail
					? typesFailure
					: {
							content: [{ type: "text", text: "$ tsc --noEmit\nChecking renderer components…" }],
							details: { exitCode: 0 },
						},
			},
			{
				name: "write",
				args: {
					path: "src/workspace.ts",
					content: "export const workspace = {\n  title: 'Live work',\n  ready: true,\n};\n",
				},
				result: { content: [{ type: "text", text: "Wrote src/workspace.ts" }] },
			},
			{
				name: "read",
				args: { path: "src/workspace.ts" },
				result: {
					content: [
						{ type: "text", text: "export const workspace = {\n  title: 'Live work',\n  ready: true,\n};" },
					],
					details: {
						displayContent: {
							text: "export const workspace = {\n  title: 'Live work',\n  ready: true,\n};",
							startLine: 1,
						},
					},
				},
			},
			{
				name: "task",
				args: {
					tasks: [
						{ name: "WorkspaceScout", task: "Read the workspace state" },
						{ name: "WorkspaceReview", task: "Review accessibility" },
					],
				},
				result: {
					content: [{ type: "text", text: "Agents are reading the workspace" }],
					details: {
						progress: [
							{ id: "WorkspaceScout", status: "running", lastIntent: "Reading source files" },
							{ id: "WorkspaceReview", status: "running", lastIntent: "Reviewing keyboard navigation" },
						],
					},
				},
			},
			{
				name: "wait",
				args: { i: "background activity" },
				result: { content: [{ type: "text", text: "Waiting for background activity" }] },
			},
			{
				name: "wait",
				args: { i: "background activity" },
				result: { content: [{ type: "text", text: "Waiting for background activity" }] },
			},
			{
				name: "browser",
				args: { action: "run", code: "await tab.screenshot()", url: "https://example.com/workspace" },
				result: {
					content: [{ type: "image", mimeType: "image/svg+xml", data: screenshot }],
					details: { url: "https://example.com/workspace" },
				},
			},
			{
				name: "computer",
				args: { action: "screenshot" },
				result: { content: [{ type: "image", mimeType: "image/svg+xml", data: screenshot }] },
			},
			{
				name: "edit",
				args: {
					path: "src/workspace.ts",
					edits: [
						{ old_text: "  ready: true,", new_text: readyLines.join("\n") },
						{ old_text: "export function start() {}", new_text: startLines.join("\n") },
					],
				},
				result: {
					content: [{ type: "text", text: "Updated workspace state" }],
					details: { diff: editDiff },
				},
			},
			{
				name: "eval",
				args: { code: "console.log(workspace.title)", language: "javascript" },
				result: { content: [{ type: "text", text: "Live work\nWorkspace state is ready" }] },
			},
			{
				name: "grep",
				args: { pattern: "workspace", path: "src", ...(workRich ? { intent: "Finding the workspace code" } : {}) },
				result: {
					content: [
						{
							type: "text",
							text: "src/workspace.ts:1:export const workspace = {\nsrc/app.ts:4:import { workspace } from './workspace';",
						},
					],
				},
			},
			{
				name: "glob",
				args: { pattern: "src/*.ts", ...(workRich ? { intent: "Finding the workspace code" } : {}) },
				result: { content: [{ type: "text", text: "src/workspace.ts\nsrc/app.ts" }] },
			},
			{
				name: "web_search",
				args: { query: "accessible keyboard navigation" },
				result: {
					content: [
						{
							type: "text",
							text: "Keyboard accessibility · W3C\nhttps://www.w3.org/WAI/\nMake every control reachable with the keyboard.",
						},
					],
				},
			},
		];
		if (workRich) {
			steps[steps.length - 1] = {
				name: "bash",
				args: { command: "bun run dev", intent: "Starting the dev server" },
				result: {
					content: [
						{
							type: "text",
							text: "$ vite\n\n  VITE v7.1.2  ready in 312 ms\n\n  ➜  Local:   http://localhost:5173/",
						},
					],
					details: { exitCode: 0 },
				},
			};
			steps[steps.findIndex(step => step.name === "eval")] = {
				name: "bash",
				args: { command: "bunx vitest run", intent: "Running the workspace tests" },
				result: {
					content: [
						{
							type: "text",
							text: " Test Files  4 passed (4)\n      Tests  128 passed (128)\n   Duration  2.31s",
						},
					],
					details: { exitCode: 0 },
				},
			};
		}
		const turn: AgentMessage[] = [user];
		let index = -1;
		const shell: AgentMessage = { role: "assistant", content: [], timestamp: Date.now() };
		write({ type: "message_start", message: shell });
		write({
			type: "message_update",
			message: shell,
			assistantMessageEvent: {
				type: "thinking_delta",
				contentIndex: 0,
				delta: "Preparing the workspace and checking the implementation.",
				partial: shell,
			},
		});
		const finishStep = () => {
			clearInterval(workStreamTimer);
			if (index < 0 || index >= steps.length) return;
			const step = steps[index];
			const id = `work-view-${index}`;
			if (step.name === "task") {
				step.result.details = {
					results: subagentRoster.map(agent => ({
						id: agent.id,
						agent: agent.agent,
						output: "Workspace has 5 lines.",
						exitCode: 0,
					})),
				};
				for (const agent of subagentRoster) {
					agent.status = "completed";
					const messages = recordedMessages.get(agent.id) ?? [];
					messages.push({
						role: "toolResult",
						toolCallId: `${agent.id}-bash`,
						toolName: "bash",
						content: [{ type: "text", text: `5 src/workspace.ts · ${agent.id}` }],
						details: { exitCode: 0 },
						isError: false,
						timestamp: Date.now(),
					});
					recordedMessages.set(agent.id, messages);
					write({
						type: "subagent_event",
						payload: {
							id: agent.id,
							event: {
								type: "tool_execution_end",
								toolCallId: `${agent.id}-bash`,
								toolName: "bash",
								result: {
									content: [{ type: "text", text: `5 src/workspace.ts · ${agent.id}` }],
									details: { exitCode: 0 },
								},
								isError: false,
							},
						},
					});
					write({
						type: "subagent_lifecycle",
						payload: { ...agent, agentSource: "bundled", status: "completed" },
					});
				}
			}
			write({
				type: "tool_execution_end",
				toolCallId: id,
				toolName: step.name,
				result: step.result,
				isError: false,
			});
			const result: AgentMessage = {
				role: "toolResult",
				toolCallId: id,
				toolName: step.name,
				content: step.result.content,
				details: step.result.details,
				timestamp: Date.now(),
			};
			appendMessage(result);
			write({ type: "message_end", message: result });
			turn.push(result);
		};
		advanceWork = () => {
			finishStep();
			index++;
			if (index === steps.length) {
				const answer: AgentMessage = {
					role: "assistant",
					content: [{ type: "text", text: "Live workspace finished" }],
					timestamp: Date.now(),
					provider: model.provider,
					model: model.id,
					stopReason: "stop",
				};
				appendMessage(answer);
				write({ type: "message_end", message: answer });
				endTurn([...turn, answer]);
				advanceWork = undefined;
				appendWorkOutput = undefined;
				streamWork = undefined;
				return;
			}
			const step = steps[index];
			const id = `work-view-${index}`;
			// Like stock, the first call ends the reply whose thinking streamed since message_start:
			// one assistant message (same timestamp) carries the thinking and the call.
			const toolCall = { type: "toolCall" as const, id, name: step.name, arguments: step.args };
			const call: AgentMessage = {
				role: "assistant",
				content:
					index === 0
						? [
								{ type: "thinking", thinking: "Preparing the workspace and checking the implementation." },
								toolCall,
							]
						: [toolCall],
				timestamp: index === 0 ? shell.timestamp : Date.now(),
				provider: model.provider,
				model: model.id,
				stopReason: "toolUse",
			};
			if (index > 0) write({ type: "message_start", message: call });
			appendMessage(call);
			write({ type: "message_end", message: call });
			turn.push(call);
			if (index === 0) {
				const notices: AgentMessage[] = [
					{
						role: "custom",
						id: "work-view-irc",
						customType: "irc:incoming",
						content: "Workspace coordination from DocsAgent",
						details: {
							from: "DocsAgent",
							message: "Workspace coordination is ready.\n**IRC details stay inside this work card.**",
						},
						timestamp: Date.now(),
					},
					{
						role: "custom",
						id: "work-view-advisor",
						customType: "advisor",
						content: "Advisor notes",
						details: {
							notes: [
								{
									note: "Check keyboard reachability before finishing.\n**Advisor details stay inside this work card.**",
									severity: "concern",
								},
							],
						},
						timestamp: Date.now(),
					},
				];
				for (const notice of notices) {
					appendMessage(notice);
					write({ type: "message_end", message: notice });
					turn.push(notice);
				}
			}
			write({ type: "tool_execution_start", toolCallId: id, toolName: step.name, args: step.args });
			write({
				type: "tool_execution_update",
				toolCallId: id,
				toolName: step.name,
				args: step.args,
				// Stock reports a command's exit code only with its end, never on a running update.
				partialResult: step.name === "bash" ? { content: step.result.content } : step.result,
			});
			if (step.name === "task") {
				// MOMO_TEST_WORK_AGENTS=<n>: n agents instead of two (e2e/load-performance.e2e.ts).
				const agentCount = Number(fixtureEnv.MOMO_TEST_WORK_AGENTS ?? 2);
				const agentNames =
					agentCount === 2
						? ["WorkspaceScout", "WorkspaceReview"]
						: Array.from({ length: agentCount }, (_, at) => `WorkspaceAgent${at + 1}`);
				subagentRoster = agentNames.map((name, agentIndex) => ({
					id: name,
					index: agentIndex,
					agent: "scout",
					status: "running",
					live: true,
					parentToolCallId: id,
					lastUpdate: Date.now(),
				}));
				for (const agent of subagentRoster)
					write({ type: "subagent_lifecycle", payload: { ...agent, agentSource: "bundled", status: "started" } });
				for (const agent of subagentRoster) {
					recordedMessages.set(agent.id, [
						// Progress counts the completed read, then the wc execution below.
						// Keep that first call in the transcript so catch-up has no phantom gap.
						{
							role: "assistant",
							timestamp: Date.now() - 2,
							content: [
								{
									type: "toolCall",
									id: `${agent.id}-read`,
									name: "read",
									arguments: { path: "src/workspace.ts" },
								},
							],
						},
						{
							role: "toolResult",
							toolCallId: `${agent.id}-read`,
							toolName: "read",
							content: [{ type: "text", text: "export const workspace = { ready: true };" }],
							isError: false,
							timestamp: Date.now() - 1,
						},
						{
							role: "assistant",
							timestamp: Date.now(),
							content: [
								{
									type: "toolCall",
									id: `${agent.id}-bash`,
									name: "bash",
									arguments: { command: "wc -l src/workspace.ts", intent: "Counting workspace lines" },
								},
							],
						},
					]);
					agent.progress = {
						id: agent.id,
						index: agent.index,
						agent: agent.agent,
						agentSource: "bundled",
						status: "running",
						task: "Inspect workspace",
						lastIntent: agent.index === 0 ? "Reading source files" : "Reviewing keyboard navigation",
						currentTool: "bash",
						currentToolArgs: JSON.stringify({ command: "wc -l src/workspace.ts" }),
						currentToolIntent: agent.index === 0 ? "Reading source files" : "Reviewing keyboard navigation",
						recentTools: [],
						recentOutput: [],
						toolCount: 1,
						requests: 1,
						tokens: 10,
						cost: 0,
						durationMs: 100,
					};
					write({
						type: "subagent_progress",
						payload: {
							index: agent.index,
							agent: agent.agent,
							agentSource: "bundled",
							task: "Inspect workspace",
							parentToolCallId: id,
							progress: agent.progress,
						},
					});
				}
			}
		};
		appendWorkOutput = () => {
			if (index === 3) {
				for (const agent of subagentRoster) {
					if (agent.progress) {
						agent.progress = {
							...agent.progress,
							currentToolIntent: "Counting source lines",
							toolCount: 2,
							tokens: 84,
							durationMs: 1200,
						};
						write({
							type: "subagent_progress",
							payload: {
								index: agent.index,
								agent: agent.agent,
								agentSource: "bundled",
								task: "Inspect workspace",
								parentToolCallId: agent.parentToolCallId,
								progress: agent.progress,
							},
						});
					}
					write({
						type: "subagent_event",
						payload: {
							id: agent.id,
							event: {
								type: "tool_execution_start",
								toolCallId: `${agent.id}-bash`,
								toolName: "bash",
								args: { command: "wc -l src/workspace.ts", intent: "Counting workspace lines" },
							},
						},
					});
					write({
						type: "subagent_event",
						payload: {
							id: agent.id,
							event: {
								type: "tool_execution_update",
								toolCallId: `${agent.id}-bash`,
								toolName: "bash",
								args: { command: "wc -l src/workspace.ts" },
								partialResult: { content: [{ type: "text", text: `5 src/workspace.ts · ${agent.id}` }] },
							},
						},
					});
				}
				return;
			}
			if (index !== 0) return;
			steps[0].result = typesFail
				? typesFailure
				: {
						content: [
							{
								type: "text",
								text: "$ tsc --noEmit\nChecking renderer components…\nChecking workspace state…\n\u001b[32mAll types are valid\u001b[0m",
							},
						],
						details: { exitCode: 0 },
					};
			write({
				type: "tool_execution_update",
				toolCallId: "work-view-0",
				toolName: "bash",
				args: steps[0].args,
				partialResult: { content: steps[0].result.content },
			});
		};
		streamWork = () => {
			clearInterval(workStreamTimer);
			const step = steps[index];
			if (!step) return;
			const id = `work-view-${index}`;
			let tick = 0;
			let output = "";
			const agentOutput = new Map<string, string>();
			const agentReply = new Map<string, string>();
			const replyStart = Date.now();
			// ~30 frames a second, the rate stock forwards a busy tool's partials.
			workStreamTimer = setInterval(() => {
				tick++;
				workTicks++;
				output += `${step.name} output line ${tick}: ${"x".repeat(tick % 80)}\n`;
				if (step.name === "bash")
					write({
						type: "tool_execution_update",
						toolCallId: id,
						toolName: step.name,
						args: step.args,
						partialResult: { content: [{ type: "text", text: output }] },
					});
				for (const agent of subagentRoster) {
					const text = `${agentOutput.get(agent.id) ?? ""}${agent.id} line ${tick}\n`;
					agentOutput.set(agent.id, text);
					write({
						type: "subagent_event",
						payload: {
							id: agent.id,
							event: {
								type: "tool_execution_update",
								toolCallId: `${agent.id}-bash`,
								toolName: "bash",
								args: { command: "wc -l src/workspace.ts" },
								partialResult: { content: [{ type: "text", text }] },
							},
						},
					});
					// Stock forwards a subagent's stream unfiltered ("full" message updates):
					// every delta carries the whole reply so far, twice.
					const delta = `Checking ${agent.id} step ${tick}. `;
					const reply = `${agentReply.get(agent.id) ?? ""}${delta}`;
					agentReply.set(agent.id, reply);
					const message: AgentMessage = {
						role: "assistant",
						content: [{ type: "text", text: reply }],
						timestamp: replyStart,
					};
					write({
						type: "subagent_event",
						payload: {
							id: agent.id,
							event: {
								type: "message_update",
								message,
								assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta, partial: message },
							},
						},
					});
					if (agent.progress && tick % 10 === 0) {
						agent.progress = { ...agent.progress, tokens: agent.progress.tokens + 40, durationMs: tick * 33 };
						write({
							type: "subagent_progress",
							payload: {
								index: agent.index,
								agent: agent.agent,
								agentSource: "bundled",
								task: "Inspect workspace",
								parentToolCallId: agent.parentToolCallId,
								progress: agent.progress,
							},
						});
					}
				}
			}, 33);
		};
	};
	/**
	 * `fixture flow`: one turn played op by op through `fixture:flow:<json>` bash lines, in stock's
	 * event order, so an audit can stage a real run's sequence: calls and their agents, steers and
	 * follow-ups, a question, a mid-turn compaction, a plan proposal (stock's silent abort), a stop.
	 */
	let flow:
		| {
				op: (spec: Record<string, unknown>) => string | undefined;
				answer: (command: Record<string, unknown>) => boolean;
				abort: () => boolean;
		  }
		| undefined;
	const startFlow = (user: AgentMessage) => {
		const turn: AgentMessage[] = [user];
		const running = new Map<string, string>();
		subagentRoster = [];
		let pendingAsk: string | undefined;
		let asks = 0;
		const say = (message: AgentMessage) => {
			appendMessage(message);
			write({ type: "message_start", message });
			write({ type: "message_end", message });
			turn.push(message);
		};
		const call = (id: string, name: string, args: Record<string, unknown>) => {
			say({
				role: "assistant",
				content: [{ type: "toolCall", id, name, arguments: args }],
				timestamp: Date.now(),
				provider: model.provider,
				model: model.id,
				stopReason: "toolUse",
			});
			running.set(id, name);
			write({ type: "tool_execution_start", toolCallId: id, toolName: name, args });
		};
		const end = (id: string, text: string, isError: boolean, details?: Record<string, unknown>) => {
			const name = running.get(id) ?? "bash";
			running.delete(id);
			const content: AgentMessage["content"] = [{ type: "text", text }];
			write({ type: "tool_execution_end", toolCallId: id, toolName: name, result: { content, details }, isError });
			const result: AgentMessage = {
				role: "toolResult",
				toolCallId: id,
				toolName: name,
				content,
				details,
				isError,
				timestamp: Date.now(),
			};
			appendMessage(result);
			write({ type: "message_end", message: result });
			turn.push(result);
		};
		const settle = (agent: SubagentSnapshot, status: "completed" | "aborted") => {
			agent.status = status;
			agent.live = false;
			agent.lastUpdate = Date.now();
			write({ type: "subagent_lifecycle", payload: { ...agent, agentSource: "bundled", status } });
		};
		const finish = (last: AgentMessage) => {
			say(last);
			isCompacting = false;
			endTurn([...turn]);
			flow = undefined;
		};
		flow = {
			op: spec => {
				const id = typeof spec.id === "string" ? spec.id : "";
				switch (spec.op) {
					case "call": {
						const name = String(spec.name);
						call(id, name, (spec.args as Record<string, unknown> | undefined) ?? {});
						for (const agentId of (spec.agents as string[] | undefined) ?? []) {
							const agent: SubagentSnapshot = {
								id: agentId,
								index: subagentRoster.length,
								agent: "explore",
								description: `${agentId} task`,
								status: "running",
								live: true,
								parentToolCallId: id,
								lastUpdate: Date.now(),
							};
							subagentRoster.push(agent);
							write({
								type: "subagent_lifecycle",
								payload: { ...agent, agentSource: "bundled", status: "started" },
							});
						}
						return undefined;
					}
					case "output":
						write({
							type: "tool_execution_update",
							toolCallId: id,
							toolName: running.get(id) ?? "bash",
							partialResult: { content: [{ type: "text", text: String(spec.text) }] },
						});
						return undefined;
					case "end": {
						if (!running.has(id)) return `Flow has no running call ${id}`;
						const agents = subagentRoster.filter(agent => agent.parentToolCallId === id);
						for (const agent of agents) if (agent.live) settle(agent, "completed");
						const details = agents.length
							? {
									results: agents.map(agent => ({
										id: agent.id,
										agent: agent.agent,
										exitCode: 0,
										output: `${agent.id} finished its part.`,
										durationMs: 1500,
									})),
								}
							: running.get(id) === "bash"
								? { exitCode: spec.error ? 1 : 0 }
								: undefined;
						// A renderer audit passes the tool's own `details` (stock's result shape) with `end`.
						const given = spec.details as Record<string, unknown> | undefined;
						end(id, String(spec.text ?? "done"), spec.error === true, given ?? details);
						return undefined;
					}
					// Stock delivers queued steers into the running loop as `steering` user messages.
					case "steer": {
						const steers = lanes.steering.splice(0);
						emitQueue();
						for (const text of steers)
							say({ role: "user", content: [{ type: "text", text }], steering: true, timestamp: Date.now() });
						return steers.length ? undefined : "No steer queued";
					}
					case "ask": {
						asks++;
						const askId = `flow-ask-${asks}`;
						const questions = [
							{
								id: "target",
								header: "Target",
								question: "Which environment should the checks use?",
								options: [{ label: "Staging" }, { label: "Production" }],
								recommended: 0,
							},
						];
						call(askId, "ask", { questions });
						pendingAsk = askId;
						write({ type: "extension_ui_request", id: askId, method: "ask", questions });
						return undefined;
					}
					// Stock's mid-turn maintenance: start, the compaction entry, end (the loop goes on). `skipped` ends it
					// as stock's benign skip does: no entry, nothing said.
					case "compact-start":
						isCompacting = true;
						write({ type: "auto_compaction_start", reason: "threshold", action: "context-full" });
						return undefined;
					case "compact-end": {
						isCompacting = false;
						if (spec.skipped === true) {
							write({
								type: "auto_compaction_end",
								action: "context-full",
								aborted: false,
								willRetry: false,
								skipped: true,
							});
							return undefined;
						}
						const kept = entries.find(entry => entry.message === user)?.id;
						const compaction = {
							summary: "Compacted the run so far.",
							firstKeptEntryId: kept,
							tokensBefore: 182_000,
							tokensAfter: 24_000,
						};
						append({ type: "compaction", ...compaction }, Date.now());
						write({
							type: "auto_compaction_end",
							action: "context-full",
							result: compaction,
							aborted: false,
							willRetry: false,
						});
						return undefined;
					}
					// The reply; queued follow-ups then enter the same run as new user turns.
					case "reply": {
						const answer: AgentMessage = {
							role: "assistant",
							content: [{ type: "text", text: String(spec.text ?? "Flow finished") }],
							timestamp: Date.now(),
							provider: model.provider,
							model: model.id,
							stopReason: "stop",
						};
						const followUps = lanes.followUp.splice(0);
						if (!followUps.length) {
							finish(answer);
							return undefined;
						}
						say(answer);
						emitQueue();
						for (const text of followUps)
							say({ role: "user", content: [{ type: "text", text }], timestamp: Date.now() });
						return undefined;
					}
					default:
						return `Unknown flow op ${String(spec.op)}`;
				}
			},
			answer: command => {
				if (!pendingAsk || command.id !== pendingAsk) return false;
				const answer = JSON.stringify(command.answers ?? command.value ?? null);
				end(pendingAsk, `User answered: ${answer}`, false);
				pendingAsk = undefined;
				return true;
			},
			// Stock's stop: running calls end aborted, live agents with them, then the empty aborted reply.
			abort: () => {
				for (const agent of subagentRoster) if (agent.live) settle(agent, "aborted");
				for (const [id, name] of [...running]) {
					// Stock's task returns its partial results, each cut-off agent marked aborted.
					if (name !== "task") {
						end(id, "Command aborted", true);
						continue;
					}
					const results = subagentRoster
						.filter(agent => agent.parentToolCallId === id)
						.map(agent => ({ id: agent.id, agent: agent.agent, aborted: true, exitCode: 1, output: "" }));
					end(id, "Tasks aborted", false, { results });
				}
				finish({
					role: "assistant",
					content: [],
					stopReason: "aborted",
					errorMessage: "Interrupted by user",
					timestamp: Date.now(),
					provider: model.provider,
					model: model.id,
				});
				return true;
			},
		};
	};
	/**
	 * Streams a reply's plain reasoning and its answer to the person as Anthropic does: two thinking blocks, the second
	 * flagged `narration` only when it closes (stock's `thinking_end`). Returns the blocks for the finished message.
	 */
	const streamNarration = (shell: AgentMessage, said: string): MessageContent[] => {
		const reasoning: MessageContent = { type: "thinking", thinking: STEER_REASONING };
		const update = (content: MessageContent[], event: Record<string, unknown>) =>
			write({
				type: "message_update",
				message: shell,
				assistantMessageEvent: { ...event, partial: { ...shell, content } },
			});
		update([reasoning], { type: "thinking_delta", contentIndex: 0, delta: STEER_REASONING });
		let sofar = "";
		for (const delta of said.match(/.{1,24}/g) ?? []) {
			sofar += delta;
			update([reasoning, { type: "thinking", thinking: sofar }], { type: "thinking_delta", contentIndex: 1, delta });
		}
		const closed: MessageContent[] = [reasoning, { type: "thinking", thinking: said, narration: true }];
		update(closed, { type: "thinking_end", contentIndex: 1, content: said });
		return closed;
	};
	/**
	 * `fixture steer work`: one turn that takes a steer mid-run, driven by `fixture:steer-*` bash lines. `steer-next`
	 * delivers the steer and streams the reply that answers it up to its narration's `thinking_end`, holding the reply
	 * open; `steer-answer` ends it and starts its call (`steer-finish` does too when it is still held).
	 */
	let steerWork: { deliver: () => void; answer: () => void; finish: () => void } | undefined;
	const startSteerWork = (user: AgentMessage) => {
		const turn: AgentMessage[] = [user];
		subagentRoster = [];
		const startCall = (id: string, name: string, args: Record<string, unknown>, said = "") => {
			const call: AgentMessage = {
				role: "assistant",
				content: [],
				timestamp: Date.now(),
				provider: model.provider,
				model: model.id,
				stopReason: "toolUse",
			};
			write({ type: "message_start", message: call });
			call.content = [...(said ? streamNarration(call, said) : []), { type: "toolCall", id, name, arguments: args }];
			return () => {
				appendMessage(call);
				write({ type: "message_end", message: call });
				turn.push(call);
				write({ type: "tool_execution_start", toolCallId: id, toolName: name, args });
			};
		};
		const endCall = (id: string, name: string, text: string, details?: Record<string, unknown>) => {
			const content: AgentMessage["content"] = [{ type: "text", text }];
			write({
				type: "tool_execution_end",
				toolCallId: id,
				toolName: name,
				result: { content, details },
				isError: false,
			});
			const result: AgentMessage = {
				role: "toolResult",
				toolCallId: id,
				toolName: name,
				content,
				details,
				isError: false,
				timestamp: Date.now(),
			};
			appendMessage(result);
			write({ type: "message_end", message: result });
			turn.push(result);
		};
		const startAgent = (id: string, parentToolCallId: string, task: string) => {
			const agent: SubagentSnapshot = {
				id,
				index: subagentRoster.length,
				agent: "debugger",
				status: "running",
				live: true,
				parentToolCallId,
				lastUpdate: Date.now(),
			};
			subagentRoster.push(agent);
			write({ type: "subagent_lifecycle", payload: { ...agent, agentSource: "bundled", status: "started" } });
			write({
				type: "subagent_progress",
				payload: {
					index: agent.index,
					agent: agent.agent,
					agentSource: "bundled",
					task,
					parentToolCallId,
					progress: {
						id,
						index: agent.index,
						agent: agent.agent,
						agentSource: "bundled",
						status: "running",
						task,
						lastIntent: task,
						recentTools: [],
						recentOutput: [],
						toolCount: 0,
						requests: 1,
						tokens: 10,
						cost: 0,
						durationMs: 100,
					},
				},
			});
		};
		// A command, then an agent whose task returns while the agent keeps working.
		startCall("steer-bash", "bash", {
			command: "bun test e2e/work-replay.test.ts",
			intent: "Running the lane replay",
		})();
		endCall("steer-bash", "bash", "12 pass\n0 fail", { exitCode: 0 });
		startCall("steer-task-1", "task", { tasks: [{ name: "LaneRace", task: "Find the lane conclusion race" }] })();
		startAgent("LaneRace", "steer-task-1", "Find the lane conclusion race");
		// Stock's background spawn returns at once with the spawned agent's progress row.
		endCall("steer-task-1", "task", "LaneRace is working in the background", {
			results: [],
			progress: [
				{ id: "LaneRace", index: 0, agent: "debugger", status: "running", task: "Find the lane conclusion race" },
			],
			async: { state: "running", jobId: "LaneRace", type: "task" },
		});
		let held: (() => void) | undefined;
		steerWork = {
			// Stock: the queued steer enters the running loop as a `steering` user message.
			deliver: () => {
				const steers = lanes.steering.splice(0);
				emitQueue();
				for (const text of steers) {
					const message: AgentMessage = {
						role: "user",
						content: [{ type: "text", text }],
						steering: true,
						timestamp: Date.now(),
					};
					appendMessage(message);
					write({ type: "message_start", message });
					write({ type: "message_end", message });
					turn.push(message);
				}
				const end = startCall(
					"steer-task-2",
					"task",
					{ tasks: [{ name: "CiSpeed", task: "Split CI timing" }] },
					STEER_ANSWER,
				);
				held = () => {
					held = undefined;
					end();
					startAgent("CiSpeed", "steer-task-2", "Split CI timing");
				};
			},
			answer: () => held?.(),
			finish: () => {
				held?.();
				for (const agent of subagentRoster) {
					agent.status = "completed";
					write({
						type: "subagent_lifecycle",
						payload: { ...agent, agentSource: "bundled", status: "completed" },
					});
				}
				// Stock settles each agent in the transcript: CiSpeed through its task call's result
				// rows, the detached LaneRace through an async-result delivery wrapping its
				// <task-result> envelope. A reload replays the lanes from these records alone.
				endCall("steer-task-2", "task", "CiSpeed finished", {
					results: [
						{
							id: "CiSpeed",
							agent: "debugger",
							exitCode: 0,
							output: "CI timing split into two jobs.",
							durationMs: 1800,
						},
					],
				});
				const delivery: AgentMessage = {
					role: "custom",
					customType: "async-result",
					content:
						'<system-notice>\nBackground job LaneRace has completed. Resume your work using the result below.\n<task-result id="LaneRace" agent="debugger" status="completed" duration="2.4s">\n<output>\nThe lane conclusion race is fixed.\n</output>\n</task-result>\n</system-notice>',
					display: true,
					details: {
						jobs: [
							{ jobId: "LaneRace", type: "task", status: "completed", agentId: "LaneRace", durationMs: 2400 },
						],
					},
					timestamp: Date.now(),
				};
				appendMessage(delivery);
				write({ type: "message_end", message: delivery });
				turn.push(delivery);
				const answer: AgentMessage = {
					role: "assistant",
					content: [{ type: "text", text: "Lane race fixed and CI timing split." }],
					timestamp: Date.now(),
					provider: model.provider,
					model: model.id,
					stopReason: "stop",
				};
				appendMessage(answer);
				write({ type: "message_end", message: answer });
				endTurn([...turn, answer]);
				steerWork = undefined;
			},
		};
	};
	/**
	 * `fixture blocking tool:<name> <json>`: a turn that calls a host tool and stands inside the call, as stock's agent
	 * does (a host tool call has no way to be cut by a steer). When the result arrives the turn reads the steers that
	 * were queued meanwhile, answers them and ends.
	 */
	let blockedTool: { id: string; settle: () => void } | undefined;
	const startBlockingTool = (user: AgentMessage, call: string) => {
		const space = call.indexOf(" ");
		const id = `blocking-tool-${Date.now()}`;
		write({
			type: "host_tool_call",
			id,
			toolCallId: "fixture-blocking-tool",
			toolName: space < 0 ? call : call.slice(0, space),
			arguments: space < 0 ? {} : (JSON.parse(call.slice(space + 1)) as Record<string, unknown>),
		});
		blockedTool = {
			id,
			settle: () => {
				blockedTool = undefined;
				const turn: AgentMessage[] = [user];
				const steers = lanes.steering.splice(0);
				emitQueue();
				for (const text of steers) {
					const message: AgentMessage = {
						role: "user",
						content: [{ type: "text", text }],
						steering: true,
						timestamp: Date.now(),
					};
					appendMessage(message);
					write({ type: "message_start", message });
					write({ type: "message_end", message });
					turn.push(message);
				}
				const answer: AgentMessage = {
					role: "assistant",
					content: [
						{
							type: "text",
							text:
								steers.length > 0
									? `Read the steer after the tool returned: ${steers.length}`
									: "No steer was queued.",
						},
					],
					timestamp: Date.now(),
					provider: model.provider,
					model: model.id,
					stopReason: "stop",
				};
				appendMessage(answer);
				write({ type: "message_end", message: answer });
				endTurn([...turn, answer]);
			},
		};
	};
	/**
	 * `fixture desktop acting`: an eval run that wants the desktop slot (the bridge's `desktop_slot_acquire`), waiting
	 * for main's `desktop_slot.grant`. Once granted the run ends (a run that had to wait returns the stale notice) and
	 * the turn goes on holding the slot until `fixture desktop done` lets go (`desktop_slot_release`) or main revokes.
	 */
	const desktopRuns = new Map<string, (waited: boolean) => void>();
	let desktopHolding = false;
	let desktopRequests = 0;
	const startDesktopActing = () => {
		const id = `fixture-desktop-${sessionId}-${++desktopRequests}`;
		const args = { code: "const w = await computer.focusedWindow(); await w.press('shift')", language: "js" };
		const call: AgentMessage = {
			role: "assistant",
			content: [{ type: "toolCall", id, name: "eval", arguments: args }],
			timestamp: Date.now(),
			provider: model.provider,
			model: model.id,
			stopReason: "toolUse",
		};
		write({ type: "message_start", message: call });
		appendMessage(call);
		write({ type: "message_end", message: call });
		write({ type: "tool_execution_start", toolCallId: id, toolName: "eval", args });
		desktopRuns.set(id, waited => {
			desktopHolding = true;
			const content: AgentMessage["content"] = [
				{ type: "text", text: waited ? DESKTOP_SLOT_STALE_NOTICE : "acted" },
			];
			write({
				type: "tool_execution_end",
				toolCallId: id,
				toolName: "eval",
				result: { content },
				isError: false,
			});
			const result: AgentMessage = {
				role: "toolResult",
				toolCallId: id,
				toolName: "eval",
				content,
				isError: false,
				timestamp: Date.now(),
			};
			appendMessage(result);
			write({ type: "message_end", message: result });
		});
		pushBridgeEvent({ type: "desktop_slot_acquire", requestId: id, processId: process.pid });
	};
	const prompt = (message: string, respond: () => void, images: ImageContent[] = []) => {
		respond();
		isStreaming = true;
		// The new turn takes the queued input with it.
		if (lanes.steering.length + lanes.followUp.length) {
			lanes.steering = [];
			lanes.followUp = [];
			emitQueue();
		}
		const sentAt = Date.now();
		// As stock `#promptWithMessage`: the text, then the prompt's pictures.
		const user: AgentMessage = {
			role: "user",
			content: [{ type: "text", text: message }, ...images],
			timestamp: sentAt,
		};
		appendMessage(user);
		noteTitlePrompt(message);
		// A85 (resources/gui-bridge/prompt-origin.ts): an omp a host runs for a paired device journals that device per prompt.
		const named = pendingOrigins.findIndex(entry => entry.text === message);
		const from = named >= 0 ? pendingOrigins.splice(named, 1)[0] : promptOrigin;
		if (from) {
			const data = { deviceId: from.deviceId, name: from.name, timestamp: sentAt };
			append({ type: "custom", customType: PROMPT_ORIGIN_ENTRY, data }, sentAt);
		}
		write({ type: "agent_start" });
		write({ type: "token_rate", rate: 64 });
		write({ type: "message_end", message: user });
		if (message === "fixture crash") {
			// The omp dies under the turn it just started (an uncaught exception): Momo starts it again and continues the
			// turn, at most three times in five minutes (interrupted-work.md › A turn that does not go on by itself).
			setTimeout(() => process.exit(1), 300);
		} else if (message.startsWith("fixture quiet lookup ")) {
			const toolCallId = `lookup-${sentAt}`;
			const entries: AgentMessage[] = [
				{
					role: "assistant",
					stopReason: "toolUse",
					content: [{ type: "toolCall", name: "read", id: toolCallId, arguments: { path: "sample.txt" } }],
				},
				{
					role: "toolResult",
					toolName: "read",
					toolCallId,
					isError: false,
					content: [{ type: "text", text: "ok" }],
				},
				{ role: "assistant", stopReason: "stop", content: [{ type: "text", text: "NO_REPLY" }] },
			];
			for (const [index, entry] of entries.entries()) {
				entry.timestamp = sentAt + index + 1;
				appendMessage(entry);
				write({ type: "message_end", message: entry });
			}
			endTurn([user, ...entries]);
		} else if (message === "fixture work view") {
			startWorkView(user);
		} else if (message === "fixture steer work") {
			startSteerWork(user);
		} else if (message === "fixture flow" || README_SCENE) {
			startFlow(user);
		} else if (message === "fixture desktop acting") {
			startDesktopActing();
		} else if (message === "fixture desktop done") {
			// The holder's turn ends: the bridge let go itself, so main needs no revoke.
			if (desktopHolding)
				pushBridgeEvent({ type: "desktop_slot_release", reason: "turn_end", processId: process.pid });
			desktopHolding = false;
			endTurn([user]);
		} else if (message.startsWith("fixture blocking tool:")) {
			startBlockingTool(user, message.slice("fixture blocking tool:".length));
		} else if (message.startsWith("fixture detached child:")) {
			// What an agent's `nohup server &` leaves behind: a process that outlives this omp. Its pid goes to the named
			// file (e2e/session-processes.e2e.ts).
			const child = spawn(process.execPath, ["-e", "setInterval(() => {}, 1000)"], {
				detached: true,
				stdio: "ignore",
				windowsHide: true,
			});
			child.unref();
			fs.writeFileSync(message.slice("fixture detached child:".length), String(child.pid));
			endTurn([user]);
		} else if (message === "fixture write figure") {
			// A finished write of a mermaid file: the tool card's figure box.
			const args = { path: "docs/flow.mmd", content: "graph LR\n  Plan --> Build --> Ship\n" };
			const call: AgentMessage = {
				role: "assistant",
				timestamp: Date.now(),
				content: [{ type: "toolCall", id: "fixture-write-figure", name: "write", arguments: args }],
			};
			write({ type: "message_start", message: call });
			appendMessage(call);
			write({ type: "message_end", message: call });
			write({ type: "tool_execution_start", toolCallId: "fixture-write-figure", toolName: "write", args });
			const content = [{ type: "text" as const, text: "Wrote docs/flow.mmd" }];
			write({
				type: "tool_execution_end",
				toolCallId: "fixture-write-figure",
				toolName: "write",
				result: { content },
				isError: false,
			});
			const result: AgentMessage = {
				role: "toolResult",
				toolCallId: "fixture-write-figure",
				toolName: "write",
				content,
				timestamp: Date.now(),
			};
			appendMessage(result);
			endTurn([call, result]);
		} else if (message === "fixture reads") {
			const targets = ["https://example.com/leaderboard", "xd://lsp", "src/a.ts"];
			const answer: AgentMessage = {
				role: "assistant",
				timestamp: Date.now(),
				content: targets.map((path, index) => ({
					type: "toolCall",
					id: `fixture-read-${index}`,
					name: "read",
					arguments: { path },
				})),
			};
			// As stock and the bridge: the live message carries no read metadata, the transcript
			// does, and the bridge sends it beside the message's end.
			write({ type: "message_start", message: answer });
			appendMessage({
				...answer,
				content: targets.map((path, index) => ({
					type: "toolCall",
					id: `fixture-read-${index}`,
					name: "read",
					arguments: { path, __ompReadGroup: { path } },
				})),
			});
			write({ type: "message_end", message: answer });
			for (const [index, path] of targets.entries())
				write({ type: "read_group_metadata", toolCallId: `fixture-read-${index}`, target: { path } });
			const results: AgentMessage[] = [];
			for (const [index, path] of targets.entries()) {
				const toolCallId = `fixture-read-${index}`;
				write({ type: "tool_execution_start", toolCallId, toolName: "read", args: { path } });
				const content = [{ type: "text" as const, text: "fixture read output" }];
				write({ type: "tool_execution_end", toolCallId, toolName: "read", result: { content }, isError: false });
				const result: AgentMessage = {
					role: "toolResult",
					toolCallId,
					toolName: "read",
					content,
					timestamp: Date.now(),
				};
				appendMessage(result);
				results.push(result);
			}
			endTurn([answer, ...results]);
		} else if (message === "fixture media") {
			// The agent renders a clip with ffmpeg, reads it back and speaks a narration with
			// stock tts. Stock results name those files only by path (read's mediaPath, tts's
			// "Saved … to"). The reply embeds media and documents alongside ordinary links.
			const out = nodePath.join(process.cwd(), "out");
			fs.mkdirSync(out, { recursive: true });
			for (const name of ["clip.webm", "tone.mp3"])
				fs.copyFileSync(nodePath.join(E2E_DIR, "media", name), nodePath.join(out, name));
			// 40 MB: an MP4 followed by a top-level `free` box, valid and seekable, over the old blob cap.
			const longClip = fs.readFileSync(nodePath.join(E2E_DIR, "media", "clip.mp4"));
			const padding = 40 * 1024 * 1024;
			const free = Buffer.alloc(8);
			free.writeUInt32BE(padding + 8, 0);
			free.write("free", 4, "latin1");
			fs.writeFileSync(nodePath.join(out, "long.mp4"), Buffer.concat([longClip, free, Buffer.alloc(padding)]));
			const png = fs.readFileSync(nodePath.join(E2E_DIR, "../resources/icon.png"));
			fs.writeFileSync(nodePath.join(out, "frame.png"), png);
			fs.writeFileSync(
				nodePath.join(out, "chart.svg"),
				'<svg xmlns="http://www.w3.org/2000/svg" width="160" height="100"><rect width="160" height="100" fill="#5b5bd6"/><circle cx="80" cy="50" r="30" fill="#fff"/></svg>',
			);
			fs.writeFileSync(nodePath.join(out, "report.pdf"), tinyPdf());
			fs.writeFileSync(
				nodePath.join(out, "page.html"),
				'<!doctype html><html><body><h1>Fixture page</h1><script>document.body.dataset.ran = "yes"</script><img src="https://example.com/beacon.png" alt=""></body></html>',
			);
			fs.writeFileSync(
				nodePath.join(out, "bundle.zip"),
				Buffer.from("PK\u0005\u0006".padEnd(22, "\u0000"), "latin1"),
			);
			const mediaAgent = "MediaMaker";
			recordedMessages.set(mediaAgent, [
				{
					role: "assistant",
					timestamp: Date.now(),
					content: [
						{ type: "toolCall", id: `${mediaAgent}-read`, name: "read", arguments: { path: "out/clip.webm" } },
					],
				},
				{
					role: "toolResult",
					toolCallId: `${mediaAgent}-read`,
					toolName: "read",
					content: [
						{ type: "text", text: "Video file [video/webm], contact sheet" },
						{ type: "image", data: png.toString("base64"), mimeType: "image/png" },
					],
					details: { mediaPath: nodePath.join(out, "clip.webm"), contentType: "video/webm" },
					isError: false,
					timestamp: Date.now(),
				},
				{
					role: "assistant",
					timestamp: Date.now(),
					content: [
						{
							type: "text",
							text: "Checked the clip. See [chart.svg](out/chart.svg).\n\n![](out/tone.mp3)",
						},
					],
				},
			]);
			const mediaSnapshot: SubagentSnapshot = {
				id: mediaAgent,
				index: 0,
				agent: "task",
				status: "completed",
				live: false,
				lastUpdate: Date.now(),
			};
			subagentRoster = [mediaSnapshot];
			write({
				type: "subagent_lifecycle",
				payload: { ...mediaSnapshot, agentSource: "bundled", status: "started" },
			});
			write({
				type: "subagent_lifecycle",
				payload: { ...mediaSnapshot, agentSource: "bundled", status: "completed" },
			});
			const steps = [
				{
					id: "fixture-media-bash",
					name: "bash",
					args: { command: "ffmpeg -f lavfi -i testsrc2=size=160x90 -t 1.5 out/clip.webm" },
					result: { content: [{ type: "text" as const, text: "" }], details: { exitCode: 0 } },
				},
				{
					id: "fixture-media-read",
					name: "read",
					args: { path: "out/clip.webm" },
					result: {
						content: [{ type: "text" as const, text: "Video file [video/webm], 1.5s, 160x90" }],
						details: { mediaPath: nodePath.join(out, "clip.webm"), contentType: "video/webm" },
					},
				},
				{
					id: "fixture-media-tts",
					name: "tts",
					args: { text: "Hello from the fixture", output_path: "out/tone.mp3" },
					result: {
						content: [
							{
								type: "text" as const,
								text: "Saved 6392 bytes to out/tone.mp3 (model=fixture/tts, voice=default, codec=mp3).",
							},
						],
						details: { bytes: 6392, voiceId: "default", codec: "mp3", backend: "openai-speech" },
					},
				},
				{
					id: "fixture-media-frame",
					name: "read",
					args: { path: "out/frame.png" },
					result: {
						content: [
							{ type: "text" as const, text: "Read image file [image/png]" },
							{ type: "image" as const, data: png.toString("base64"), mimeType: "image/png" },
						],
						details: { mediaPath: nodePath.join(out, "frame.png") },
					},
				},
			];
			const call: AgentMessage = {
				role: "assistant",
				timestamp: Date.now(),
				content: steps.map(step => ({ type: "toolCall", id: step.id, name: step.name, arguments: step.args })),
				provider: model.provider,
				model: model.id,
				stopReason: "toolUse",
			};
			write({ type: "message_start", message: call });
			appendMessage(call);
			write({ type: "message_end", message: call });
			const results: AgentMessage[] = steps.map(step => {
				write({ type: "tool_execution_start", toolCallId: step.id, toolName: step.name, args: step.args });
				write({
					type: "tool_execution_end",
					toolCallId: step.id,
					toolName: step.name,
					result: step.result,
					isError: false,
				});
				const result: AgentMessage = {
					role: "toolResult",
					toolCallId: step.id,
					toolName: step.name,
					...step.result,
					isError: false,
					timestamp: Date.now(),
				};
				appendMessage(result);
				write({ type: "message_end", message: result });
				return result;
			});
			const answer: AgentMessage = {
				role: "assistant",
				content: [
					{
						type: "text",
						text: [
							"Rendered [the clip](out/clip.webm). Frame `out/frame.png`. See [the chart](out/chart.svg).",
							"![](out/clip.webm) ![](out/tone.mp3) ![](out/long.mp4) ![](out/draft.mp4)",
							"![chart.svg](out/chart.svg) ![](out/report.pdf) ![](out/page.html) ![](out/bundle.zip)",
						].join("\n\n"),
					},
				],
				timestamp: Date.now(),
				provider: model.provider,
				model: model.id,
				stopReason: "stop",
			};
			appendMessage(answer);
			write({ type: "message_end", message: answer });
			endTurn([user, call, ...results, answer]);
		} else if (message === "fixture bot cards" || message === "fixture connector offer") {
			// A bot's chat cards (FC70, FC71, FC76): it offers a new bot, asks the parity bot something and adds an MCP
			// server that needs a sign-in; each call ends as stock's host tools answer them.
			const connector = message === "fixture connector offer";
			const steps = connector
				? [
						{
							id: "fixture-connector",
							name: "momo_bot",
							args: { action: "offer_connector", service: "slack" },
							text: "Showed your owner a Connect card for slack in this chat; they finish the setup on it. Do not ask them for a token.",
						},
					]
				: [
						{
							id: "fixture-bot-offer",
							name: "momo_bot",
							args: {
								action: "offer",
								name: "Release watch",
								text: "Watches the release branch and says what broke.",
							},
							text: "Offered the bot Release watch: the owner sees a card with Create bot in this chat.",
						},
						{
							id: "fixture-bot-ask",
							name: "momo_session_send",
							args: { session: "bot:Parity bot", message: "Which surfaces changed since yesterday?" },
							text: "Sent to the bot Parity bot's home chat.",
						},
						{
							id: "fixture-bot-tool",
							name: "momo_app",
							args: {
								action: "extensions.install_mcp",
								args: { name: "tracker", transport: "http", url: "https://mcp.example.test" },
							},
							text: 'Added the MCP server tracker. It needs a sign-in: run extensions.mcp_sign_in with name "tracker".',
						},
					];
			const call: AgentMessage = {
				role: "assistant",
				timestamp: Date.now(),
				content: steps.map(step => ({ type: "toolCall", id: step.id, name: step.name, arguments: step.args })),
				provider: model.provider,
				model: model.id,
				stopReason: "toolUse",
			};
			write({ type: "message_start", message: call });
			appendMessage(call);
			write({ type: "message_end", message: call });
			const results: AgentMessage[] = steps.map(step => {
				const result = { content: [{ type: "text" as const, text: step.text }] };
				write({ type: "tool_execution_start", toolCallId: step.id, toolName: step.name, args: step.args });
				write({ type: "tool_execution_end", toolCallId: step.id, toolName: step.name, result, isError: false });
				const entry: AgentMessage = {
					role: "toolResult",
					toolCallId: step.id,
					toolName: step.name,
					...result,
					isError: false,
					timestamp: Date.now(),
				};
				appendMessage(entry);
				write({ type: "message_end", message: entry });
				return entry;
			});
			const answer: AgentMessage = {
				role: "assistant",
				content: [
					{
						type: "text",
						text: connector ? "Offered Slack." : "Offered Release watch, asked Parity bot and added the tracker.",
					},
				],
				timestamp: Date.now(),
				provider: model.provider,
				model: model.id,
				stopReason: "stop",
			};
			appendMessage(answer);
			write({ type: "message_end", message: answer });
			endTurn([user, call, ...results, answer]);
		} else if (message === "fixture subagent screenshots") {
			// A subagent reads two PNGs back. Its transcript comes from its JSONL the way
			// stock serves it: image bytes persisted as `blob:sha256:` references. One
			// blob is in the store; the other was collected.
			const png = fs.readFileSync(nodePath.join(E2E_DIR, "../resources/icon.png")).toString("base64");
			const hash = createHash("sha256").update(Buffer.from(png, "base64")).digest("hex");
			imageBlobs.set(hash, png);
			const shots = [
				{ path: nodePath.join(process.cwd(), "screenshots", "home.png"), ref: `blob:sha256:${hash}` },
				{ path: nodePath.join(process.cwd(), "screenshots", "gone.png"), ref: `blob:sha256:${"0".repeat(64)}` },
			];
			const agentId = "ShotReader";
			const taskId = "fixture-shots-task";
			const now = Date.now();
			recordedMessages.set(
				agentId,
				shots.flatMap((shot, index): AgentMessage[] => [
					{
						role: "assistant",
						timestamp: now + index * 2,
						content: [
							{ type: "toolCall", id: `${agentId}-read-${index}`, name: "read", arguments: { path: shot.path } },
						],
					},
					{
						role: "toolResult",
						toolCallId: `${agentId}-read-${index}`,
						toolName: "read",
						content: [
							{ type: "text", text: "Read image file [image/png]" },
							{ type: "image", data: shot.ref, mimeType: "image/png" },
						],
						details: {
							fileSize: 1024,
							meta: { source: { type: "path", value: shot.path } },
							mediaPath: shot.path,
						},
						isError: false,
						timestamp: now + index * 2 + 1,
					},
				]),
			);
			const args = { tasks: [{ name: agentId, task: "Look at the screenshots" }] };
			const call: AgentMessage = {
				role: "assistant",
				timestamp: now,
				content: [{ type: "toolCall", id: taskId, name: "task", arguments: args }],
				provider: model.provider,
				model: model.id,
				stopReason: "toolUse",
			};
			write({ type: "message_start", message: call });
			appendMessage(call);
			write({ type: "message_end", message: call });
			write({ type: "tool_execution_start", toolCallId: taskId, toolName: "task", args });
			const agent: SubagentSnapshot = {
				id: agentId,
				index: 0,
				agent: "scout",
				status: "completed",
				live: false,
				parentToolCallId: taskId,
				lastUpdate: now,
			};
			subagentRoster = [agent];
			write({ type: "subagent_lifecycle", payload: { ...agent, agentSource: "bundled", status: "started" } });
			write({ type: "subagent_lifecycle", payload: { ...agent, agentSource: "bundled", status: "completed" } });
			const taskResult = {
				content: [{ type: "text" as const, text: "ShotReader looked at both screenshots." }],
				details: { results: [{ id: agentId, agent: "scout", output: "Both screenshots read.", exitCode: 0 }] },
			};
			write({
				type: "tool_execution_end",
				toolCallId: taskId,
				toolName: "task",
				result: taskResult,
				isError: false,
			});
			const result: AgentMessage = {
				role: "toolResult",
				toolCallId: taskId,
				toolName: "task",
				...taskResult,
				isError: false,
				timestamp: Date.now(),
			};
			appendMessage(result);
			write({ type: "message_end", message: result });
			const answer: AgentMessage = {
				role: "assistant",
				content: [{ type: "text", text: "Screenshots checked" }],
				timestamp: Date.now(),
				provider: model.provider,
				model: model.id,
				stopReason: "stop",
			};
			appendMessage(answer);
			write({ type: "message_end", message: answer });
			endTurn([user, call, result, answer]);
		} else if (message === "fixture markdown stream") {
			// Streams MARKDOWN_STREAM in small deltas, then holds the turn open
			// (`fixture:finish` ends it) so the live tail can be inspected.
			const answer: AgentMessage = { role: "assistant", content: [], timestamp: Date.now() };
			write({ type: "message_start", message: answer });
			let sent = 0;
			clearInterval(streamTimer);
			streamTick = undefined;
			streamTimer = setInterval(() => {
				const delta = MARKDOWN_STREAM.slice(sent, sent + 12);
				if (!delta) {
					clearInterval(streamTimer);
					return;
				}
				sent += delta.length;
				write({
					type: "message_update",
					message: answer,
					assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta, partial: answer },
				});
			}, 16);
		} else if (message === "fixture stream" || message === "fixture meter") {
			const answer: AgentMessage = { role: "assistant", content: [], timestamp: Date.now() };
			write({ type: "message_start", message: answer });
			streamChunks = 0;
			let streamed = "";
			streamTick = () => {
				streamChunks++;
				// The whole message so far rides every update, as stock's `messageUpdates: "full"` filter sends it.
				const delta = `Stream chunk ${streamChunks}.\n`;
				streamed += delta;
				answer.content = [
					message === "fixture meter"
						? { type: "thinking", thinking: streamed }
						: { type: "text", text: streamed },
				];
				write({
					type: "message_update",
					message: answer,
					assistantMessageEvent: {
						type: message === "fixture meter" ? "thinking_delta" : "text_delta",
						contentIndex: 0,
						delta,
						partial: answer,
					},
				});
			};
			clearInterval(streamTimer);
			streamTimer = setInterval(streamTick, 16);
		} else if (message === "fixture stream parts" || message === "fixture stream parts paused") {
			// Stock's stream shape for one reply: thinking, text, then a tool call, each update carrying the whole
			// message so far (`messageUpdates: "full"`). The turn stays open (`fixture:finish:parts` commits it) so a tab can
			// be read live; the `paused` prompt also holds the text after lines 10 and 20 (`fixture:parts:resume`).
			const blocks: Exclude<AgentMessage["content"], string | undefined> = [];
			const answer: AgentMessage = { role: "assistant", content: blocks, timestamp: Date.now() };
			streamedParts = answer;
			write({ type: "message_start", message: { ...answer, content: [] } });
			const send = (assistantMessageEvent: object) =>
				write({
					type: "message_update",
					message: answer,
					assistantMessageEvent: { ...assistantMessageEvent, partial: answer },
				});
			const steps: Array<() => void> = [];
			steps.push(() => {
				blocks.push({ type: "thinking", thinking: "" });
				send({ type: "thinking_start", contentIndex: 0 });
			});
			for (let line = 1; line <= 20; line++)
				steps.push(() => {
					const delta = `Reasoning step ${line}. `;
					const block = blocks[0];
					if (block?.type === "thinking") block.thinking += delta;
					send({ type: "thinking_delta", contentIndex: 0, delta });
				});
			steps.push(() => send({ type: "thinking_end", contentIndex: 0 }));
			steps.push(() => {
				blocks.push({ type: "text", text: "" });
				send({ type: "text_start", contentIndex: 1 });
			});
			const pauses: number[] = [];
			for (let line = 1; line <= 30; line++) {
				steps.push(() => {
					const delta = `Streamed answer line ${line}.\n`;
					const block = blocks[1];
					if (block?.type === "text") block.text += delta;
					send({ type: "text_delta", contentIndex: 1, delta });
				});
				if (line === 10 || line === 20) pauses.push(steps.length);
			}
			partsGates = message === "fixture stream parts paused" ? pauses : [];
			steps.push(() => send({ type: "text_end", contentIndex: 1 }));
			steps.push(() => {
				blocks.push({ type: "toolCall", id: "stream-parts-call", name: "bash", arguments: {} });
				send({ type: "toolcall_start", contentIndex: 2 });
			});
			steps.push(() => {
				const command = { command: "echo streamed-parts" };
				const block = blocks[2];
				if (block?.type === "toolCall") block.arguments = command;
				send({ type: "toolcall_delta", contentIndex: 2, delta: JSON.stringify(command) });
			});
			steps.push(() => send({ type: "toolcall_end", contentIndex: 2 }));
			let next = 0;
			clearInterval(streamTimer);
			streamTick = undefined;
			streamTimer = setInterval(() => {
				if (next === partsGates[0]) return;
				steps[next++]?.();
				if (next >= steps.length) clearInterval(streamTimer);
			}, 16);
		} else if (message.startsWith("fixture checkout:")) {
			void checkout.run(user, JSON.parse(message.slice("fixture checkout:".length)));
		} else if (
			message === "fixture turn recovered" ||
			message === "fixture turn recovered live" ||
			message === "fixture turn unfixed"
		) {
			// One turn whose work splits into two cards around a reply's narration (the owner's report, 6 Nov 2026: a
			// failure the agent went on to handle read as the work's end). `recovered`: card A's test run fails, the
			// narration, card B's rerun passes. `live`: card B's rerun stays running and the turn open. `unfixed`: card B
			// only hits a git pathspec error and a passing status, so card A's failed run is the turn's last test run.
			const turn: AgentMessage[] = [user];
			const failing = " FAIL  src/a.test.ts > adds\n      Tests  1 failed | 3 passed (4)";
			const call = (id: string, text: string, command: string, output: string, exitCode: number | null) => {
				const args = { command, intent: "Running the tests" };
				const reply: AgentMessage = {
					role: "assistant",
					content: [
						...(text ? [{ type: "text" as const, text }] : []),
						{ type: "toolCall", id, name: "bash", arguments: args },
					],
					timestamp: Date.now(),
					provider: model.provider,
					model: model.id,
					stopReason: "toolUse",
				};
				write({ type: "message_start", message: reply });
				appendMessage(reply);
				write({ type: "message_end", message: reply });
				turn.push(reply);
				write({ type: "tool_execution_start", toolCallId: id, toolName: "bash", args });
				if (exitCode === null) return;
				const content = [{ type: "text" as const, text: output }];
				const isError = exitCode !== 0;
				write({
					type: "tool_execution_end",
					toolCallId: id,
					toolName: "bash",
					result: { content, details: { exitCode } },
					isError,
				});
				const result: AgentMessage = {
					role: "toolResult",
					toolCallId: id,
					toolName: "bash",
					content,
					details: { exitCode },
					isError,
					timestamp: Date.now(),
				};
				appendMessage(result);
				write({ type: "message_end", message: result });
				turn.push(result);
			};
			const stamp = Date.now();
			const live = message === "fixture turn recovered live";
			const unfixed = message === "fixture turn unfixed";
			// A reply's narration stays under the card holding its own call: the calls after it start card B.
			const steps: (() => void)[] = [
				() => call(`turn-a-${stamp}`, "", "bunx vitest run", failing, 1),
				() =>
					call(
						`turn-a2-${stamp}`,
						unfixed
							? "Restoring the file first, then I'll look at the test."
							: "Fixed the assertion; rerunning the tests.",
						"git diff --stat",
						" src/a.ts | 2 +-",
						0,
					),
				unfixed
					? () =>
							call(
								`turn-b-${stamp}`,
								"",
								"git checkout -- src/missing.ts",
								"error: pathspec 'src/missing.ts' did not match any file(s) known to git",
								1,
							)
					: () => call(`turn-b-${stamp}`, "", "bunx vitest run", "      Tests  4 passed (4)", live ? null : 0),
				...(unfixed ? [() => call(`turn-c-${stamp}`, "", "git status --short", " M src/a.ts", 0)] : []),
			];
			const next = (index: number) => {
				const step = steps[index];
				if (step) {
					step();
					setTimeout(() => next(index + 1), 120);
					return;
				}
				if (live) return;
				const answer: AgentMessage = {
					role: "assistant",
					content: [{ type: "text", text: unfixed ? "One test still fails." : "The tests pass now." }],
					timestamp: Date.now(),
					provider: model.provider,
					model: model.id,
					stopReason: "stop",
				};
				appendMessage(answer);
				write({ type: "message_start", message: answer });
				write({ type: "message_end", message: answer });
				turn.push(answer);
				endTurn(turn);
			};
			next(0);
		} else if (
			message === "fixture narrated" ||
			message === "fixture narrated live" ||
			message === "fixture narrated then work" ||
			message === "fixture steered"
		) {
			// A call, then a reply that says a few lines to the person and calls a tool in the same message (stock's
			// text_delta stream, then message_end carrying both), then the final answer. `live` leaves the second call
			// running and the turn open: the moment the text used to fold into the work card. `then work` holds that reply
			// after its text until `fixture:narrated:resume`, then ends it, follows it with a reply that only calls a tool,
			// and leaves the turn open in the next model call, silent: the owner saw the text twice there after coming back
			// to the tab (6 Nov 2026). `steered`: the loop takes the person's steer in between the two calls (stock's
			// `steering` user message) and the second reply answers it only in a narration thinking block (10 Nov 2026).
			const turn: AgentMessage[] = [user];
			const live = message === "fixture narrated live";
			const thenWork = message === "fixture narrated then work";
			const steered = message === "fixture steered";
			const call = (
				id: string,
				text: string,
				args: Record<string, unknown>,
				done: boolean,
				hold = false,
				said = "",
			) => {
				const shell: AgentMessage = { role: "assistant", content: [], timestamp: Date.now() };
				write({ type: "message_start", message: shell });
				const thought = said ? streamNarration(shell, said) : [];
				for (const delta of text.match(/.{1,24}/g) ?? [])
					write({
						type: "message_update",
						message: shell,
						assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta, partial: shell },
					});
				const finish = () => {
					const reply: AgentMessage = {
						role: "assistant",
						content: [
							...thought,
							...(text ? [{ type: "text" as const, text }] : []),
							{ type: "toolCall", id, name: "bash", arguments: args },
						],
						timestamp: shell.timestamp,
						provider: model.provider,
						model: model.id,
						stopReason: "toolUse",
					};
					appendMessage(reply);
					write({ type: "message_end", message: reply });
					turn.push(reply);
					write({ type: "tool_execution_start", toolCallId: id, toolName: "bash", args });
					if (!done) return;
					const result: AgentMessage = {
						role: "toolResult",
						toolCallId: id,
						toolName: "bash",
						content: [{ type: "text", text: "ok" }],
						isError: false,
						timestamp: Date.now(),
					};
					write({
						type: "tool_execution_end",
						toolCallId: id,
						toolName: "bash",
						result: { content: result.content },
						isError: false,
					});
					appendMessage(result);
					write({ type: "message_end", message: result });
					turn.push(result);
				};
				if (hold) return finish;
				finish();
				return undefined;
			};
			const stamp = Date.now();
			call(`narrated-prep-${stamp}`, "", { command: "git status", intent: "Checking the tree" }, true);
			setTimeout(() => {
				const args = { command: "bun test", intent: "Running the tests" };
				if (thenWork) {
					const finish = call(`narrated-test-${stamp}`, NARRATION_TEXT, args, true, true);
					narratedResume = () => {
						finish?.();
						call(
							`narrated-after-${stamp}`,
							"",
							{ command: "git diff --stat", intent: "Reviewing the diff" },
							true,
						);
						write({ type: "message_start", message: { role: "assistant", content: [], timestamp: Date.now() } });
					};
					return;
				}
				if (steered) {
					const steer: AgentMessage = {
						role: "user",
						content: [{ type: "text", text: STEER_TEXT }],
						steering: true,
						timestamp: Date.now(),
					};
					appendMessage(steer);
					write({ type: "message_start", message: steer });
					write({ type: "message_end", message: steer });
					turn.push(steer);
				}
				call(
					`narrated-test-${stamp}`,
					steered ? "" : NARRATION_TEXT,
					args,
					!live,
					false,
					steered ? STEER_ANSWER : "",
				);
				if (live) return;
				setTimeout(() => {
					const answer: AgentMessage = {
						role: "assistant",
						content: [{ type: "text", text: steered ? "Steered run finished." : "Narrated run finished." }],
						timestamp: Date.now(),
						provider: model.provider,
						model: model.id,
						stopReason: "stop",
					};
					appendMessage(answer);
					write({ type: "message_start", message: answer });
					write({ type: "message_end", message: answer });
					turn.push(answer);
					endTurn(turn);
				}, 300);
			}, 300);
		} else if (message === "fixture ci note") {
			// A push and the CI lines the bridge's CI watch delivers between turns (customType `momo-ci`,
			// resources/gui-bridge/modes/ci-watch-contracts.ts): one run passed, one failed (parity `reply-ci-note`).
			const answer: AgentMessage = {
				role: "assistant",
				content: [{ type: "text", text: "Pushed main." }],
				timestamp: Date.now(),
				provider: model.provider,
				model: model.id,
				stopReason: "stop",
			};
			const ci = (sha: string, outcome: "success" | "failure", failed: string[]): AgentMessage => ({
				role: "custom",
				customType: "momo-ci",
				content: `CI ${outcome === "success" ? "passed" : "failed"} for o/r@${sha.slice(0, 7)} (main).`,
				display: true,
				details: {
					id: `ci-${sha}`,
					host: "github.com",
					repo: "o/r",
					branch: "main",
					sha,
					outcome,
					failed,
					url: "https://github.com/o/r/actions/runs/101",
				},
				timestamp: Date.now(),
			});
			const passed = ci("a1b2c3d4e5f60718293a4b5c6d7e8f9012345678", "success", []);
			const failed = ci("0f1e2d3c4b5a69788796a5b4c3d2e1f001234567", "failure", [
				"check (node 1/2)",
				"native (linux)",
			]);
			for (const entry of [answer, passed, failed]) {
				appendMessage(entry);
				write({ type: "message_end", message: entry });
			}
			endTurn([user, answer, passed, failed]);
		} else if (message === "fixture advisor note") {
			// A standalone advisor card (customType `advisor`, the shape stock files): prices that once drew as KaTeX, a
			// bare URL and one long unbroken formula, all of which must stay inside the card (parity `reply-advisor-note`).
			const note: AgentMessage = {
				role: "custom",
				customType: "advisor",
				content: "Advisor notes",
				display: true,
				details: {
					notes: [
						{
							note: "월 $149 결론을 정정하세요. 공식 https://aws.amazon.com/cloudfront/pricing/pay-as-you-go/ 에 'Always Free: 월 인터넷 전송 1TB, HTTP(S) 1천만 요청'이 있어 S3 1TB 보관 + $26/월이고, 무료분을 소진한 경우만 약 $149입니다. 한 줄 수식 $ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ$ 도 카드 안에 머뭅니다.",
							severity: "concern",
						},
					],
				},
				timestamp: Date.now(),
			};
			const answer: AgentMessage = {
				role: "assistant",
				content: [{ type: "text", text: "Advisor note delivered." }],
				timestamp: Date.now(),
				provider: model.provider,
				model: model.id,
				stopReason: "stop",
			};
			for (const entry of [note, answer]) {
				appendMessage(entry);
				write({ type: "message_end", message: entry });
			}
			endTurn([user, note, answer]);
		} else if (message === "fixture schedule card") {
			// An agent's `momo_schedule` create of a webhook routine, answered with the core's webhook line (parity
			// `reply-schedule-card`: the transcript's schedule card shows the path, never the key).
			const id = `schedule-card-${Date.now()}`;
			const name = "momo_schedule";
			const args = {
				action: "create",
				name: "Deploy hook",
				prompt: "Deploy what the call names",
				on: { source: "webhook" },
			};
			const call: AgentMessage = {
				role: "assistant",
				content: [{ type: "toolCall", id, name, arguments: args }],
				timestamp: Date.now(),
				provider: model.provider,
				model: model.id,
				stopReason: "toolUse",
			};
			appendMessage(call);
			write({ type: "message_start", message: call });
			write({ type: "message_end", message: call });
			write({ type: "tool_execution_start", toolCallId: id, toolName: name, args });
			setTimeout(() => {
				const content = [
					{
						type: "text" as const,
						text: 'Scheduled “[agent] Deploy hook” on a webhook call in this folder on this computer; id parity-hook; waits for its event. Webhook: POST /hooks/parity-hook on that computer\'s Momo web server (on while Mobile web is on: http://127.0.0.1:<its port> there, or its Mobile web link from the tailnet) with the header "Authorization: Bearer parity-key-0123456789abcdef"; the request body is passed to the run.',
					},
				];
				const result: AgentMessage = {
					role: "toolResult",
					toolCallId: id,
					toolName: name,
					content,
					details: {},
					isError: false,
					timestamp: Date.now(),
				};
				write({
					type: "tool_execution_end",
					toolCallId: id,
					toolName: name,
					result: { content, details: {} },
					isError: false,
				});
				appendMessage(result);
				write({ type: "message_end", message: result });
				const answer: AgentMessage = {
					role: "assistant",
					content: [{ type: "text", text: "Webhook routine saved." }],
					timestamp: Date.now(),
					provider: model.provider,
					model: model.id,
					stopReason: "stop",
				};
				appendMessage(answer);
				write({ type: "message_start", message: answer });
				write({ type: "message_end", message: answer });
				endTurn([user, call, result, answer]);
			}, 250);
		} else if (message === "fixture agent-desktop") {
			// agent-desktop's MCP tools as stock hands them to the transcript: `mcp__agent_desktop_desktop_<command>`
			// calls whose text block is the JSON envelope (again as `details.structuredContent`, image bytes left out).
			const turn: AgentMessage[] = [user];
			const stamp = Date.now();
			const ok = (command: string, data: Record<string, unknown>) => ({ version: "2.6", ok: true, command, data });
			const png = fs.readFileSync(nodePath.join(E2E_DIR, "../resources/icon.png")).toString("base64");
			const calls: { name: string; args: Record<string, unknown>; envelope: object; image?: string }[] = [
				{
					name: "mcp__agent_desktop_desktop_snapshot",
					args: { app: "TextEdit", interactive_only: true },
					envelope: ok("snapshot", {
						app: "TextEdit",
						snapshot_id: "s1",
						ref_count: 5,
						tree: {
							role: "window",
							name: "Untitled",
							children: [
								{ role: "menubar", children: [{ role: "menuitem", name: "File", ref_id: "@s1:e2" }] },
								{ role: "textarea", name: "Body", ref_id: "@s1:e5", available_actions: ["SetValue"] },
							],
						},
					}),
				},
				{
					name: "mcp__agent_desktop_desktop_type",
					args: { ref_id: "@s1:e5", text: "hello from agent-desktop" },
					envelope: ok("type", { disposition: { delivery: "delivered_verified", retry: "unsafe" } }),
				},
				{
					name: "mcp__agent_desktop_desktop_screenshot",
					args: { app: "TextEdit" },
					envelope: ok("screenshot", { app: "TextEdit" }),
					image: png,
				},
			];
			const run = (index: number) => {
				const item = calls[index];
				if (!item) {
					// It carries every segment of the usage row under a reply (src/renderer/components/chat/UsageRow.tsx):
					// the parity sheet's `reply-usage`.
					const answer: AgentMessage = {
						role: "assistant",
						content: [{ type: "text", text: "agent-desktop run finished." }],
						timestamp: Date.now(),
						provider: "anthropic",
						model: "claude-sonnet-4-5",
						stopReason: "stop",
						usage: {
							input: 204,
							output: 565,
							cacheRead: 155_200,
							cacheWrite: 0,
							totalTokens: 155_969,
							cost: { input: 0.001, output: 0.008, cacheRead: 0.035, cacheWrite: 0, total: 0.044 },
						},
						duration: 6_500,
						ttft: 6_400,
					};
					appendMessage(answer);
					write({ type: "message_start", message: answer });
					write({ type: "message_end", message: answer });
					turn.push(answer);
					endTurn(turn);
					return;
				}
				const id = `agent-desktop-${stamp}-${index}`;
				const reply: AgentMessage = {
					role: "assistant",
					content: [{ type: "toolCall", id, name: item.name, arguments: item.args }],
					timestamp: Date.now(),
					provider: model.provider,
					model: model.id,
					stopReason: "toolUse",
				};
				appendMessage(reply);
				write({ type: "message_start", message: reply });
				write({ type: "message_end", message: reply });
				turn.push(reply);
				write({ type: "tool_execution_start", toolCallId: id, toolName: item.name, args: item.args });
				setTimeout(() => {
					const content = [
						{ type: "text" as const, text: JSON.stringify(item.envelope) },
						...(item.image ? [{ type: "image" as const, data: item.image, mimeType: "image/png" }] : []),
					];
					const details = { structuredContent: item.envelope };
					const result: AgentMessage = {
						role: "toolResult",
						toolCallId: id,
						toolName: item.name,
						content,
						details,
						isError: false,
						timestamp: Date.now(),
					};
					write({
						type: "tool_execution_end",
						toolCallId: id,
						toolName: item.name,
						result: { content, details },
						isError: false,
					});
					appendMessage(result);
					write({ type: "message_end", message: result });
					turn.push(result);
					setTimeout(() => run(index + 1), 250);
				}, 250);
			};
			run(0);
		} else if (message === "fixture a2ui show") {
			// A display-only A2UI surface (no Button) as the bridge's `a2ui` tool answers it: a card with a heading, a bar
			// chart bound to the data model and a caption (parity `reply-a2ui`, docs/design/a2ui.md).
			const id = `a2ui-${Date.now()}`;
			const catalogId = "https://github.com/seuput-inc/momo/a2ui/v1";
			const args = {
				messages: [
					{ version: "1.0", createSurface: { surfaceId: "weekly", catalogId } },
					{
						version: "1.0",
						updateComponents: {
							surfaceId: "weekly",
							components: [
								{ id: "root", component: "Card", child: "col" },
								{ id: "col", component: "Column", children: ["title", "chart", "note"] },
								{ id: "title", component: "Text", text: "## Weekly sessions" },
								{
									id: "chart",
									component: "Chart",
									kind: "bar",
									labels: ["Mon", "Tue", "Wed", "Thu", "Fri"],
									series: [{ label: "Sessions", values: { "@path": "/sessions" } }],
									description: "Sessions per weekday, Monday to Friday",
								},
								{ id: "note", component: "Text", text: "Busiest on Wednesday.", variant: "caption" },
							],
						},
					},
					{ version: "1.0", updateDataModel: { surfaceId: "weekly", value: { sessions: [3, 5, 8, 4, 2] } } },
				],
			};
			const call: AgentMessage = {
				role: "assistant",
				content: [{ type: "toolCall", id, name: "a2ui", arguments: args }],
				timestamp: Date.now(),
				provider: model.provider,
				model: model.id,
				stopReason: "toolUse",
			};
			appendMessage(call);
			write({ type: "message_start", message: call });
			write({ type: "message_end", message: call });
			write({ type: "tool_execution_start", toolCallId: id, toolName: "a2ui", args });
			setTimeout(() => {
				const content = [{ type: "text" as const, text: "Shown to the person." }];
				const details = { shown: ["weekly"] };
				const result: AgentMessage = {
					role: "toolResult",
					toolCallId: id,
					toolName: "a2ui",
					content,
					details,
					isError: false,
					timestamp: Date.now(),
				};
				write({
					type: "tool_execution_end",
					toolCallId: id,
					toolName: "a2ui",
					result: { content, details },
					isError: false,
				});
				appendMessage(result);
				write({ type: "message_end", message: result });
				const answer: AgentMessage = {
					role: "assistant",
					content: [{ type: "text", text: "A2UI surface shown." }],
					timestamp: Date.now(),
					provider: model.provider,
					model: model.id,
					stopReason: "stop",
				};
				appendMessage(answer);
				write({ type: "message_start", message: answer });
				write({ type: "message_end", message: answer });
				endTurn([user, call, result, answer]);
			}, 250);
		} else if (message === "fixture a2ui form") {
			// An interactive A2UI surface as the bridge's `a2ui` tool waits on it (modes/a2ui.ts): the call, then stock's
			// blocking form with the marker html; the answer ends the call as the bridge ends it (`a2uiAnswer`). Ids of their
			// own each run, as stock's are: the parity sheet asks it once from each view (`card-a2ui-form`).
			const id = `a2ui-${randomUUID()}`;
			// Surface ids are the session's own, as the bridge requires (a second `createSurface` of one id is refused).
			const surfaceId = `contact-${id.slice(5, 13)}`;
			const nameRequired = [
				{ condition: { "@call": "required", args: { value: { "@path": "/name" } } }, message: "Enter your name" },
			];
			const args = {
				messages: [
					{
						version: "1.0",
						createSurface: { surfaceId, catalogId: A2UI_CATALOG_ID, sendDataModel: true },
					},
					{
						version: "1.0",
						updateComponents: {
							surfaceId,
							components: [
								{ id: "root", component: "Card", child: "col" },
								{ id: "col", component: "Column", children: ["title", "name", "plan", "send"] },
								{ id: "title", component: "Text", text: "## Who should we contact?" },
								{
									id: "name",
									component: "TextField",
									label: "Name",
									value: { "@path": "/name" },
									"@checks": nameRequired,
								},
								{
									id: "plan",
									component: "ChoicePicker",
									label: "Plan",
									variant: "mutuallyExclusive",
									options: [
										{ label: "Free", value: "free" },
										{ label: "Pro", value: "pro" },
									],
									value: { "@path": "/plan" },
								},
								{ id: "sendLabel", component: "Text", text: "Send" },
								{
									id: "send",
									component: "Button",
									variant: "primary",
									child: "sendLabel",
									action: { event: { name: "submit", context: { name: { "@path": "/name" } } } },
									"@checks": nameRequired,
								},
							],
						},
					},
					{ version: "1.0", updateDataModel: { surfaceId, value: { name: "", plan: ["free"] } } },
				],
			};
			const call: AgentMessage = {
				role: "assistant",
				content: [{ type: "toolCall", id, name: "a2ui", arguments: args }],
				timestamp: Date.now(),
				provider: model.provider,
				model: model.id,
				stopReason: "toolUse",
			};
			appendMessage(call);
			write({ type: "message_start", message: call });
			write({ type: "message_end", message: call });
			write({ type: "tool_execution_start", toolCallId: id, toolName: "a2ui", args });
			const formId = `fixture-a2ui-form-${randomUUID()}`;
			a2uiForms.set(formId, response => {
				const data = response.data;
				// Stock's formDialog resolves undefined on a cancel; the bridge reads that as a dismissal.
				const { text, details } =
					response.cancelled === true || typeof data !== "object" || data === null
						? { text: "The person dismissed the surface without acting.", details: { dismissed: true } }
						: a2uiAnswer((data as Record<string, unknown>)[A2UI_ANSWER_FIELD]);
				const content = [{ type: "text" as const, text }];
				const result: AgentMessage = {
					role: "toolResult",
					toolCallId: id,
					toolName: "a2ui",
					content,
					details,
					isError: false,
					timestamp: Date.now(),
				};
				write({
					type: "tool_execution_end",
					toolCallId: id,
					toolName: "a2ui",
					result: { content, details },
					isError: false,
				});
				appendMessage(result);
				write({ type: "message_end", message: result });
				const answer: AgentMessage = {
					role: "assistant",
					content: [{ type: "text", text: "A2UI form answered." }],
					timestamp: Date.now(),
					provider: model.provider,
					model: model.id,
					stopReason: "stop",
				};
				appendMessage(answer);
				write({ type: "message_start", message: answer });
				write({ type: "message_end", message: answer });
				endTurn([user, call, result, answer]);
			});
			write({ type: "extension_ui_request", id: formId, method: "form", html: a2uiMarkerForm(id) });
		} else if (message === "fixture steps") {
			// A run of separate assistant messages, each thinking then calling a
			// tool, with gaps between them — the shape that used to mount a new
			// live work group per step.
			const turn: AgentMessage[] = [user];
			const step = (index: number) => {
				if (index === 4) {
					const answer: AgentMessage = {
						role: "assistant",
						content: [{ type: "text", text: "Steps finished" }],
						timestamp: Date.now(),
						provider: model.provider,
						model: model.id,
						stopReason: "stop",
					};
					appendMessage(answer);
					write({ type: "message_end", message: answer });
					turn.push(answer);
					endTurn(turn);
					return;
				}
				const id = `step-${Date.now()}-${index}`;
				const shell: AgentMessage = { role: "assistant", content: [], timestamp: Date.now() };
				write({ type: "message_start", message: shell });
				write({
					type: "message_update",
					message: shell,
					assistantMessageEvent: {
						type: "thinking_delta",
						contentIndex: 0,
						delta: `Planning step ${index + 1}`,
						partial: shell,
					},
				});
				setTimeout(() => {
					const args = { command: `echo step ${index + 1}` };
					write({ type: "tool_execution_start", toolCallId: id, toolName: "bash", args });
					const call: AgentMessage = {
						role: "assistant",
						content: [{ type: "toolCall", id, name: "bash", arguments: args }],
						timestamp: shell.timestamp,
						provider: model.provider,
						model: model.id,
						stopReason: "toolUse",
					};
					appendMessage(call);
					write({ type: "message_end", message: call });
					turn.push(call);
					setTimeout(() => {
						write({
							type: "tool_execution_end",
							toolCallId: id,
							toolName: "bash",
							result: { content: [{ type: "text", text: `step ${index + 1} done` }] },
							isError: false,
						});
						setTimeout(() => step(index + 1), 400);
					}, 400);
				}, 400);
			};
			step(0);
		} else if (message === "fixture edits" || message === "fixture panel edits") {
			// Commands with output lines alternating with file edits, whose diff
			// stats carry an `sr-only` label, so the live log fills well past its
			// window; the last command is left running and the turn never ends.
			const step = (index: number) => {
				const id = `edit-step-${Date.now()}-${index}`;
				const toolName = index % 2 === 1 ? "edit" : "bash";
				const args =
					toolName === "edit"
						? {
								path:
									message === "fixture panel edits" && index === 5
										? "local://review.md"
										: `src/module-${index}.ts`,
								edits: [{ old_text: "a", new_text: "b\nc" }],
							}
						: { command: `run step ${index + 1}` };
				const call: AgentMessage = {
					role: "assistant",
					content: [{ type: "toolCall", id, name: toolName, arguments: args }],
					timestamp: Date.now(),
					provider: model.provider,
					model: model.id,
					stopReason: "toolUse",
				};
				write({ type: "turn_start" });
				write({ type: "message_start", message: { role: "assistant", content: [], timestamp: call.timestamp } });
				appendMessage(call);
				write({ type: "message_end", message: call });
				write({ type: "tool_execution_start", toolCallId: id, toolName, args });
				const output = Array.from({ length: 8 }, (_, line) => `step ${index + 1} output ${line + 1}`).join("\n");
				if (index === 6) {
					write({
						type: "tool_execution_update",
						toolCallId: id,
						toolName,
						args,
						partialResult: { content: [{ type: "text", text: output }] },
					});
					return;
				}
				const content: AgentMessage["content"] = [{ type: "text", text: toolName === "edit" ? "edited" : output }];
				const result =
					toolName === "edit" ? { content, details: { diff: "@@ -1 +1,2 @@\n-a\n+b\n+c" } } : { content };
				setTimeout(() => {
					write({ type: "tool_execution_end", toolCallId: id, toolName, result, isError: false });
					const toolResult: AgentMessage = {
						role: "toolResult",
						toolCallId: id,
						toolName,
						content: result.content,
						isError: false,
						timestamp: Date.now(),
					};
					appendMessage(toolResult);
					write({ type: "message_end", message: toolResult });
					write({ type: "turn_end", message: call, toolResults: [toolResult] });
					setTimeout(() => step(index + 1), 80);
				}, 80);
			};
			step(0);
		} else if (message === "fixture approval") {
			write({
				type: "extension_ui_request",
				id: "approval",
				method: "select",
				title: `Allow tool: bash\n${"x".repeat(2200)}\ncritical final argument`,
				options: ["Approve", "Deny"],
			});
		} else if (message === "fixture approval session") {
			// Stock `requestApproval` over RPC for a prompt the approval mode raised (tools/approval.ts).
			write({
				type: "extension_ui_request",
				id: "approval-session",
				method: "select",
				title: "Allow tool: bash\nls -la",
				options: ["Approve", "Approve bash for this session", "Deny"],
			});
		} else if (message.includes("fixture:bot-form")) {
			const id = `bot-form-${++botFormSeq}`;
			botForms.add(id);
			write({ type: "extension_ui_request", id, method: "form", html: BOT_FORM_HTML });
		} else if (message === "fixture ask") {
			write({
				type: "extension_ui_request",
				id: "fixture-ask",
				method: "ask",
				questions: [
					{
						id: "env",
						header: "Target",
						question: "Where should this deploy?",
						options: [
							{ label: "Staging", description: "Safe environment for checks" },
							{ label: "Production", description: "Every user sees it" },
						],
						recommended: 0,
					},
					{
						id: "checks",
						header: "Checks",
						question: "Which checks should run first?",
						multi: true,
						options: [{ label: "Unit tests" }, { label: "E2E" }, { label: "Lint" }],
					},
					{
						id: "notify",
						header: "Notify",
						question: "Tell the team when it lands?",
						options: [{ label: "Yes" }, { label: "No" }],
					},
				],
			});
		} else if (message === "fixture ask pictures") {
			// An `ask` form with three drafts as the bridge's ask form puts it on the card (resources/gui-bridge/ask-form.ts):
			// the form's paragraph and pictures as Markdown above the question, local pictures by absolute path.
			const shots = nodePath.join(process.cwd(), "shots");
			fs.mkdirSync(shots, { recursive: true });
			const drafts = {
				"draft-a.png": nodePath.join(E2E_DIR, "../native/memory/docs/web-projects-home.png"),
				"draft-b.png": nodePath.join(E2E_DIR, "../native/memory/docs/web-project-view.png"),
				"draft-c.png": nodePath.join(E2E_DIR, "../resources/brand/social-preview.png"),
			};
			for (const [name, from] of Object.entries(drafts)) fs.copyFileSync(from, nodePath.join(shots, name));
			// Escaped as the bridge escapes a destination (a Windows path's backslashes).
			const shot = (name: string) => nodePath.join(shots, name).replace(/[\\<>]/g, "\\$&");
			// An id of its own, as stock gives every dialog (`Snowflake.next`, rpc-mode.ts `requestRpcDialog`). The parity
			// sheet asks this three times in one session, once from each view, and under one id a view's close of the
			// question before (its own answer still on its way, or "answered elsewhere") closed this one too: the card
			// never showed there, and the host refused that view's later answers as already given.
			write({
				type: "extension_ui_request",
				id: `fixture-ask-pictures-${randomUUID()}`,
				method: "ask",
				questions: [
					{
						id: "field-0",
						header: "Home screen",
						question: "Which draft should ship?",
						options: [{ label: "A" }, { label: "B" }, { label: "C" }],
						recommended: 0,
						context: [
							"Three drafts of the home screen\\:",
							"",
							`![A\\: projects list](<${shot("draft-a.png")}>)`,
							`![B\\: one project open](<${shot("draft-b.png")}>)`,
							`![C\\: social card](<${shot("draft-c.png")}>)`,
						].join("\n"),
					},
				],
			});
		} else if (message === "fixture long ask") {
			// One question with many described options: taller than a 2×2 pane.
			write({
				type: "extension_ui_request",
				id: "fixture-long-ask",
				method: "ask",
				questions: [
					{
						id: "region",
						header: "Region",
						question: "Which region should host the release?",
						multi: true,
						options: Array.from({ length: 12 }, (_, i) => ({
							label: `Region ${i + 1}`,
							description: `Datacenter option ${i + 1} with its own latency and cost profile`,
						})),
					},
				],
			});
		} else if (message === "fixture transcript") {
			const answer: AgentMessage = {
				role: "assistant",
				content: [
					{ type: "thinking", thinking: "변경 범위를 확인하고 읽기 흐름을 정리해요." },
					{
						type: "text",
						text: '## 변경 사항\n\n본문과 `inlineCode`를 차분하게 읽을 수 있어요. [문서 보기](https://example.com/docs)\n\n- 첫 번째 항목\n- 긴 파일 경로도 확인해요: `src/components/transcript/very-long-component-name.tsx`\n\n> 중요한 맥락을 따로 표시해요.\n\n| 항목 | 상태 |\n| --- | --- |\n| 타입 검사 | 완료 |\n| 접근성 | 확인 중 |\n\n```typescript\nconst greeting = "안녕하세요";\nconsole.log(greeting);\n```\n\n다음 단계는 검토한 내용을 적용하는 거예요.',
					},
				],
				timestamp: Date.now(),
				stopReason: "error",
				errorMessage: "503 Service unavailable: fixture provider temporarily unavailable",
			};
			appendMessage(answer);
			write({ type: "message_end", message: answer });
			endTurn([user, answer]);
		} else if (
			message === "fixture network error" ||
			message === "fixture dns error" ||
			message === "fixture refused"
		) {
			// The connection dropped mid-turn: stock auto-retry has given up. `dns error` is stock's wording for a failed
			// lookup (pi-ai network-cause.ts) and `refused` a sign-in refresh whose connection was refused; main probes
			// both before it decides (MOMO_TEST_UNREACHABLE).
			networkFailed = true;
			const answer: AgentMessage = {
				role: "assistant",
				content: [],
				timestamp: Date.now(),
				provider: model.provider,
				model: model.id,
				stopReason: "error",
				errorMessage:
					message === "fixture dns error"
						? "Couldn't reach api.fixture.invalid (getaddrinfo ENOTFOUND). Check the URL, your network, or proxy."
						: message === "fixture refused"
							? "OAuth token refresh failed for provider fixture: fixture request to https://api.fixture.invalid/v1/oauth/token failed: ECONNREFUSED: Unable to connect. Is the computer able to access the url?"
							: "fetch failed: other side closed",
			};
			appendMessage(answer);
			write({ type: "message_end", message: answer });
			endTurn([user, answer]);
		} else if (message === "fixture socket drop" || message === "fixture socket drop recovered") {
			// Bun's own words when the provider's socket closes mid-response (Wi-Fi rejoining). Stock classes it
			// transient and runs its auto-retry saga in stock's order (agent-session.ts agent_end routing,
			// turn-recovery.ts `handleRetryableError`): the failed attempt's `message_end`, `auto_retry_start`, the
			// backoff, a non-terminal `agent_end` and the continued `agent_start`; once the budget is spent
			// `auto_retry_end` failed and the terminal `agent_end`. The prompt stays in flight (`isStreaming`) all along.
			// Every attempt fails the same way while the network is gone; `/retry` afterwards answers like
			// `fixture network error`.
			// `recovered`: the first retry gets through, but its answer starts only after `MOMO_TEST_SOCKET_ANSWER_MS`
			// (25 Oct 2026: 55 s to the first byte). Stock closes the saga once that answer settled with output
			// (turn-recovery.ts `onAssistantSettledSuccessfully`): its `message_end`, `auto_retry_end` success, then the
			// terminal `agent_end`.
			const recovers = message === "fixture socket drop recovered";
			if (!recovers) networkFailed = true;
			const maxAttempts = 3;
			const delayMs = Number(fixtureEnv.MOMO_TEST_SOCKET_RETRY_MS ?? 1500);
			const answerMs = Number(fixtureEnv.MOMO_TEST_SOCKET_ANSWER_MS ?? 8000);
			const answer = (attempt: number, failed: AgentMessage) => {
				socketRetry = {
					attempt,
					failed,
					timer: setTimeout(() => {
						socketRetry = undefined;
						const reply: AgentMessage = {
							role: "assistant",
							content: [{ type: "text", text: "Answered after the dropped connection" }],
							timestamp: Date.now(),
							provider: model.provider,
							model: model.id,
							stopReason: "stop",
						};
						appendMessage(reply);
						write({ type: "message_start", message: reply });
						write({ type: "message_end", message: reply });
						write({ type: "auto_retry_end", success: true, attempt });
						endTurn([reply]);
					}, answerMs),
				};
			};
			const fail = (attempt: number) => {
				const failed: AgentMessage = {
					role: "assistant",
					content: [],
					timestamp: Date.now(),
					provider: model.provider,
					model: model.id,
					stopReason: "error",
					errorMessage: SOCKET_CLOSED,
				};
				appendMessage(failed);
				write({ type: "message_end", message: failed });
				if (attempt > maxAttempts) {
					write({ type: "auto_retry_end", success: false, attempt: maxAttempts, finalError: SOCKET_CLOSED });
					endTurn([failed]);
					return;
				}
				write({ type: "auto_retry_start", attempt, maxAttempts, delayMs, errorMessage: SOCKET_CLOSED });
				socketRetry = {
					attempt,
					failed,
					timer: setTimeout(() => {
						socketRetry = undefined;
						write({ type: "agent_end", messages: [failed], isTerminal: false });
						write({ type: "agent_start" });
						if (recovers) answer(attempt, failed);
						else fail(attempt + 1);
					}, delayMs),
				};
			};
			fail(1);
		} else if (message === "fixture usage limit" || message === "fixture rate limit") {
			// The provider's quota stops the turn; the limit resets a few seconds later. `rate limit` is the failed reply
			// stock leaves when the provider names a wait past `retry.maxDelayMs` and no fallback model fits (it ends the turn
			// at once, turn-recovery.ts `exceedsDelayCap`): the provider's body, then the wait its header named, which its
			// usage report holds for as long unless `MOMO_TEST_USAGE_RESET_MS` lifts it sooner.
			rateLimited = message === "fixture rate limit";
			usageLimitResetAt =
				Date.now() + Number(fixtureEnv.MOMO_TEST_USAGE_RESET_MS ?? (rateLimited ? RETRY_AFTER_MS : 90_000));
			const answer: AgentMessage = {
				role: "assistant",
				content: [],
				timestamp: Date.now(),
				provider: model.provider,
				model: model.id,
				stopReason: "error",
				errorMessage: rateLimited ? RATE_LIMIT_ERROR : "429 usage limit reached for this account",
			};
			appendMessage(answer);
			write({ type: "message_end", message: answer });
			endTurn([user, answer]);
		} else if (message === "fixture running with job" || message.includes("fixture:running-with-job")) {
			// The marker inside a message (an agent's, which arrives wrapped) starts the same turn.
			// A turn cut off with a background bash job started and never settled: stock journals the call and a
			// result whose `details.async` is still `running`; the turn itself keeps running (like "fixture running").
			const call: AgentMessage = {
				role: "assistant",
				content: [
					{
						type: "toolCall",
						id: "bg-call-1",
						name: "bash",
						arguments: { i: "Watch release CI", command: "gh run watch 42 --exit-status", async: true },
					},
				],
				timestamp: Date.now(),
				stopReason: "toolUse",
			};
			const backgrounded: AgentMessage = {
				role: "toolResult",
				toolCallId: "bg-call-1",
				toolName: "bash",
				content: [{ type: "text", text: "Backgrounded as job bg_1" }],
				details: { async: { state: "running", jobId: "bg_1", type: "bash" } },
				isError: false,
				timestamp: Date.now() + 1,
			};
			appendMessage(call);
			appendMessage(backgrounded);
		} else if (message === "fixture background subagent") {
			backgroundSubagent = true;
			// The turn spawns a subagent in the background and ends; stock's prompt_result says the session is not
			// settled (the subagent still works), so the tab's run, and its relaunch marker, stay until it reports.
			const call: AgentMessage = {
				role: "assistant",
				content: [
					{
						type: "toolCall",
						id: "spawn-call-1",
						name: "task",
						arguments: {
							i: "Delegating the release watch",
							tasks: [{ name: "Watcher", task: "Title: Watch the release build\n\nReport when it is green." }],
						},
					},
				],
				timestamp: Date.now(),
				stopReason: "toolUse",
			};
			const spawned: AgentMessage = {
				role: "toolResult",
				toolCallId: "spawn-call-1",
				toolName: "task",
				content: [{ type: "text", text: "Spawned agent `Watcher` (job `Watcher`)." }],
				details: { background: ["Watcher"] },
				isError: false,
				timestamp: Date.now() + 1,
			};
			const answer: AgentMessage = {
				role: "assistant",
				content: [{ type: "text", text: "Watcher is on the release build in the background." }],
				timestamp: Date.now() + 2,
				provider: model.provider,
				model: model.id,
				stopReason: "stop",
			};
			for (const entry of [call, spawned, answer]) {
				appendMessage(entry);
				write({ type: "message_end", message: entry });
			}
			endTurn([user, call, spawned, answer]);
			write({ type: "prompt_result", sessionSettled: false });
		} else if (message === "fixture later") {
			// A reply still streaming when a paired device loses its host, finished while the device is away
			// (`MOMO_TEST_LATER_MS`, default 3000).
			const answer: AgentMessage = {
				role: "assistant",
				content: [{ type: "text", text: "Working on it" }],
				timestamp: Date.now(),
				provider: model.provider,
				model: model.id,
			};
			write({ type: "message_start", message: answer });
			write({
				type: "message_update",
				message: answer,
				assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta: "Working on it", partial: answer },
			});
			setTimeout(
				() => {
					const done: AgentMessage = {
						...answer,
						content: [{ type: "text", text: "Finished while you were away" }],
						stopReason: "stop",
					};
					appendMessage(done);
					write({ type: "message_end", message: done });
					endTurn([user, done]);
				},
				Number(fixtureEnv.MOMO_TEST_LATER_MS ?? 3000),
			);
		} else if (message !== "fixture running") {
			if (message === "fixture todo behind") {
				// A list with two instructions steered in since its last change (resources/gui-bridge/todo-drift.ts): the
				// todo call 12 minutes ago, then the bridge's reading of it, pushed as the bridge pushes it (two are news,
				// no warning: RECEIVED_WARN).
				todoPhases = [
					{
						name: "Parser",
						tasks: [
							{ content: "Write the parser", status: "completed" },
							{ content: "Test the parser", status: "in_progress" },
							{ content: "Document the parser", status: "pending" },
						],
					},
				];
				const tool = { toolCallId: `todo-behind-${Date.now()}`, toolName: "todo" };
				write({ type: "tool_execution_start", ...tool, args: { op: "init" } });
				write({
					type: "tool_execution_end",
					...tool,
					result: {
						content: [{ type: "text", text: "todo updated" }],
						details: { op: "init", phases: todoPhases },
					},
					isError: false,
				});
				const minutesAgo = (minutes: number) => Date.now() - minutes * 60_000;
				todoDrift = {
					changedAt: minutesAgo(12),
					stale: null,
					received: [
						{ at: minutesAgo(9), text: "Also fix the README typo on line 3" },
						{ at: minutesAgo(4), text: "Then rename parse() to parseConfig() everywhere" },
					],
					receivedCount: 2,
				};
				const frame = `${JSON.stringify({ event: { type: "todo_drift", state: todoDrift } })}\n`;
				for (const socket of bridgeClients) socket.write(frame);
			}
			if (message === "fixture todo clear") {
				todoPhases = [];
				todoDrift = noDrift;
				const frame = `${JSON.stringify({ event: { type: "todo_drift", state: todoDrift } })}\n`;
				for (const socket of bridgeClients) socket.write(frame);
			}
			if (message === "fixture reply actions") {
				// Stock auto thinking names the effort it classified for this turn.
				thinking = { level: "high", configured: "auto" };
				write({ type: "thinking_level_changed", thinkingLevel: "high", configured: "auto", resolved: "high" });
			}
			// A first-run home chat's owner's first task: one small piece of it shown, then SOUL.md written (the rules'
			// order, bots-core.ts FIRST_RUN_RULES).
			const bot = latestBot(activeBranch())?.bot;
			if (bot?.firstRun) {
				const work: AgentMessage = {
					role: "assistant",
					content: [
						{
							type: "text",
							text: `One small piece of "${message}", done: I read it and listed the first step.\nSaved what I am for and how I work to SOUL.md; tell me to change it.`,
						},
					],
					timestamp: Date.now(),
					provider: model.provider,
					model: model.id,
					stopReason: "stop",
				};
				appendMessage(work);
				write({ type: "message_end", message: work });
				fs.appendFileSync(
					nodePath.join(bot.folder, "SOUL.md"),
					"\n## How I work\nI read what the owner names and report here.\n",
				);
				endTurn([user, work]);
				return;
			}
			const answer: AgentMessage = {
				role: "assistant",
				content: [
					{
						type: "text",
						text:
							message === "fixture reply images"
								? replyImages()
								: message === "fixture reply media"
									? replyMedia()
									: message === "fixture reply components"
										? REPLY_SHOWCASE
										: message === STRESS_PROMPT
											? stressReplyText()
											: message === "fixture math"
												? MATH_REPLY
												: message === "fixture image"
													? "Here is the chart:\n\n![chart](pixel.png)"
													: message === "fixture svg"
														? SVG_REPLY
														: message === "fixture figures"
															? FIGURES_REPLY
															: message === "fixture svg viewbox"
																? SVG_VIEWBOX_REPLY
																: message === "fixture markdown"
																	? MARKDOWN_REPLY
																	: message === "fixture paths"
																		? PATHS_REPLY
																		: message === "fixture reply actions"
																			? ACTIONS_REPLY
																			: message === "fixture documents"
																				? DOCUMENTS_REPLY
																				: message.startsWith("Parity turn ")
																					? `Answer to ${message}`
																					: `Local fixture reply${message.includes("fixture:result-ok") ? "\nResult: ok" : message.includes("fixture:result-problem") ? "\nResult: problem — tests failed" : ""}`,
					},
				],
				timestamp: Date.now(),
				provider: model.provider,
				model: model.id,
				stopReason: "stop",
			};
			appendMessage(answer);
			write({ type: "message_end", message: answer });
			endTurn([user, answer]);
		}
	};

	const handleCommand = (command: { type?: unknown; id?: unknown; [key: string]: unknown }) => {
		record(startFile ? { ...command, receivedModel: model.id, receivedAt: Date.now() } : command);
		const type = String(command.type);
		const text = (key: string) => (typeof command[key] === "string" ? command[key] : "");
		const ok = (data: unknown = {}) =>
			write({ type: "response", id: command.id, command: type, success: true, data });
		const fail = (error: string, code?: string) =>
			write({ type: "response", id: command.id, command: type, success: false, error, code });
		switch (type) {
			case "negotiate_protocol":
				if (command.protocolVersion !== 2) {
					fail(`Unsupported RPC protocol version: ${String(command.protocolVersion)}`);
					break;
				}
				ok({ protocolVersion: 2 });
				protocolVersion = 2;
				break;
			case "set_event_filter":
			case "set_ask_dialog":
				ok();
				break;
			case "set_host_tools":
				ok({
					toolNames: Array.isArray(command.tools)
						? command.tools.map(tool => (tool && typeof tool === "object" && "name" in tool ? tool.name : null))
						: [],
				});
				break;
			// Stock answers nothing to a host tool's result; the recorded frame is what tests read.
			case "host_tool_result":
				if (blockedTool && command.id === blockedTool.id) blockedTool.settle();
				autopilot.hostToolResult(command);
				break;
			case "set_subagent_subscription":
				subagentSubscription = text("level");
				ok();
				break;
			case "get_state":
				if (startHeld()) holdState(() => ok(state()));
				else ok(state());
				break;
			case "cycle_model":
				model.id = model.id === "local-fixture" ? "local-fixture-alt" : "local-fixture";
				ok({ model, thinkingLevel: "medium", isScoped: false });
				break;
			case "set_model": {
				if (startHeld("refuseModel")) {
					fail("Fixture refused the model");
					break;
				}
				const ended = standIn;
				standIn = null;
				if (ended) Object.assign(model, ended);
				Object.assign(
					model,
					catalogModels().find(entry => entry.id === text("modelId")) ?? { id: text("modelId") },
				);
				whenReleased("holdModel", () => ok(model));
				// Stock announces the switch away from a stand-in; every view of the tab reads its state again.
				if (ended) write({ type: "model_changed" });
				break;
			}
			// Switching to the sign-in account snapshots the current tab, even when it is brand new.
			case "get_messages": {
				if (startHeld("loseMessages")) break;
				const refuse = startHeld("refuseMessages");
				const exception = startHeld("throwMessages");
				whenReleased("holdMessages", () => {
					try {
						if (exception) throw new Error("Fixture conversation exception");
						if (refuse) fail("Fixture refused the conversation");
						else ok({ messages: messagesOf(activeBranch()) });
					} catch (error) {
						fail(String(error), "internal_error");
					}
				});
				break;
			}
			case "get_entries": {
				const leafId = activeLeafId;
				if (command.since === undefined) {
					ok({ entries, leafId });
					break;
				}
				const index = entries.findIndex(entry => entry.id === command.since);
				if (index === -1) fail(`Unknown entries cursor: ${text("since")}`, "unknown_since");
				else ok({ entries: entries.slice(index + 1), leafId });
				break;
			}
			// Stock's last assistant text (the Momo control tools read a session's result with it).
			case "get_last_assistant_text": {
				const reply = activeBranch()
					.filter(entry => entry.type === "message" && (entry.message as AgentMessage).role === "assistant")
					.at(-1)?.message as AgentMessage | undefined;
				const blocks = Array.isArray(reply?.content) ? reply.content : [];
				const textOf = blocks.map(block => (block.type === "text" ? block.text : "")).join("");
				ok({ text: textOf || null });
				break;
			}
			case "get_subagents":
				ok({ subagents: subagentRoster });
				break;
			case "get_subagent_messages": {
				const id = text("subagentId");
				const messages = recordedMessages.get(id) ?? [];
				ok({ messages, entries: [], fromByte: 0, nextByte: 0, reset: false });
				break;
			}
			case "get_available_models":
				ok({ models: catalogModels() });
				break;
			case "get_available_thinking_levels":
				ok({ levels: ["off", "low", "medium", "high"] });
				break;
			case "get_login_providers":
				ok({
					providers: loginProvider
						? [{ id: "anthropic", name: "Anthropic", available: true, authenticated: anthropicSignedIn }]
						: [],
				});
				break;
			// Stock `get_logout_accounts` / one-account `logout` (the bridge's provider_accounts adds quotas).
			case "get_logout_accounts":
				ok({ accounts: command.providerId === "anthropic" ? anthropicAccounts : [] });
				break;
			case "logout":
				anthropicAccounts = anthropicAccounts.filter(account => account.credentialId !== command.credentialId);
				if (anthropicAccounts.length === 0) anthropicSignedIn = false;
				ok({ providerId: text("providerId") });
				break;
			// Stock 18.10 (rpc-mode.ts `login` over Anthropic's callback-server flow,
			// probed): open_url with the loopback launch page (fire-and-forget), the
			// "waiting" progress notice, then a blocking `input` for the pasted code
			// or redirect URL. Stock races that paste against its callback server and
			// never closes it (no `cancel` frame): a callback ends the login while the
			// paste stays pending, and an empty answer only makes it ask again.
			case "login": {
				// An API-key provider of the long tail (stock's DeepSeek-style flow): the
				// key page as open_url without a callback server, then the pasted key.
				const keyProvider = MODELS_PAGE_PROVIDERS.find(row => row.id === command.providerId);
				if (modelsData && keyProvider) {
					const urlId = `fixture-key-url-${Date.now()}`;
					const inputId = `fixture-key-input-${Date.now()}`;
					write({
						type: "extension_ui_request",
						id: urlId,
						method: "open_url",
						url: `https://${keyProvider.id}.example/api_keys`,
						instructions: `Create or copy your API key from the ${keyProvider.name} dashboard`,
					});
					write({
						type: "extension_ui_request",
						id: inputId,
						method: "input",
						title: `Paste your ${keyProvider.name} API key`,
						placeholder: "sk-...",
						timeout: 600_000,
					});
					pendingLogin = {
						urlId,
						inputId,
						finish: value => {
							pendingLogin = undefined;
							if (value?.trim()) {
								apiKeyProviders.add(keyProvider.id);
								ok({ providerId: keyProvider.id });
							} else fail("Login cancelled");
						},
					};
					break;
				}
				if (command.providerId !== "anthropic") {
					fail(`Unknown OAuth provider: ${text("providerId")}`);
					break;
				}
				const urlId = `fixture-login-url-${Date.now()}`;
				const loginState = "xyz";
				let inputId = "";
				const askForCode = () => {
					inputId = `fixture-login-input-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`;
					write({
						type: "extension_ui_request",
						id: inputId,
						method: "input",
						title: "Paste the authorization code (or full redirect URL):",
						timeout: 600_000,
					});
				};
				const signIn = () => {
					// With the seeded accounts, each further sign-in stores one more account, as stock does.
					if (modelsData) {
						const credentialId = nextCredentialId++;
						anthropicAccounts = [
							...anthropicAccounts.map(account => ({ ...account, active: false })),
							{
								credentialId,
								label: `added-${credentialId}@example.com`,
								detail: "Claude Pro",
								type: "oauth",
								active: true,
							},
						];
						accountQuota[credentialId] = {
							credentialId,
							state: "healthy",
							remainingFraction: 1,
							limits: [
								{
									id: "anthropic:5h",
									label: "Claude 5 Hour",
									usedFraction: 0,
									windowId: "5h",
									windowLabel: "5 Hour",
								},
								{
									id: "anthropic:7d",
									label: "Claude 7 Day",
									usedFraction: 0,
									windowId: "7d",
									windowLabel: "7 Day",
								},
							],
						};
					}
					anthropicSignedIn = true;
					if (loginMarker) fs.writeFileSync(loginMarker, "");
				};
				// Stock's callback server (callback-server.ts): `/launch` redirects to the
				// authorization URL, `/callback` with the flow's state signs in, and one
				// with `error` (the provider's Deny) fails the login at once.
				const settle = (outcome: { ok: true } | { ok: false; error: string }) => {
					if (pendingLogin?.urlId !== urlId) return;
					// The paste stock raced against the callback stays open; its late answer is ignored.
					leftoverLoginInputs.add(inputId);
					pendingLogin = undefined;
					callbackServer.stop();
					if (outcome.ok) {
						signIn();
						ok({ providerId: "anthropic" });
					} else fail(outcome.error);
				};
				const callbackServer = Bun.serve({
					hostname: "127.0.0.1",
					port: 0,
					fetch: (request): Response => {
						const url = new URL(request.url);
						record({ type: "login_callback", path: url.pathname, query: Object.fromEntries(url.searchParams) });
						if (url.pathname === "/launch") return Response.redirect(authUrl, 302);
						if (url.pathname !== "/callback") return new Response("Not Found", { status: 404 });
						if (url.searchParams.get("state") !== loginState) {
							return new Response("State mismatch", { status: 500 });
						}
						const error = url.searchParams.get("error");
						if (error) {
							settle({
								ok: false,
								error: `Authorization failed: ${url.searchParams.get("error_description") || error}`,
							});
							return new Response("Authorization failed", { status: 500 });
						}
						if (!url.searchParams.get("code")) return new Response("Missing authorization code", { status: 500 });
						settle({ ok: true });
						return new Response("Signed in. You can close this tab.", { status: 200 });
					},
				});
				const origin: string = `http://127.0.0.1:${callbackServer.port}`;
				const authUrl: string = `https://claude.ai/oauth/authorize?code=true&client_id=fixture&redirect_uri=${encodeURIComponent(`${origin}/callback`)}&state=${loginState}`;
				write({
					type: "extension_ui_request",
					id: urlId,
					method: "open_url",
					url: authUrl,
					launchUrl: `${origin}/launch`,
					instructions: "Complete the sign-in in your browser.",
				});
				write({
					type: "extension_ui_request",
					id: `fixture-login-wait-${Date.now()}`,
					method: "notify",
					message: "Waiting for browser authentication...",
					notifyType: "info",
				});
				askForCode();
				pendingLogin = {
					urlId,
					get inputId() {
						return inputId;
					},
					finish: value => {
						// Stock's manual-code loop: no code in the answer, ask again.
						if (!value?.trim()) {
							askForCode();
							return;
						}
						settle({ ok: true });
					},
				};
				break;
			}
			case "btw": {
				const now = Date.now();
				const btw = {
					id: `fixture-btw-${btwRecords.length + 1}`,
					leafId: null,
					question: text("question"),
					answer: "",
					status: "running",
					createdAt: now,
					updatedAt: now,
				};
				write({ type: "btw_record", record: btw });
				ok({ record: btw });
				const done = { ...btw, answer: "Local side answer", status: "complete", updatedAt: Date.now() };
				btwRecords.unshift(done);
				write({ type: "btw_delta", recordId: btw.id, delta: done.answer });
				write({ type: "btw_record", record: done });
				break;
			}
			case "btw_cancel":
				ok({ cancelled: false });
				break;
			case "get_btw_history":
				ok({ records: btwRecords });
				break;
			case "goal":
				{
					// An Autopilot run's goal (stock's continuation, ./autopilot.ts); any other goal is the fixture's board goal.
					const autopilotGoal = autopilot.goal(command);
					if (autopilotGoal !== undefined) {
						ok(autopilotGoal);
						break;
					}
				}
				if (command.op === "create" && typeof command.objective === "string") {
					boardGoal = { objective: command.objective, status: "active" };
					write({ type: "goal_updated", goal: boardGoal, state: { enabled: true, goal: boardGoal } });
				} else if (command.op === "drop") {
					boardGoal = undefined;
					write({ type: "goal_updated", goal: null, state: { enabled: false } });
				}
				ok(
					boardGoal
						? { goal: boardGoal, state: { enabled: true, mode: "goal", goal: boardGoal } }
						: { goal: null, state: null },
				);
				// Stock admits the goal's own turn right after answering (setImmediate, then waitForIdle).
				if (command.op === "create") setImmediate(startGoalTurn);
				break;
			case "get_available_commands":
				ok({
					commands: [
						"jobs",
						"share",
						"live",
						"btw",
						"settings",
						"stats",
						"theme",
						"benchmark",
						"import",
						"context",
						"debug",
						"tools",
						"models",
						"providers",
						"modes",
						"hotkeys",
						"retry",
					]
						.map(name => ({ name, source: "builtin", textModeExecutable: false, description: name }))
						.concat(
							[
								["review", "Review the working tree"],
								[
									"agent-reach",
									"Use for backend-specific social content, transcripts, feeds; not ordinary browsing or posting.\n\nSupports many platforms and returns structured results.\n\nAlways check the platform limits before a large pull, and keep the output compact so the transcript stays readable.",
								],
								[
									"cavecrew",
									"Delegate to subagents for code location, editing, or review to compress context.\n\nWhen to use: any task that spans several files.\n\nWhen not to use: a one-line fix you can make yourself.",
								],
								[
									"caveman",
									"Use for deliberately ultra-compressed or caveman-style requests; not for ordinary brevity needs.",
								],
								[
									"caveman-commit",
									"When writing commit messages, generating commits, invoking /commit, or staging changes.",
								],
								[
									"tdd",
									"Use for test-first implementation, red-green-refactor workflows, explicit TDD requirements.",
								],
							].map(([skill, description]) => ({
								name: `skill:${skill}`,
								source: "skill",
								textModeExecutable: false,
								description,
							})),
						),
				});
				break;
			case "get_session_stats":
				ok(stats);
				break;
			case "live_start":
				write({ type: "live_phase", phase: "connecting" });
				write({ type: "live_phase", phase: "listening" });
				ok({ voice: text("voice") || "marin" });
				break;
			case "live_mute":
				ok({ muted: command.muted ?? true });
				break;
			case "live_stop":
				write({ type: "live_end" });
				ok();
				break;
			case "extension_ui_response": {
				const a2uiForm = typeof command.id === "string" ? a2uiForms.get(command.id) : undefined;
				if (a2uiForm && typeof command.id === "string") {
					a2uiForms.delete(command.id);
					ok();
					a2uiForm(command);
					break;
				}
				if (autopilot.uiResponse(command)) {
					ok();
					break;
				}
				if (typeof command.id === "string" && agentCards.has(command.id)) {
					agentCards.get(command.id)?.({ approved: command.confirmed === true });
					agentCards.delete(command.id);
					ok();
					break;
				}
				// The sign-in's requests are not a turn's: no response frame, no agent_end.
				if (pendingLogin && command.id === pendingLogin.urlId) break;
				if (typeof command.id === "string" && leftoverLoginInputs.delete(command.id)) break;
				if (pendingLogin && command.id === pendingLogin.inputId) {
					pendingLogin.finish(command.cancelled === true ? undefined : text("value"));
					break;
				}
				// A question inside a flow run answers its ask call; the run goes on.
				if (flow?.answer(command)) {
					ok();
					break;
				}
				ok();
				// The `fixture:bot-form` run goes on with what the form's answer said.
				if (typeof command.id === "string" && botForms.delete(command.id) && command.cancelled !== true) {
					const answer: AgentMessage = {
						role: "assistant",
						content: [{ type: "text", text: `Form answered: ${JSON.stringify(command.data ?? null)}` }],
						timestamp: Date.now(),
						provider: model.provider,
						model: model.id,
						stopReason: "stop",
					};
					appendMessage(answer);
					write({ type: "message_end", message: answer });
					endTurn([answer]);
					break;
				}
				endTurn([]);
				break;
			}
			case "bash": {
				const line = text("command");
				if (line.startsWith("fixture:flow:")) {
					const error = flow
						? flow.op(JSON.parse(line.slice("fixture:flow:".length)) as Record<string, unknown>)
						: "Fixture has no flow running";
					if (error) fail(error);
					else ok();
					break;
				}
				// The agent calls a GUI host tool (`fixture:host-tool:<name> [<JSON arguments>]`); its
				// host_tool_result is recorded.
				if (line.startsWith("fixture:host-tool:")) {
					const call = line.slice("fixture:host-tool:".length);
					const space = call.indexOf(" ");
					write({
						type: "host_tool_call",
						id: `host-tool-${Date.now()}`,
						toolCallId: "fixture-host-tool",
						toolName: space < 0 ? call : call.slice(0, space),
						arguments: space < 0 ? {} : (JSON.parse(call.slice(space + 1)) as Record<string, unknown>),
					});
					ok();
					break;
				}
				if (line === "fixture:work-next") {
					advanceWork?.();
					ok();
					break;
				}
				if (line === "fixture:work-stream") {
					streamWork?.();
					ok();
					break;
				}
				// How many ticks `fixture:work-stream` and `fixture stream` have sent: a load audit's proof its
				// generator kept pace.
				if (line === "fixture:work-ticks") {
					ok({ ticks: workTicks + streamChunks });
					break;
				}
				if (line === "fixture:work-output") {
					appendWorkOutput?.();
					ok();
					break;
				}
				if (line === "fixture:steer-next" || line === "fixture:steer-answer" || line === "fixture:steer-finish") {
					if (!steerWork) {
						fail("Fixture has no steer work running");
						break;
					}
					if (line === "fixture:steer-next") steerWork.deliver();
					else if (line === "fixture:steer-answer") steerWork.answer();
					else steerWork.finish();
					ok();
					break;
				}
				if (line === "fixture:hold-history") {
					holdHistory = true;
					ok();
					break;
				}
				if (line === "fixture:release-history") {
					releaseHistory?.();
					releaseHistory = undefined;
					ok();
					break;
				}
				if (line === "fixture:long-session") {
					seedLongSession();
					ok({ totalMessages: 1500, leafId: activeLeafId });
					break;
				}
				if (line === "fixture:progress") {
					ok({ chunks: streamChunks });
					break;
				}
				// Hold the stream still (a tool running, the model thinking) so a
				// layout change can be observed without new text masking it.
				if (line === "fixture:pause") {
					clearInterval(streamTimer);
					ok();
					break;
				}
				if (line === "fixture:resume") {
					clearInterval(streamTimer);
					if (streamTick) streamTimer = setInterval(streamTick, 16);
					ok();
					break;
				}
				// Session title (stock's session_info_update): main carries it to the
				// tab's sidebar row, background tabs included.
				if (line.startsWith("fixture:title:")) {
					sessionTitle = line.slice("fixture:title:".length);
					persistSession();
					write({ type: "session_info_update", title: sessionTitle });
					ok();
					break;
				}
				// The bridge's `model_request` frames of the main loop's provider request (turn-stages.ts):
				// `fixture:model-request:sent:<provider>` leaves a request unanswered, `…:answered` answers it.
				if (line.startsWith("fixture:model-request:")) {
					const [phase, provider] = line.slice("fixture:model-request:".length).split(":");
					write({ type: "model_request", phase, ...(provider ? { provider } : {}) });
					ok();
					break;
				}
				// A blocking confirm mid-run; the answer ends the turn (extension_ui_response).
				if (line === "fixture:confirm") {
					write({
						type: "extension_ui_request",
						id: "fixture-confirm",
						method: "confirm",
						title: "Deploy to staging?",
						message: "The agent wants to run the staging deploy script.",
					});
					ok();
					break;
				}
				// omp withdraws that confirm unanswered (dialog timeout, abort).
				if (line === "fixture:confirm:cancel") {
					write({
						type: "extension_ui_request",
						id: `cancel-${Date.now()}`,
						method: "cancel",
						targetId: "fixture-confirm",
					});
					ok();
					break;
				}
				// Lets a `fixture stream parts paused` reply go on to its next pause, or to the end (the tab was switched away meanwhile).
				if (line === "fixture:parts:resume") {
					partsGates.shift();
					ok();
					break;
				}
				// Lets the held `fixture narrated then work` reply end and the run go on (the tab was switched away meanwhile).
				if (line === "fixture:narrated:resume") {
					const resume = narratedResume;
					narratedResume = undefined;
					resume?.();
					ok();
					break;
				}
				// Ends the `fixture stream parts` turn: its streamed reply is committed with its tool call, the tool runs, a last line follows.
				if (line === "fixture:finish:parts" && streamedParts) {
					const answer = streamedParts;
					streamedParts = undefined;
					const text = "streamed-parts";
					answer.provider = model.provider;
					answer.model = model.id;
					answer.stopReason = "toolUse";
					appendMessage(answer);
					write({ type: "message_end", message: answer });
					const args = { command: "echo streamed-parts" };
					write({ type: "tool_execution_start", toolCallId: "stream-parts-call", toolName: "bash", args });
					const content = [{ type: "text" as const, text }];
					write({
						type: "tool_execution_end",
						toolCallId: "stream-parts-call",
						toolName: "bash",
						result: { content, details: { exitCode: 0 } },
						isError: false,
					});
					const result: AgentMessage = {
						role: "toolResult",
						toolCallId: "stream-parts-call",
						toolName: "bash",
						content,
						isError: false,
						timestamp: Date.now(),
					};
					appendMessage(result);
					write({ type: "message_end", message: result });
					const last: AgentMessage = {
						role: "assistant",
						content: [{ type: "text", text: "Streamed parts finished" }],
						timestamp: Date.now(),
						provider: model.provider,
						model: model.id,
						stopReason: "stop",
					};
					appendMessage(last);
					write({ type: "message_start", message: { ...last, content: [] } });
					write({ type: "message_end", message: last });
					endTurn([answer, result, last]);
					ok();
					break;
				}
				// The running turn finishes normally; `:markdown`
				// ends it on MARKDOWN_REPLY, whose banner reads the opening prose (627bf30).
				if (line === "fixture:finish" || line === "fixture:finish:markdown") {
					const answer: AgentMessage = {
						role: "assistant",
						content: [
							{ type: "text", text: line === "fixture:finish" ? "Background run finished" : MARKDOWN_REPLY },
						],
						timestamp: Date.now(),
						provider: model.provider,
						model: model.id,
						stopReason: "stop",
					};
					appendMessage(answer);
					write({ type: "message_end", message: answer });
					endTurn([answer]);
					ok();
					// As stock's agent loop: the asides it had not read and the follow-ups queued behind the turn run once
					// it ends, in order.
					const followUps = [...lanes.steering.splice(0), ...lanes.followUp.splice(0)];
					if (followUps.length) emitQueue();
					for (const text of followUps) prompt(text, () => {});
					break;
				}
				// A goal set or dropped with no turn of its own (stock's `goal_updated`), for a surface that shows it.
				if (line === "fixture:goal:on" || line === "fixture:goal:off") {
					boardGoal = line === "fixture:goal:on" ? { objective: "Ship it", status: "active" } : undefined;
					write({
						type: "goal_updated",
						goal: boardGoal ?? null,
						state: boardGoal ? { enabled: true, goal: boardGoal } : { enabled: false },
					});
					ok();
					break;
				}
				// The `next-prompt` extension's suggestion widget; `clear` is its own
				// clear on input / agent_start.
				if (line.startsWith("fixture:next-prompt:")) {
					const suggestion = line.slice("fixture:next-prompt:".length);
					write({
						type: "extension_ui_request",
						id: `next-prompt-${Date.now()}`,
						method: "setWidget",
						widgetKey: "next-prompt",
						widgetLines: suggestion === "clear" ? undefined : [`\x1b[2m↹ Tab  ${suggestion}\x1b[22m`],
						widgetPlacement: "belowEditor",
					});
					ok();
					break;
				}
				// A subagent roster for the sidebar rows and the dock line; the live ones
				// announce their start the way stock does.
				if (line === "fixture:subagents") {
					const now = Date.now();
					subagentRoster = [
						{
							id: "sa-explore",
							index: 0,
							agent: "explore",
							description: "Map the settings code",
							status: "running",
							live: true,
							lastUpdate: now,
						},
						{
							id: "sa-review",
							index: 1,
							agent: "reviewer",
							description: "Review the sidebar diff",
							status: "completed",
							lastUpdate: now - 5000,
						},
						{
							id: "sa-nested",
							index: 2,
							agent: "task",
							description: "Read locale files",
							status: "running",
							live: true,
							parentSubagentId: "sa-explore",
							lastUpdate: now,
						},
					];
					for (const agent of subagentRoster) if (agent.live) writeLifecycle(agent, "started");
					ok();
					break;
				}
				// A full subagent transcript for the side panel's Subagent view (e2e/subagent-view.e2e.ts): thinking,
				// read/bash/edit calls, a long markdown reply with code and a wide table, and a bash still running.
				if (line === "fixture:subagents:transcript" || line === "fixture:subagents:append") {
					const agent = subagentRoster.find(entry => entry.id === "sa-explore");
					if (!agent) {
						fail("Fixture has no subagent sa-explore");
						break;
					}
					let tick = 0;
					const messages = recordedMessages.get(agent.id) ?? [];
					if (line === "fixture:subagents:transcript") {
						const t0 = Date.now() - 90_000;
						const stamp = () => t0 + 1000 * tick++;
						const call = (
							id: string,
							name: string,
							args: Record<string, unknown>,
							extra: AgentMessage["content"] = [],
						) => ({
							role: "assistant" as const,
							timestamp: stamp(),
							content: [...(extra as never[]), { type: "toolCall" as const, id, name, arguments: args }],
						});
						const result = (id: string, name: string, text: string, details?: Record<string, unknown>) => ({
							role: "toolResult" as const,
							toolCallId: id,
							toolName: name,
							content: [{ type: "text" as const, text }],
							...(details ? { details } : {}),
							isError: false,
							timestamp: stamp(),
						});
						const diff = [
							"@@ -12,4 +12,6 @@",
							" export function loadSettings(path: string) {",
							"-  return JSON.parse(readFileSync(path, 'utf8'));",
							"+  const raw = readFileSync(path, 'utf8');",
							"+  return normalizeSettings(JSON.parse(raw));",
							" }",
						].join("\n");
						const longReply = [
							"## Settings map",
							"",
							"The settings code lives in three layers. `loadSettings` reads the JSON file, `normalizeSettings` fills defaults, and the renderer store mirrors the result.",
							"",
							"```ts",
							"export function normalizeSettings(raw: Partial<Settings>, defaults: Settings = DEFAULT_SETTINGS): Settings { return { ...defaults, ...raw, panel: { ...defaults.panel, ...raw.panel }, shortcuts: { ...defaults.shortcuts, ...raw.shortcuts } }; }",
							"```",
							"",
							"| File | Role | Owner | Last touched | Notes |",
							"| --- | --- | --- | --- | --- |",
							"| src/main/settings.ts | reads and writes the file | main | 2026-10-12 | atomic write, 0600 |",
							"| src/renderer/stores/settings.ts | zustand mirror | renderer | 2026-10-15 | one store per tab runtime |",
							"| resources/gui-bridge/settings.ts | stock config bridge | bridge | 2026-10-16 | feature-detects every hook |",
							"",
							"1. Every write goes through `main`, never the renderer.",
							"2. The store only mirrors; a change round-trips through `settings.set`.",
							"3. Defaults live in one place, so a new key needs one edit.",
							"",
							"Next I will run the settings tests to confirm the new normalizer keeps every existing key. "
								.repeat(6)
								.trim(),
						].join("\n");
						messages.push(
							{
								role: "user",
								timestamp: stamp(),
								content: [
									{
										type: "text",
										text: "Map the settings code: where settings are read, normalized and stored. Edit `loadSettings` to normalize on load and report what you found.",
									},
								],
							},
							call("se-read", "read", { path: "src/main/settings.ts" }, [
								{
									type: "thinking",
									thinking:
										"I should start from the reader. If `loadSettings` returns raw JSON the renderer may be seeing unnormalized values, so I will read it first and then look for its callers.",
								},
								{ type: "text", text: "I'll start by reading the settings loader." },
							]),
							result(
								"se-read",
								"read",
								"export function loadSettings(path: string) {\n  return JSON.parse(readFileSync(path, 'utf8'));\n}\n",
							),
							call("se-bash", "bash", {
								command: 'rg -n "loadSettings|normalizeSettings" src | head -20',
								intent: "Finding settings callers",
							}),
							result(
								"se-bash",
								"bash",
								"src/main/settings.ts:12:export function loadSettings(path: string) {\nsrc/main/index.ts:88:  const settings = loadSettings(settingsPath);\nsrc/main/ipc.ts:140:  ipcMain.handle('settings:get', () => loadSettings(settingsPath));",
								{ exitCode: 0 },
							),
							call("se-edit", "edit", {
								path: "src/main/settings.ts",
								edits: [
									{
										old_text: "  return JSON.parse(readFileSync(path, 'utf8'));",
										new_text:
											"  const raw = readFileSync(path, 'utf8');\n  return normalizeSettings(JSON.parse(raw));",
									},
								],
							}),
							result("se-edit", "edit", "Updated src/main/settings.ts", { diff }),
							{
								role: "assistant",
								timestamp: stamp(),
								content: [
									{
										type: "thinking",
										thinking:
											"The edit is in. Now I can summarize the three layers and then verify with the settings tests.",
									},
									{ type: "text", text: longReply },
								],
							},
							call("se-test", "bash", {
								command: "bun test src/main/settings.test.ts",
								intent: "Running the settings tests",
							}),
						);
						recordedMessages.set(agent.id, messages);
					} else {
						messages.push({
							role: "assistant",
							timestamp: Date.now(),
							content: [{ type: "text", text: `Tests are still running (update ${messages.length}).` }],
						});
					}
					agent.lastUpdate = Date.now();
					agent.progress = {
						id: agent.id,
						index: agent.index,
						agent: agent.agent,
						agentSource: "bundled",
						status: "running",
						task: "Map the settings code",
						lastIntent: "Running the settings tests",
						currentTool: "bash",
						currentToolIntent: "Running the settings tests",
						recentTools: [],
						recentOutput: [],
						toolCount: 3,
						requests: 4 + messages.length,
						tokens: 48_200 + messages.length * 40,
						contextTokens: 61_000,
						contextWindow: 200_000,
						cost: 0.21,
						durationMs: 92_000,
						resolvedModel: "anthropic/claude-sonnet-4-5",
					};
					write({
						type: "subagent_progress",
						payload: {
							index: agent.index,
							agent: agent.agent,
							agentSource: "bundled",
							task: "Map the settings code",
							progress: agent.progress,
						},
					});
					ok();
					break;
				}
				// One roster subagent finishes: its terminal lifecycle frame, then the roster agrees.
				if (line.startsWith("fixture:subagents:finish:")) {
					const id = line.slice("fixture:subagents:finish:".length);
					const agent = subagentRoster.find(entry => entry.id === id);
					if (!agent) {
						fail(`Fixture has no subagent ${id}`);
						break;
					}
					agent.status = "completed";
					agent.live = false;
					agent.lastUpdate = Date.now();
					writeLifecycle(agent, "completed");
					ok();
					break;
				}
				// `MOMO_TEST_BACKGROUND_JOB=1`: the subagent `fixture background subagent` spawned (a running `task` job in
				// `composer.jobs`) reports back: the job completes and stock's `session_settled` ends the run.
				if (line === "fixture:finish-background") {
					backgroundSubagent = false;
					write({ type: "session_settled" });
					ok();
					break;
				}
				// A user `!` bash that runs until stock's `abort_bash` stops it.
				if (line === "fixture:hold-bash") {
					heldBash = ok;
					break;
				}
				// Extension UI an rpc-ui host gets at once: status texts, a widget
				// under the editor, a window title, an error notice, an editor in
				// prompt style and two confirms queued behind it (the last one timed).
				if (line === "fixture:ext-ui") {
					const ui = (request: Record<string, unknown>) =>
						write({ type: "extension_ui_request", id: `ext-${Date.now()}-${Math.random()}`, ...request });
					ui({ method: "setStatus", statusKey: "b-tests", statusText: "\x1b[32m✓\x1b[39m 128 tests" });
					ui({ method: "setStatus", statusKey: "a-index", statusText: "Indexer ready" });
					ui({
						method: "setWidget",
						widgetKey: "review",
						widgetLines: ["2 files changed since the last review"],
						widgetPlacement: "belowEditor",
					});
					ui({ method: "setTitle", title: "Fixture extension title" });
					ui({ method: "notify", message: "Fixture index failed to refresh", notifyType: "error" });
					write({
						type: "extension_ui_request",
						id: "ext-editor",
						method: "editor",
						title: "Goal objective",
						promptStyle: true,
					});
					write({
						type: "extension_ui_request",
						id: "ext-confirm-1",
						method: "confirm",
						title: "Deploy to staging?",
						message: "The agent wants to run the staging deploy script.",
					});
					write({
						type: "extension_ui_request",
						id: "ext-confirm-2",
						method: "confirm",
						title: "Notify the team?",
						message: "",
						timeout: 600_000,
					});
					ok();
					break;
				}
				// The work board's showcase (`fixture:board`): a running turn with a few steps, agents on named models,
				// a todo list part done, a goal with a budget and a question waiting on the user.
				if (line.startsWith("fixture:usage-accounts:")) {
					const count = Number(line.slice("fixture:usage-accounts:".length));
					const now = Date.now();
					// The first `count` providers, in this order; a provider with two accounts has one last used later
					// (`lastUsedAt`), the one its entry must show.
					const providers = [
						["fixture", [["me@example.com (me…)", true, now - 60_000]]],
						[
							"anthropic",
							[
								["work@example.com", false, now - 3_600_000],
								["side@example.com", false, now - 120_000],
							],
						],
						[
							"openai-codex",
							[
								["codex@example.com", false, now - 300_000],
								["extra@example.com", false, now - 7_200_000],
							],
						],
						["kimi-code", [["kimi@example.com", false, now - 400_000]]],
						["zai", [["zai@example.com", false, now - 500_000]]],
					] as const;
					usageAccounts = providers.slice(0, count).flatMap(([provider, accounts], providerIndex) =>
						accounts.map(([account, active, lastUsedAt], accountIndex) => ({
							provider,
							fetchedAt: now,
							account,
							credentialId: providerIndex * 10 + accountIndex + 1,
							active,
							lastUsedAt,
							limits: [
								{
									id: `${provider}:5h`,
									label: "5 hour",
									windowId: "5h",
									usedFraction: 0.15 + providerIndex * 0.2,
									resetsAt: now + 3 * 3_600_000,
								},
								{
									id: `${provider}:7d`,
									label: "7 day",
									windowId: "7d",
									usedFraction: 0.39 + providerIndex * 0.2,
									resetsAt: now + 4 * 86_400_000,
								},
							],
						})),
					);
					ok();
					break;
				}
				if (line === "fixture:board" || line === "fixture:board-work") {
					const now = Date.now();
					if (line === "fixture:board") boardUsage = true;
					type Progress = NonNullable<SubagentSnapshot["progress"]>;
					const progress = (
						id: string,
						index: number,
						agent: string,
						patch: Pick<Progress, "tokens" | "durationMs"> & Partial<Progress>,
					): Progress => ({
						id,
						index,
						agent,
						agentSource: "bundled",
						status: "running",
						task: "",
						recentTools: [],
						recentOutput: [],
						toolCount: 14,
						requests: 6,
						cost: 0.12,
						...patch,
					});
					subagentRoster = [
						{
							id: "sa-explore",
							index: 0,
							agent: "explore",
							description: "Map the settings code",
							status: "running",
							live: true,
							lastUpdate: now,
							progress: progress("sa-explore", 0, "explore", {
								tokens: 48_200,
								durationMs: 95_000,
								currentTool: "read",
								currentToolIntent: "Reading SettingsPage.tsx",
								resolvedModel: "anthropic/claude-sonnet-4-5",
							}),
						},
						{
							id: "sa-review",
							index: 1,
							agent: "reviewer",
							description: "Review the sidebar diff",
							status: "running",
							live: true,
							lastUpdate: now,
							progress: progress("sa-review", 1, "reviewer", {
								tokens: 12_700,
								durationMs: 31_000,
								currentTool: "grep",
								currentToolIntent: "Searching for unused exports",
								resolvedModel: "openai/gpt-5",
							}),
						},
					];
					if (line === "fixture:board") {
						subagentRoster.push({
							id: "sa-docs",
							index: 2,
							agent: "task",
							description: "Draft the release notes",
							status: "parked",
							live: true,
							lastUpdate: now,
						});
					}
					for (const agent of subagentRoster) writeLifecycle(agent, "started");
					for (const agent of subagentRoster) {
						if (!agent.progress) continue;
						write({
							type: "subagent_progress",
							payload: {
								index: agent.index,
								agent: agent.agent,
								agentSource: "bundled",
								task: agent.description ?? "",
								progress: agent.progress,
							},
						});
					}
					if (line === "fixture:board-work") {
						// The active task is deliberately late in the stored order, behind finished and empty phases.
						todoPhases = [
							{
								name: "요구사항 조사",
								tasks: [
									{ content: "기존 동작 확인", status: "completed" },
									{ content: "색상 검토", status: "completed" },
									{ content: "레이블 정리", status: "completed" },
								],
							},
							{ name: "보류한 실험", tasks: [] },
							{
								name: "배포 준비",
								tasks: [
									{ content: "릴리스 노트 작성", status: "pending" },
									{ content: "변경 내역 정리", status: "pending" },
									{ content: "스크린샷 검토", status: "pending" },
								],
							},
							{
								name: "설정 점검",
								tasks: [
									{ content: "메뉴 구조 확인", status: "completed" },
									{ content: "도움말 문구 확인", status: "pending" },
									{ content: "설정 변경 확인", status: "in_progress" },
									{ content: "좁은 화면 확인", status: "blocked" },
									{ content: "도구 모음 재배치", status: "abandoned" },
									{ content: "아이콘 교체", status: "abandoned" },
								],
							},
						];
						const tool = { toolCallId: `work-plan-${now}`, toolName: "todo" };
						write({ type: "tool_execution_start", ...tool, args: { op: "init" } });
						write({
							type: "tool_execution_end",
							...tool,
							result: {
								content: [{ type: "text", text: "todo updated" }],
								details: { phases: todoPhases },
							},
							isError: false,
						});
						write({
							type: "tool_execution_start",
							toolCallId: `work-read-${now}`,
							toolName: "read",
							args: { path: "src/settings.ts", intent: "설정 파일 비교" },
						});
						ok();
						break;
					}
					boardGoal = {
						objective: "Ship the 1.4 release notes",
						status: "active",
						tokenBudget: 200_000,
						tokensUsed: 74_000,
						timeUsedSeconds: 540,
					};
					write({ type: "goal_updated", goal: boardGoal, state: { enabled: true, goal: boardGoal } });
					write({ type: "agent_start" });
					const steps = [
						{ name: "read", args: { path: "src/settings.ts" }, ms: 700 },
						{ name: "grep", args: { pattern: "workBoard", path: "src" }, ms: 1400 },
						{ name: "edit", args: { path: "src/settings.ts" }, ms: 2300 },
					];
					for (const [index, step] of steps.entries()) {
						const tool = { toolCallId: `board-${index}-${now}`, toolName: step.name };
						write({ type: "tool_execution_start", ...tool, args: step.args });
						setTimeout(() => {
							write({
								type: "tool_execution_end",
								...tool,
								result: { content: [{ type: "text", text: "ok" }], details: { path: step.args.path } },
								isError: false,
							});
						}, step.ms);
					}
					write({
						type: "tool_execution_start",
						toolCallId: `board-run-${now}`,
						toolName: "bash",
						args: { command: "bun run check:types" },
					});
					const tasks = [
						"Read the settings code",
						"Map the sidebar rows",
						"Draft the board layout",
						"Wire the pref",
						"Write the component tests",
						"Capture light and dark",
						"Update the docs",
					].map((content, index) => ({
						content,
						status: index < 3 ? "completed" : index === 3 ? "in_progress" : "pending",
					}));
					write({ type: "tool_execution_start", toolCallId: `board-todo-${now}`, toolName: "todo", args: {} });
					write({
						type: "tool_execution_end",
						toolCallId: `board-todo-${now}`,
						toolName: "todo",
						result: {
							content: [{ type: "text", text: "todo updated" }],
							details: { phases: [{ name: "Board", tasks }] },
						},
						isError: false,
					});
					write({
						type: "extension_ui_request",
						id: "board-confirm",
						method: "confirm",
						title: "Overwrite settings.ts?",
						message: "",
						timeout: 600_000,
					});
					ok();
					break;
				}
				// `fixture:select <n>`: an n-option question docked above the composer, held until answered.
				if (line.startsWith("fixture:select ")) {
					const count = Number(line.split(" ")[1]);
					write({
						type: "extension_ui_request",
						id: `fixture-select-${Date.now()}`,
						method: "select",
						title: `Which of these ${count} follow-ups should run first?`,
						options: Array.from({ length: count }, (_, index) => `Follow-up ${index + 1}`),
					});
					ok();
					break;
				}
				// A todo tool call settling mid-run: the workspace dock appears above
				// the composer and takes height from the transcript viewport. `fixture:todo <n>` lists n tasks
				// (default 6), the first half done and the next one in progress.
				if (line === "fixture:todo" || line.startsWith("fixture:todo ")) {
					const tool = { toolCallId: `todo-${Date.now()}`, toolName: "todo" };
					const count = Number(line.split(" ")[1] ?? 6);
					const doneCount = line === "fixture:todo" ? 0 : Math.floor(count / 2);
					const tasks = Array.from({ length: count }, (_, index) => ({
						content: `Fixture task ${index + 1}`,
						status: index < doneCount ? "completed" : index === doneCount ? "in_progress" : "pending",
					}));
					write({ type: "tool_execution_start", ...tool, args: {} });
					write({
						type: "tool_execution_end",
						...tool,
						result: {
							content: [{ type: "text", text: "todo updated" }],
							details: { phases: [{ name: "Fixture", tasks }] },
						},
						isError: false,
					});
					ok();
					break;
				}
				if (line === "fixture:large-tool") {
					const tool = { toolCallId: "large-tool", toolName: "bash" };
					write({ type: "tool_execution_start", ...tool, args: { command: "local audit fixture" } });
					write({
						type: "tool_execution_end",
						...tool,
						result: { content: [{ type: "text", text: "bounded output line\n".repeat(25000) }] },
						isError: false,
					});
					ok();
					break;
				}
				ok({ output: "", exitCode: 0, cancelled: false, truncated: false });
				break;
			}
			case "set_slow_mode":
				if (!slowModeSupported) {
					fail("Slow mode is unavailable for the current model.");
					break;
				}
				slowModeEnabled = command.enabled === true;
				ok({ enabled: slowModeEnabled });
				break;
			case "abort_bash":
				heldBash?.({ output: "held output\n", exitCode: undefined, cancelled: true, truncated: false });
				heldBash = undefined;
				ok();
				break;
			case "steer_subagent": {
				const target = subagentRoster.find(agent => agent.id === command.subagentId);
				if (target?.status !== "running") {
					fail(`Subagent not running: ${text("subagentId")}`);
					break;
				}
				ok();
				break;
			}
			case "steer":
			case "follow_up":
				// Stock (`AgentSession#scheduleQueuedMessageDrain`): a steer or follow-up that finds the session idle is
				// queued and drained at once, so it starts a turn. One that left a window as its turn ended (the window had
				// not heard `agent_end` yet) waited here forever, which stock never does (nightly 39513238308,
				// workbench-shortcuts; 39474605589, remote-resume).
				if (!isStreaming && !goalTurnRunning && text("message")) {
					prompt(text("message"), ok, Array.isArray(command.images) ? (command.images as ImageContent[]) : []);
					break;
				}
				// Stock's `queueChipText`: a picture-only message waits as "[Image]" (the lanes carry text only).
				lanes[type === "steer" ? "steering" : "followUp"].push(
					text("message") || (Array.isArray(command.images) && command.images.length > 0 ? "[Image]" : ""),
				);
				ok();
				emitQueue();
				break;
			case "remove_queued_message": {
				const lane = command.queue === "steering" ? lanes.steering : lanes.followUp;
				const index = lane.indexOf(text("message"));
				if (index !== -1) lane.splice(index, 1);
				ok({ removed: index !== -1 });
				emitQueue();
				break;
			}
			case "promote_queued_message": {
				// Stock: the first matching follow-up moves to the end of the steering lane.
				const index = lanes.followUp.indexOf(text("message"));
				if (index !== -1) lanes.steering.push(...lanes.followUp.splice(index, 1));
				ok({ promoted: index !== -1 });
				if (index !== -1) emitQueue();
				break;
			}
			case "abort_and_restore_queue": {
				// Stock (TUI Esc parity): withdraw the queued input first, then abort.
				const restored = {
					steering: lanes.steering.map(message => ({ text: message })),
					followUp: lanes.followUp.map(message => ({ text: message })),
				};
				const hadQueue = lanes.steering.length + lanes.followUp.length > 0;
				lanes.steering = [];
				lanes.followUp = [];
				if (hadQueue) emitQueue();
				clearInterval(streamTimer);
				ok(restored);
				if (!flow?.abort() && isStreaming) endTurn([]);
				break;
			}
			// Stock `getUserMessagesForBranching` / `branch`: the leaf moves to the
			// picked user message's parent and its text comes back for the editor.
			case "get_branch_messages":
				ok({
					messages: activeBranch()
						.filter(entry => entry.type === "message" && (entry.message as AgentMessage).role === "user")
						.map(entry => ({ entryId: entry.id, text: messageText(entry.message as AgentMessage, "") })),
				});
				break;
			case "branch": {
				const target = entries.find(entry => entry.id === command.entryId);
				const message = target?.type === "message" ? (target.message as AgentMessage) : undefined;
				if (!target || message?.role !== "user") {
					fail("Invalid entry ID for branching");
					break;
				}
				activeLeafId = target.parentId;
				persistSession();
				ok({ text: messageText(message, ""), cancelled: false });
				break;
			}
			// Stock `switch_session`: the journal becomes the stored session's.
			case "switch_session": {
				const sessionPath = text("sessionPath");
				if (!fs.existsSync(sessionPath)) {
					fail(`Session file not found: ${sessionPath}`);
					break;
				}
				// Stock refuses an RPC switch to a session recorded in another folder than the current session's
				// (`switchSession` without `onCwdChange`: SESSION_CWD_CHANGE_REJECTED → `{cancelled: true}`), and changes
				// nothing. Stock compares the two sessions' recorded folders, as written, not the process's real path.
				const recordedCwd = fs
					.readFileSync(sessionPath, "utf8")
					.split("\n")
					.map(line => {
						try {
							return JSON.parse(line) as { type?: string; cwd?: unknown };
						} catch {
							return null;
						}
					})
					.find(entry => entry?.type === "session")?.cwd;
				const currentCwd = (!fresh && resumed?.cwd) || process.cwd();
				if (typeof recordedCwd === "string" && nodePath.resolve(recordedCwd) !== nodePath.resolve(currentCwd)) {
					ok({ cancelled: true });
					break;
				}
				// The stored file becomes the live journal, as it was written.
				const header = loadJournal(sessionPath);
				resumed = { ...header, id: header.id ?? sessionId, file: sessionPath };
				fresh = undefined;
				sessionTitle = header.title ?? "";
				ok({ cancelled: false });
				break;
			}
			// Stock `new_session` (≥ 18.11): an empty session replaces the journal and its
			// header is on disk before the answer; the previous file stays where it was.
			case "new_session": {
				entries.length = 0;
				activeLeafId = null;
				sessionTitle = "";
				titleIsAuto = false;
				titleSource = undefined;
				autoBeside = "";
				const id = `fixture-new-${process.pid}-${++freshCount}`;
				const file = sessionFile ? nodePath.join(nodePath.dirname(sessionFile), journalName(id)) : undefined;
				fresh = { id, file, created: new Date().toISOString() };
				if (file) {
					fs.mkdirSync(nodePath.dirname(file), { recursive: true });
					const header = { type: "session", version: 3, id, timestamp: fresh.created, cwd: process.cwd() };
					fs.writeFileSync(file, `${JSON.stringify(header)}\n`);
				}
				ok({ cancelled: false });
				break;
			}
			// Stock's manual `/compact`: one compaction entry keeping the last message (context popover e2e).
			case "compact": {
				const compaction = {
					summary: "Compacted on request.",
					firstKeptEntryId: entries.at(-1)?.id,
					tokensBefore: 74_800,
				};
				append({ type: "compaction", ...compaction }, Date.now());
				ok(compaction);
				break;
			}
			// Stock `abortRetry`: the saga's backoff ends, "Retry cancelled", and the prompt it held returns.
			case "abort_retry":
				ok();
				cancelSocketRetry();
				break;
			case "abort":
				if (autopilot.abort(ok)) break;
				clearInterval(streamTimer);
				clearInterval(workStreamTimer);
				ok();
				if (cancelSocketRetry()) break;
				if (!flow?.abort()) endTurn([]);
				break;
			case "prompt":
				if (text("message") === "/retry" && autopilot.retry(data => ok(data))) break;
				if (text("message") === "/retry") {
					// Stock `/retry` (main's `retry` handler sends it): the failed turn runs again, here answering, or
					// refused again while the `fixture rate limit` account has not reset.
					const failed = usageLimitResetAt !== undefined || networkFailed;
					const afterNetwork = networkFailed;
					const refused = rateLimited && usageLimitResetAt !== undefined && usageLimitResetAt > Date.now();
					if (!refused) {
						usageLimitResetAt = undefined;
						rateLimited = false;
					}
					networkFailed = false;
					ok({ agentInvoked: failed });
					if (!failed) break;
					if (refused) {
						isStreaming = true;
						write({ type: "agent_start" });
						const again: AgentMessage = {
							role: "assistant",
							content: [],
							timestamp: Date.now(),
							provider: model.provider,
							model: model.id,
							stopReason: "error",
							errorMessage: RATE_LIMIT_ERROR,
						};
						appendMessage(again);
						write({ type: "message_end", message: again });
						endTurn([again]);
						break;
					}
					isStreaming = true;
					write({ type: "agent_start" });
					const answer: AgentMessage = {
						role: "assistant",
						content: [
							{
								type: "text",
								text: afterNetwork ? "Back online: the turn went on." : "Resumed after the usage limit reset.",
							},
						],
						timestamp: Date.now(),
						provider: model.provider,
						model: model.id,
						stopReason: "stop",
					};
					appendMessage(answer);
					write({ type: "message_end", message: answer });
					endTurn([answer]);
					break;
				}
				// Stock: a prompt sent while the agent runs joins the run as the `streamingBehavior` asks (a steer, or a
				// follow-up after it) instead of starting a turn; an extension command (a slash text) still runs at once.
				if (isStreaming && !text("message").startsWith("/") && typeof command.streamingBehavior === "string") {
					lanes[command.streamingBehavior === "steer" ? "steering" : "followUp"].push(text("message"));
					ok();
					emitQueue();
					break;
				}
				// Stock refuses a plain prompt while a turn runs (AgentBusyError). Elsewhere the fixture lets one start a turn.
				if (goalTurnRunning && !text("message").startsWith("/")) {
					fail(
						"Agent is already processing. Use steer() or followUp() to queue messages, or wait for completion.",
					);
					break;
				}
				if (!isStreaming) {
					personRun = typedNext !== undefined && typedNext === text("message").trim();
					typedNext = undefined;
				}
				if (autopilot.childPrompt(text("message"), ok)) break;
				prompt(text("message"), ok, Array.isArray(command.images) ? (command.images as ImageContent[]) : []);
				break;
			case "set_session_name": {
				// Stock RPC `set_session_name` is the person's own rename: the name stays theirs, and the bridge shows
				// the automatic title it went over beside it.
				const name = text("name");
				if (titleIsAuto && sessionTitle) autoBeside = sessionTitle;
				sessionTitle = name;
				titleIsAuto = false;
				titleSource = "user";
				if (autoTitleScript) append({ type: "title_change", title: name, source: "user" }, Date.now());
				else persistSession();
				if (autoBeside && autoBeside !== name)
					pushBridgeEvent({ type: "session_info_update", autoTitle: autoBeside, sessionId: state().sessionId });
				ok();
				break;
			}
			default:
				fail(`Fixture does not implement ${type}`);
		}
	};

	/** `MOMO_TEST_BOOT_DELAY_MS`: the real omp takes seconds to boot; the audits of what a window shows meanwhile set it. */
	const begin = () => {
		if (startHeld()) process.stderr.write("fixture: loading models (held by the test)\n");
		const delayMs = Number(fixtureEnv.MOMO_TEST_BOOT_DELAY_MS) || 0;
		if (delayMs > 0) setTimeout(startRpc, delayMs);
		else startRpc();
	};
	const startRpc = () => {
		write({
			type: "ready",
			protocolVersion: 1,
			supportedProtocolVersions: [1, 2],
			maxFrameBytes: MAX_FRAME_BYTES,
			maxReassembledFrameBytes: MAX_REASSEMBLED_BYTES,
		});
		if (fixtureEnv.MOMO_TEST_PREVIEW_START === "1") startDevServer();
		createInterface({ input: process.stdin })
			.on("line", line => handleCommand(JSON.parse(line)))
			// Like stock rpc mode: the host closing stdin ends the process (a running stream timer would not), and a
			// turn in flight is journaled aborted first.
			.on("close", () =>
				whenReleased("holdExit", () => {
					autopilot.hangUp();
					recordSessionExit();
					process.exit(0);
				}),
			);
	};

	// Like the real extension: inert unless loaded and handed an address, and listening before `ready`.
	const bridgeAddress = process.env.MOMO_BRIDGE;
	if (extension && bridgeAddress) {
		removeBridgeAddress(bridgeAddress);
		const server = net.createServer(socket => {
			bridgeClients.add(socket);
			emitNextPromptConfig();
			socket.setEncoding("utf8");
			let buffer = "";
			socket.on("data", (chunk: string) => {
				buffer += chunk;
				for (let newline = buffer.indexOf("\n"); newline !== -1; newline = buffer.indexOf("\n")) {
					const line = buffer.slice(0, newline).trim();
					buffer = buffer.slice(newline + 1);
					if (line) serveBridge(socket, line);
				}
			});
			socket.on("close", () => bridgeClients.delete(socket));
			socket.on("error", () => bridgeClients.delete(socket));
		});
		// The bridge must never be what keeps the process alive.
		server.unref();
		process.once("exit", () => removeBridgeAddress(bridgeAddress));
		server.listen(bridgeAddress, begin);
	} else begin();
}
