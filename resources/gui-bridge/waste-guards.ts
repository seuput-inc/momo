/**
 * Guards against measured wastes of agent sessions (rules and text: waste-guards-core.ts, `.momo/rules/waste-guards.md`).
 * A `bash` service start whose `ready.log` cannot match is refused before it runs (stock's public `tool_call` hook,
 * `block`). A poll (sleep then check, `gh run`, `pgrep`, `tail -f`, `read proc://`) and an `edit` the tool refused for
 * anchors or a tag the session never got each get one line, once per kind in this process, appended to the end of the
 * result through the public `tool_result` hook's `content` (stock lets a handler replace the result's content array,
 * a failed call's too; `details` and `isError` stay as they were). `wait` is re-registered (waste-guards-wait.ts) to
 * call stock's own `wait` again whenever its window ran out with the jobs still running, so it returns only with news.
 * A `bash` call that pushes or commits past the repository's git hooks (`--no-verify`) is
 * refused too: bypassing them is a person's call (AGENTS.md), and `probe/*` and `refs/archive/*` are the lawful ways.
 * On Windows the first `bash` of each project folder waits until this process holds its connection to stock's service
 * broker, so the first `wait` never makes it while a job runs. A `gh` the gh guard refused (gh-guard.ts) makes its call
 * an error with the refusal appended, and stock's `github` `run_watch` is refused below the quota floor.
 */
import { createHash } from "node:crypto";
import { existsSync, readFileSync, rmSync } from "node:fs";
import type { ExtensionAPI } from "@oh-my-pi/pi-coding-agent";
import type { ToolSession } from "@oh-my-pi/pi-coding-agent/tools";
import { realGh, refusedFile, wideRefusal } from "./gh-guard";
import { guard } from "./health";
import { SCRATCH_ENV } from "./modes/scratch-core";
import { record } from "./modes/shared";
import { redactSecretText } from "./redactor";
import { plainWords } from "./turn-scope";
import {
	createHints,
	NO_VERIFY_REASON,
	READY_LOG_REASON,
	readyLogCannotMatch,
	skipsGitHooks,
} from "./waste-guards-core";

/** One per omp process: the main agent and every subagent rebinding this module share it. */
const hints = createHints();

const LARGE_RESULT_BYTES = 16 * 1024;
const EXCERPT_BYTES = 1792;

// Only ordinary requests qualify. Leave selectors (including compound :raw and ranges), pagination
// and unfamiliar options to stock without trying to parse its selector grammar.
function plainRequest(input: Record<string, unknown>): boolean {
	for (const [key, value] of Object.entries(input)) {
		if (value != null && !["path", "pattern", "case", "gitignore"].includes(key)) return false;
	}
	const path = input.path;
	return path == null || (typeof path === "string" && !/:(?![/\\])/.test(path));
}

function alreadyShortened(details: unknown, text: string): boolean {
	const info = record(details);
	const meta = record(info.meta);
	if (
		info.raw ||
		info.summary ||
		info.truncated ||
		info.truncation ||
		info.linesTruncated ||
		info.fileLimitReached ||
		info.perFileLimitReached ||
		info.artifactId != null ||
		meta.artifactId != null ||
		meta.truncation ||
		meta.limits ||
		meta.minimized ||
		meta.artifactError
	)
		return true;
	// Composite reads and older results can carry only the recovery notice in their text.
	return (
		/^\[(?:Showing |Some lines truncated|Output truncated|raw output:|Full output was not saved|…\d+ln elided)/im.test(
			text,
		) ||
		/^\[\d+ (?:matches|results) limit reached/im.test(text) ||
		/^(?:Showing files \d+|More than \d+ matches.*grep keeps)/m.test(text) ||
		/\b(?:spill|artifact):\/\/|\blocal:\/\/\d+\.log\b|\bUse \S+ to continue\]/i.test(text)
	);
}

function excerpt(tool: string, input: Record<string, unknown>, details: unknown, text: string): string | undefined {
	if (tool !== "read" && tool !== "grep") return undefined;
	const bytes = Buffer.byteLength(text);
	if (bytes <= LARGE_RESULT_BYTES || !plainRequest(input) || alreadyShortened(details, text)) return undefined;

	let lines = text.endsWith("\n") ? 0 : 1;
	for (let i = text.indexOf("\n"); i !== -1; i = text.indexOf("\n", i + 1)) lines++;
	const hint =
		tool === "read"
			? "Read only the needed lines with path:N-M."
			: "Narrow path or pattern. Use skip=N to skip N files.";
	const notice = `[Momo excerpt of ${lines} line${lines === 1 ? "" : "s"}, ${bytes} bytes. ${hint}]`;
	// Stop after a whole LF-terminated row so UTF-8, CRLF and hashline anchors survive verbatim.
	// If even the first row is too long, only the notice fits.
	const budget = EXCERPT_BYTES - Buffer.byteLength(notice);
	const head = Buffer.from(text.slice(0, budget));
	return head.toString("utf8", 0, head.lastIndexOf("\n", budget - 1) + 1) + notice;
}

// plainWords rejects shell syntax, expansions and unmatched quotes. Count operands after
// option values so a pipeline cannot quietly read a file or direct results to one.
function readStage([tool, ...args]: string[], stdin: boolean): boolean {
	const files = (from: number) => (stdin ? args.length === from : args.slice(from).every(arg => !arg.startsWith("-")));
	switch (tool) {
		case "cat":
			return !stdin && args.every(arg => !arg.startsWith("-") || /^-[benstuvAET]+$/.test(arg));
		case "sed":
			return args[0] === "-n" && /^\d+(?:,\d+)?p$/.test(args[1]) && files(2);
		case "head":
		case "tail": {
			const n = args[0];
			if (n === "-n" || n === "-c") return /^[+-]?\d+$/.test(args[1]) && files(2);
			return files(/^-(?:[nc][+-]?|(?:-lines|-bytes)=)?\d+$/.test(n) ? 1 : 0);
		}
		case "nl":
			return args.every(arg => /^-b[atn]$/.test(arg) || (!stdin && !arg.startsWith("-")));
		case "grep":
		case "rg": {
			for (let i = 0; i < args.length; i++) {
				const arg = args[i];
				// Require options before the pattern. A later -e would turn it into a filename.
				if (arg === "--" || arg === "-e") return i + 1 < args.length && files(i + 2);
				if (/^-[ABCm]$/.test(arg)) {
					if (!/^\d+$/.test(args[++i])) return false;
				} else if (arg.startsWith("-")) {
					if (!stdin && tool === "grep" && /^-[irRn]+$/.test(arg)) continue;
					if (tool === "rg" && arg.includes("E")) return false; // rg -E takes an encoding
					if (!/^-(?:[inFvwcEoxhHsI]+|[ABCm]\d+)$/.test(arg)) return false;
				} else return files(i + 1);
			}
			return false;
		}
		default:
			return false;
	}
}

function stdinFilter(words: string[]): boolean {
	const [tool, ...args] = words;
	switch (tool) {
		case "sort":
			return args.every(arg => /^-(?:[bdfghinMruV]+|-unique|-reverse|-numeric-sort)$/.test(arg));
		case "uniq":
			return args.every(arg => /^-[cdiu]+$/.test(arg));
		case "wc":
			return args.every(arg => /^-[clmwL]+$/.test(arg));
		case "cut":
			for (let i = 0; i < args.length; i++) {
				const option = args[i];
				if (option === "-s") continue;
				if (!/^-[dbcf]/.test(option)) return false;
				const value = option.slice(2) || args[++i];
				if (!value || !(option[1] === "d" ? value.length === 1 : /^[\d,-]+$/.test(value))) return false;
			}
			return true;
		case "tr": {
			const flags = /^-[cds]+$/.test(args[0]) ? args[0] : "";
			const sets = args.slice(flags ? 1 : 0);
			return (
				sets.length === (flags.includes("d") || flags.includes("s") ? 1 : 2) && sets.every(s => !s.startsWith("-"))
			);
		}
		default:
			return readStage(words, true);
	}
}

function bashProducer(command: string): string | undefined {
	const parts = command.split("&&");
	if (parts.length > 2) return undefined;
	if (parts.length === 2) {
		const cd = plainWords(parts[0]);
		if (cd?.length !== 2 || cd[0] !== "cd" || !cd[1]) return undefined;
	}
	const [first, ...pipes] = parts[parts.length - 1].split("|");
	const words = plainWords(first);
	if (!words?.length || !pipes.every(stage => stdinFilter(plainWords(stage) ?? []))) return undefined;
	const [tool, ...args] = words;
	if (tool === "find") return args.some(arg => /^-(?:delete|exec|ok|fprint|fls)/.test(arg)) ? undefined : tool;
	if (tool === "ls") return tool;
	if (tool !== "git") return readStage(words, false) ? tool : undefined;
	const [op, ...flags] = args;
	if (op === "status" && !flags.some(arg => /^--v|^-(?!-).*v/.test(arg))) return op;
	if (op !== "log") return undefined;
	for (let i = 0; i < flags.length; i++) {
		const flag = flags[i];
		if (flag === "-n" || flag === "--max-count") {
			if (!/^\d+$/.test(flags[++i])) return undefined;
		} else if (
			!/^-(?:n?\d+|-max-count=\d+|-(?:oneline|all|no-merges|merges|first-parent|graph|abbrev-commit|no-decorate|decorate|reverse|no-color|no-patch|pretty=oneline))$/.test(
				flag,
			)
		)
			return undefined;
	}
	return op;
}

function protectedRow(raw: string, producer: string): boolean {
	// nl, grep -n and uniq -c may have prefixed a diagnostic or a conflict.
	const line = raw.trimStart().replace(/^(?:\d+[:\t ]+)+/, "");
	if (
		/^(?:(?:find|ls|git|rg|grep|head|tail|cat|nl|sed|cut|sort|uniq|wc|tr|kill|bash|sh):|CONFLICT\b|(?:u\s)?(?:DD|AU|UD|UA|DU|AA|UU)\s|unmerged\b|both (?:modified|added|deleted)\b|(?:added|deleted) by (?:us|them)\b|<<<<<<<|>>>>>>>)/i.test(
			line,
		) ||
		/\b(?:error|fatal|warn(?:ing)?|panic)\s*:|permission\s+denied|no\s+such\s+(?:file|process)|\bunmerged\s+paths\b|diff --git |@@ |⚠|✖|━━━/i.test(
			line,
		)
	)
		return true;
	// A commit subject can discuss warnings. Do not exempt indented or short hex-like diagnostics.
	if (producer === "log" && /^(?:commit )?[a-f0-9]{7,64} /.test(raw)) return false;
	if (!/error|warn|fail|panic|fatal|exception|traceback|assertion|stderr|deprecat|경고|오류|실패/i.test(line))
		return false;
	if (producer !== "find" && producer !== "ls" && producer !== "status") return true;
	// Require both status columns and the separator. "A failure occurred" is not "A  failure.ts".
	if (producer === "status" && /^(?:[MADRCT][ MADRCT]| [MADRCT]|\?\?|!!|[12] [.MADRCT]{2})\s/.test(raw)) return false;
	return !/^(?:[bcdlps-][rwxStTs-]{9}[@+.]?\s+|(?:modified|deleted|new file|renamed|copied|typechange):\s+|[\w.@+-]+$|(?:[a-zA-Z]:)?[^:\s]*[/\\][^:]*$)/.test(
		line.trimEnd(),
	);
}

function bashExcerpt(
	seen: Set<string>,
	input: Record<string, unknown>,
	details: unknown,
	resultText: string,
): string | undefined {
	if (typeof input.command !== "string" || input.name || input.async) return undefined;
	const info = record(details);
	// Stock tools/bash.ts appends a separate duration paragraph on slow runs. Only split
	// that marked suffix: the command itself may print "[took ...s]" or end in blank lines.
	const timing = info.wallTimeNoticeEmitted === true ? (resultText.match(/\n\n\[took \d+\.\d{2}s\]$/)?.[0] ?? "") : "";
	const text = timing ? resultText.slice(0, -timing.length) : resultText;
	const bytes = Buffer.byteLength(text);
	if (bytes <= 4096 || bytes > 50 * 1024) return undefined;
	const producer = bashProducer(input.command);
	if (!producer || alreadyShortened(details, text)) return undefined;
	for (const data of [info, record(info.meta)]) {
		if (
			data.minimized ||
			data.truncated ||
			data.limits ||
			data.isError ||
			data.cancelled ||
			data.outputIncomplete ||
			data.timedOut ||
			data.signal ||
			data.backgroundJobs ||
			data.spotlight ||
			(data.exitCode !== undefined && data.exitCode !== 0) ||
			(data.exit_code !== undefined && data.exit_code !== 0)
		)
			return undefined;
	}
	// Reject terminal escapes too. They can split a diagnostic or credential across runs.
	if (
		text.includes("\x1b") ||
		text.includes("\0") ||
		/^\[(?:output summarized|output incomplete|missing exit status|exit code |Momo excerpt)/im.test(text) ||
		// Match standalone Basic payloads in base64 groups. A commit may discuss "Basic credentials".
		/\bbasic\s+(?:(?:[a-z0-9+/]{4})+(?![a-z0-9+/])|[a-z0-9+/]+=)/i.test(text) ||
		/\bMOMO_SESSION_LEASE\b|\bBearer\s+\S+|-----BEGIN |(?:authorization|(?:api|private)[_-]?key)["']?\s*[:=]/i.test(
			text,
		) ||
		redactSecretText(text) !== text
	)
		return undefined;

	const rows = text.split("\n");
	if (text.endsWith("\n")) rows.pop();
	if (rows.some(row => protectedRow(row, producer))) return undefined;

	const key = `${producer}:${createHash("sha256").update(text).digest("hex")}`;
	const repeated = seen.delete(key);
	seen.add(key);
	if (seen.size > 64) seen.delete(seen.values().next().value!);
	const count = `${rows.length} line${rows.length === 1 ? "" : "s"}`;
	if (repeated) return `[Same output as earlier in this session; ${count}]${timing}`;
	if (!["find", "ls", "status", "log"].includes(producer)) return undefined;

	const notice = `[Momo excerpt of ${count}, ${bytes} bytes. Narrow the path, range or pattern.]\n`;
	const budget = EXCERPT_BYTES - Buffer.byteLength(notice + timing);
	const output = Buffer.from(text);
	const end = output.lastIndexOf("\n", Math.floor(budget / 2) - 1) + 1;
	const start = output.indexOf("\n", bytes - (budget - end) - 1);
	return output.toString("utf8", 0, end) + notice + (start < 0 ? "" : output.toString("utf8", start + 1)) + timing;
}

/**
 * Per project folder, this process's first connection to stock's service broker (Windows only). Stock's `wait` lists
 * the project's services before it blocks (`listServicesTolerant`), and the first list connects the process to the
 * broker. On Windows a shell job that runs while that connection is made never runs another step: its trace stays at
 * its first frame and the `wait` streams it `running` until the job's own timeout. Measured on omp-latest's Windows
 * runner (omp 18.22.0): 8 of 8 jobs stalled when the connection came during the job, 0 of 8 when it came before, and 3
 * of 5 with the broker already started by another omp, so it is the connection, not the broker's start. macOS and
 * Linux never stalled; there the broker is left to start when a service or a `wait` first needs it.
 */
const brokerConnections = new Map<string, Promise<unknown>>();

/**
 * Stock's own `WaitTool` over a session that owns no job, service or agent: it connects the process-wide broker client
 * for `cwd` (stock's `daemonClientForProject`, the one every later `wait` and service call of the folder reuses) and
 * returns "Nothing to wait for". Stock bounds the connection (10 s) and the list request; a failure leaves `wait` to
 * try again, as stock's `wait` tolerates a broker it cannot reach.
 */
function connectBroker(pi: ExtensionAPI, cwd: string): Promise<unknown> {
	let connection = brokerConnections.get(cwd);
	if (!connection) {
		const session = { cwd, settings: pi.pi.Settings.instance } satisfies Partial<ToolSession>;
		connection = new pi.pi.WaitTool(session as ToolSession).execute("momo-broker", {}).catch(() => undefined);
		brokerConnections.set(cwd, connection);
	}
	return connection;
}

/** Called once per extension instance (main and every subagent rebinding) by index.ts. */
export function install(pi: ExtensionAPI): void {
	const seen = new Set<string>();
	// A repeat notice is useful only while the earlier result is still in the model's context.
	const reset = () => seen.clear();
	pi.on("session_start", reset);
	pi.on("session_switch", reset);
	pi.on("session_branch", reset);
	pi.on("session_tree", reset);
	pi.on("session_compact", reset);
	pi.on("session_clear", reset);
	pi.on("auto_compaction_end", event => {
		if (!event?.aborted && !event?.skipped) reset();
	});
	pi.on("tool_call", async (event, ctx) => {
		if (event.toolName === "github" && event.input.op === "run_watch") {
			// Stock's watch polls every 3 s for a minute, then every 15 s, from omp's own process: the gh guard never
			// sees it, so its floor is held here.
			const gh = realGh();
			const refused = gh ? wideRefusal(["github run_watch"], "core", gh) : undefined;
			return refused ? { block: true, reason: refused } : undefined;
		}
		if (event.toolName !== "bash") return undefined;
		if (skipsGitHooks(event.input)) {
			pi.logger.debug("gui-bridge: a git push or commit past the hooks refused");
			return { block: true, reason: NO_VERIFY_REASON };
		}
		if (readyLogCannotMatch(event.input)) {
			pi.logger.debug("gui-bridge: bash with a ready.log that cannot match refused");
			return { block: true, reason: READY_LOG_REASON };
		}
		if (process.platform === "win32") await connectBroker(pi, ctx.cwd);
		return undefined;
	});
	pi.on("tool_result", event => {
		const text = event.content.flatMap(part => (part.type === "text" ? [part.text] : [])).join("\n");
		const refused = ghRefusal(event.toolCallId);
		const hint = hints.note(event.toolName, event.input, { isError: event.isError, text });
		const added = [refused, hint].filter(line => line !== undefined);
		if (added.length === 0) {
			const [part] = event.content;
			if (event.isError || event.content.length !== 1 || part.type !== "text") return undefined;
			const shorter =
				event.toolName === "bash"
					? bashExcerpt(seen, event.input, event.details, part.text)
					: excerpt(event.toolName, event.input, event.details, part.text);
			return shorter === undefined ? undefined : { content: [{ ...part, text: shorter }] };
		}
		const content = [...event.content, ...added.map(line => ({ type: "text" as const, text: `\n${line}` }))];
		// A gh the guard refused fails the call even when a pipeline's exit status hid it.
		return refused === undefined ? { content } : { content, isError: true };
	});
}

/** The message of a gh the guard refused during this call (gh-guard.ts `refuse`), taken once. */
function ghRefusal(toolCallId: string): string | undefined {
	const scratch = process.env[SCRATCH_ENV];
	if (!scratch) return undefined;
	const file = refusedFile(scratch, toolCallId);
	if (!existsSync(file)) return undefined;
	try {
		return readFileSync(file, "utf8");
	} finally {
		rmSync(file, { force: true });
	}
}

/** Hooks, a re-registered built-in, and stock's `WaitTool` from the package index (capabilities.ts `wasteGuards`). */
export const methods = guard("wasteGuards", {});
