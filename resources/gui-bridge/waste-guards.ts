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
import { existsSync, readFileSync, rmSync } from "node:fs";
import type { ExtensionAPI } from "@oh-my-pi/pi-coding-agent";
import type { ToolSession } from "@oh-my-pi/pi-coding-agent/tools";
import { realGh, refusedFile, wideRefusal } from "./gh-guard";
import { guard } from "./health";
import { SCRATCH_ENV } from "./modes/scratch-core";
import { record } from "./modes/shared";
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
			const shorter = excerpt(event.toolName, event.input, event.details, part.text);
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
