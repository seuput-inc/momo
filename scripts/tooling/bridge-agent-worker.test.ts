import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { describe, expect, it, vi } from "vitest";
import desktop from "../../native/momo/crates/agentctl/src/agentctl/service/desktop_tools.json";
import cases from "../../native/momo/crates/agentctl/src/sidecar/bot_rules_cases.json";
import overflow from "../../native/momo/crates/agentctl/src/sidecar/context_compiler_cases.json";
import { methods, WORKER_CONTRACT } from "../../resources/gui-bridge/agent-control";
import { install } from "../../resources/gui-bridge/agent-control-install";
import { botWriteRefusal } from "../../resources/gui-bridge/modes/bot-write-guard";
import { BOT_ENTRY, BOT_NOTE_TYPE } from "../../resources/gui-bridge/modes/bots-contracts";
import { botDigest, botNote, botSection, latestBot, parseBotContext } from "../../resources/gui-bridge/modes/bots-core";
import { type JournalEntry, withTurnSections } from "../../resources/gui-bridge/prompt-sections";

vi.mock("../../resources/gui-bridge/omp/pi-coding-agent/config/registry", () => ({
	lookup: (name: string) => name === "tools.approvalMode" && { get: (settings: { mode: string }) => settings.mode },
}));

type Env = Parameters<NonNullable<(typeof methods)[string]>>[1];

function chat(branch: JournalEntry[]) {
	const sessionManager = {
		getBranch: () => branch,
		appendCustomEntry: (customType: string, data: unknown) => branch.push({ customType, data }),
	};
	const settings = { mode: "yolo" };
	const session = { settings, sessionManager };
	const pi = { MAIN_AGENT_ID: "main", AgentRegistry: { global: () => ({ get: () => ({ session }) }) } };
	install({ on: vi.fn(), pi } as unknown as Parameters<typeof install>[0]);
	return {
		settings,
		mark: (fields: object) =>
			methods["agent_control.worker"]?.({ from: "bot", ...fields }, { session: () => session } as unknown as Env),
		prompt: (kind = "main") => withTurnSections([], { agent: { kind }, sessionManager }).join("\n"),
	};
}

it("selects Codex tool descriptions by exact name before printing", async () => {
	const worker = chat([]);
	await worker.mark({ worktree: true });
	const prompt = worker.prompt();
	expect(prompt).toContain("ALL_TOOLS.map(t => t.name)");
	expect(prompt).toContain("ALL_TOOLS.find(t => t.name === name)");
	expect(prompt).toContain("never print the whole catalog");
});

it("guides Codex workers to wait for long checks and narrow large reads", async () => {
	const worker = chat([]);
	await worker.mark({ worktree: true });
	const prompt = worker.prompt();
	for (const term of [
		"yield_time_ms",
		"30000",
		"120000",
		"write_stdin",
		"disk reservations",
		"same JS call",
		"momo_output",
		"{command, result}",
		"rg/grep",
		"rg --no-ignore",
		"query",
		"start_line",
		"end_line",
		"exit code",
		"exact repeats",
	])
		expect(prompt).toContain(term);
});

it("routes chat, worker and bot requests through Momo's native MCP and skill tools", async () => {
	const worker = chat([]);
	const ordinary = worker.prompt();
	await worker.mark({ worktree: true });
	const bot = { id: "ada", name: "Ada", folder: "/bots/ada", firstRun: false, paused: false };
	const coordinator = chat([{ type: "custom", customType: BOT_ENTRY, data: { bot } }]);
	const playback = 'momo_ui Media(kind: "audio")';
	for (const prompt of [ordinary, worker.prompt(), coordinator.prompt() + botSection(bot, null)]) {
		expect(prompt.match(/momo_generate_image/g)).toHaveLength(1);
		expect(prompt.match(/momo_generate_sound/g)).toHaveLength(1);
		expect(prompt).toContain("Default to momo_generate_sound");
		expect(prompt).toContain("Avoid Python/FFmpeg synthesis");
		expect(prompt).toContain(playback);
		expect(prompt).toContain(`In POSIX invoke momo as "\${MOMO_CLI_COMMAND:-momo}"`);
		expect(prompt).toContain("load_tools when listed");
		expect(prompt).toContain("Report access denials");
		expect(prompt).not.toMatch(/a2ui/i);
		expect(prompt.match(/extensions\.install_mcp/g)).toHaveLength(1);
		for (const word of ["momo mcp list", "momo mcp add", "momo mcp test", "momo_skill", "~/.momo/skills/"])
			expect(prompt).toContain(word);
		expect(prompt).not.toMatch(/\.omp\/(?:agent\/)?(?:skills|mcp)|manage_skill/);
	}
	const description = (name: string) => desktop.hostTools.find(tool => tool.name === name)?.description;
	expect(description("momo_app_list")).toContain("query=mcp");
	expect(description("momo_app")).toContain("extensions.install_mcp");
	expect(description("momo_skill")).toContain("Skills Hub");
	expect(description("momo_generate_sound")).toContain("WAV");
	expect(description("momo_generate_sound")).toContain(playback);
});

it("keeps the bot section in sync with the native sidecar fixtures", () => {
	const bot = { id: "b1", name: "Ada", folder: "/x/ada", paused: false, firstRun: true };
	expect(botSection({ ...bot, name: "Ada {folder}", firstRun: false }, "  # Ada\n\nI build.\n")).toBe(cases.withSoul);
	expect(botSection(bot, null)).toBe(cases.noSoul);
	expect(botSection(bot, "x".repeat(9000))).toBe(cases.firstSoul);
	const common = cases.withSoul.split("\n\nYou are the bot ")[0];
	expect(common).toContain("coordinator-only");
	expect(common).toContain("momo_session_open");
	expect(common).toContain("Parallel by default.");
	const other = botSection({ ...bot, name: "Ben", folder: "/x/ben" }, "Another role");
	expect(other.startsWith(`${common}\n\nYou are the bot "Ben"`)).toBe(true);
});

it("requires durable fixes and one board per assignment in bot and worker instructions", async () => {
	const prompts = [botSection({ ...cases.planned.context.bot, firstRun: false }, null)];
	for (const fields of [{ worktree: true }, { worktree: false }, { worktree: false, bot: true }]) {
		const worker = chat([]);
		await worker.mark(fields);
		prompts.push(worker.prompt());
	}
	for (const prompt of prompts) {
		expect(prompt).toContain("Fix root causes to prevent recurrence. Avoid temporary workarounds.");
		expect(prompt).toContain("only on the assigned bot's board");
		expect(prompt).toMatch(/never mirror/i);
	}
});

it("guides workers and bots to propose reusable Home knowledge only with their own passing checks", () => {
	const bot = botSection({ id: "ada", name: "Ada", folder: "/bots/ada", firstRun: false, paused: false }, null);
	for (const prompt of [WORKER_CONTRACT, bot]) {
		const rules = prompt.split("\n").filter(line => line.includes("momo_home_propose"));
		expect(rules).toHaveLength(1);
		for (const term of [
			"Home is connected",
			"verified reusable lessons",
			"design decisions",
			"procedures",
			"this session's passing `momo check`",
			"Omit secrets",
		])
			expect(rules[0]).toContain(term);
	}
});

it("keeps group actions and arguments aligned across the bot prompt, guide and desktop schemas", () => {
	const tool = desktop.hostTools.find(tool => tool.name === "momo_room");
	const args = desktop.arguments.momo_room.properties;
	const schema = tool?.parameters.properties;
	expect(schema?.action?.enum).toEqual(["list", "read", "post", "create", "invite", "preview", "apply"]);
	expect(schema?.action).toEqual(args.action);
	expect(Object.keys(schema ?? {}).sort()).toEqual(Object.keys(args).sort());
	expect(schema?.name?.maxLength).toBe(args.name.maxLength);
	expect(schema?.members?.maxItems).toBe(args.members.maxItems);
	for (const source of [schema, args]) {
		expect(source).toMatchObject({
			target: { type: "string", minLength: 1 },
			token: { type: "string", minLength: 1 },
			moveBots: { type: "array", minItems: 1, maxItems: 32, items: { type: "string" } },
			projects: { type: "object", additionalProperties: { anyOf: [{ type: "string" }, { type: "null" }] } },
			images: { type: "array", minItems: 1, maxItems: 24, items: { type: "string" } },
			uiMessages: { type: "array", minItems: 1, items: { type: "object" } },
		});
	}
	const guideText = guide("bots").split("## `momo_room`")[1];
	for (const text of [tool?.description, guideText]) {
		for (const word of [
			"transfer",
			"preview",
			"target",
			"moveBots",
			"projects",
			"apply",
			"token",
			"owner approval",
		]) {
			expect(text).toContain(word);
		}
	}
	for (const text of [cases.withSoul, tool?.description, guideText]) {
		for (const word of ["create", "members", "leader", "invite", "room", "bot", "name@device"]) {
			expect(text).toContain(word);
		}
		expect(text).not.toMatch(/a2ui/i);
	}
});

it("shows group results in the room and names new items by kind of work", () => {
	const bot = botSection({ id: "ada", name: "Ada", folder: "/bots/ada", firstRun: false, paused: false }, null);
	for (const source of [bot, guide("bots")]) {
		for (const term of [
			"momo_room post",
			"images",
			"uiMessages",
			"directly",
			"[개선]",
			"[버그]",
			"[기능]",
			"[배포]",
			"[이전]",
			"[정리]",
			"[조사]",
			"[보안]",
			"[대기]",
			"[진행중]",
			"[완료]",
		]) {
			expect(source).toContain(term);
		}
	}
});

it("guides owner corrections and protects manual memory in both the bot prompt and tool help", () => {
	const bot = botSection({ id: "ada", name: "Ada", folder: "/bots/ada", firstRun: false, paused: false }, null);
	const help = desktop.hostTools.find(tool => tool.name === "momo_memory")?.description;
	for (const text of [bot, help]) {
		expect(text).toMatch(/read [^\n]*update or delete [^\n]*exact/i);
		expect(text).toContain("Never just add");
		expect(text).toContain("Fact(key):");
		expect(text).toContain("related_existing");
		for (const kind of ["undated", "Decided:", "Rule:", "Prefers:"]) expect(text).toContain(kind);
		expect(text).toContain("owner's latest");
		expect(text).toContain("tell the owner");
	}
});

it("shows the same planned item states in live and restored turn notes as the native sidecar", () => {
	const { context, digest } = cases.planned;
	const live = parseBotContext(context);
	const restored = latestBot([{ type: "custom", customType: BOT_ENTRY, data: live }]);
	for (const bot of [live, restored]) {
		expect(bot && botNote(bot, [], "status")?.digest).toBe(digest);
	}
});

it("matches native work snapshots and updates byte for byte, including moves and cleared sections", () => {
	let previous: ReturnType<typeof parseBotContext> = null;
	for (const { context, digest, delta } of cases.work) {
		const next = parseBotContext(context);
		if (!next) throw new Error("Expected a bot context");
		expect(botDigest(next)).toBe(digest);
		expect(botDigest(next, previous ?? undefined)).toBe(delta);
		const restored = latestBot([{ type: "custom", customType: BOT_ENTRY, data: next }]);
		expect(restored && botDigest(restored)).toBe(digest);
		previous = next;
	}
});

it("restores reordered or ambiguous rows and takes removals only from real item numbers", () => {
	const bot = cases.planned.context.bot;
	const a = { number: 1, title: "first #4\n- #6", status: "working" };
	const b = { number: 2, title: "second", status: "working" };
	const c = { number: 3, title: "third", status: "working" };
	const current = parseBotContext({ bot, items: [b, a] })!;
	for (const items of [
		[a, b, c],
		[b, a, c, c],
	]) {
		const prior = parseBotContext({ bot, items })!;
		expect(botDigest(current, prior)).toBe(`${botDigest(current)}\n\nRemoved from list: #3.`);
	}
});

it("keeps OMP identity byte-stable while board, host, goals, events and memory change", () => {
	const input = cases.planned.context;
	const first = parseBotContext(input);
	const next = parseBotContext({
		...input,
		items: [],
		host: "RAM low · slots 1/2",
		activeGoals: ["ship"],
		recentEvents: ["time 2"],
	});
	if (!first || !next) throw new Error("Expected bot contexts");
	const before = botNote(first, [], "go", "- kept\n- old");
	const branch = [{ type: "custom_message", customType: BOT_NOTE_TYPE, details: before }];
	const after = botNote(next, branch, "go", "Added:\n<<<\n- new\n>>>", before?.board);
	expect(Buffer.from(botSection(first.bot, "고정 역할"))).toEqual(Buffer.from(botSection(next.bot, "고정 역할")));
	expect(after?.content).toContain("No open items.");
	expect(after?.content).toContain("Removed from list: #1, #2, #3, #4, #5, #6, #7, #8, #9.");
	expect(after?.content).toContain("Host: RAM low · slots 1/2.");
	expect(after?.content).toContain("Active goals:\nship");
	expect(after?.content).toContain("Recent events:\ntime 2");
	expect(after?.content).toContain("- new");
	expect(after?.content).not.toContain("- kept");
	expect(botNote(next, branch, "go", undefined, after?.board)).toBeNull();
	// A persisted digest alone cannot authorize reuse after a restart.
	expect(botNote(next, [{ ...branch[0], details: after }], "go")?.digest).toBe(botDigest(next));
});

it("matches native digest UTF-8 budgets on overflow", () => {
	const rows = Array.from({ length: 50 }, (_, i) => ({
		number: i + 1,
		title: overflow.row.repeat(140),
		status: "planned",
		ready: true,
	}));
	const lines = rows.map(row => row.title);
	const context = parseBotContext({
		bot: cases.planned.context.bot,
		items: rows,
		needsYou: rows,
		live: lines,
		host: overflow.host,
		hostMcp: [],
		activeGoals: lines,
		recentEvents: lines,
	});
	if (!context) throw new Error("Expected a bot context");
	const digest = botDigest(context);
	const hash = (text: string) => createHash("sha256").update(text).digest("hex");
	expect(hash(digest)).toBe(overflow.digestSha256);
	expect(botDigest(context)).toBe(digest);
	expect(digest).toContain("Host: RAM low · slots 1/2.");
	expect(digest).toContain("no host MCP servers");
	expect(digest).not.toContain("�");
	const trimmed = { ...context, items: context.items.slice(0, -1), needsYou: context.needsYou.slice(0, -1) };
	expect(botDigest(trimmed)).toBe(digest);
	expect(botDigest(trimmed, context)).toContain("Removed from list: #50.");
});

it("keeps one actionable line for idle work and due waits even beyond the UTF-8 cut", () => {
	const items = Array.from({ length: 50 }, (_, i) => ({
		number: i + 1,
		title: "미리🚀".repeat(100),
		status: i < 2 ? "planned" : i < 46 ? "working" : "waiting",
		ready: i < 2,
		needsCheck: i >= 42,
	}));
	const board = parseBotContext({ bot: cases.planned.context.bot, items })!;
	const text = botDigest(board);
	expect(createHash("sha256").update(text).digest("hex")).toBe(cases.checksOverflowSha256);
	expect(text).not.toContain("�");
	expect(text.split("… [truncated]\n")[1]).toBe(
		"Start all independent ready items in parallel this turn. Check #43, #44, #45 (+1) (no active worker). Recheck #47, #48, #49 (+1) (wait due).",
	);
});

it("accepts only explicit board checks for working or waiting rows, never legacy guesses or owner questions", () => {
	const bot = cases.planned.context.bot;
	const items = [
		{ number: 1, title: "Fake #9", status: "working" },
		{ number: 2, title: "Unverified", status: "waiting", needsCheck: "true" },
		{ number: 3, title: "Later", status: "planned", needsCheck: true },
		{ number: 4, title: "Owner", status: "needs_you", needsCheck: true },
	];
	const context = parseBotContext({ bot, items, needsYou: [items[3]] })!;
	expect(context.items.every(row => row.needsCheck === undefined)).toBe(true);
	expect(botDigest(context)).not.toMatch(/no active worker|wait due/);
});

it("nudges only active bots with multiple ready items, even with no free slots", () => {
	const { context } = cases.planned;
	const note = (data: typeof context) => {
		const bot = parseBotContext(data);
		return bot && botNote(bot, [], "status")?.content;
	};
	const hint = "Start all independent ready items in parallel this turn.";
	const batch = { ...context, host: "active workers 3/3 (all bots)" };
	expect(note(batch)).toContain(hint);
	expect(note({ ...batch, bot: { ...batch.bot, paused: true } })).not.toContain(hint);
	expect(note({ ...batch, items: batch.items.slice(0, -1) })).not.toContain(hint);
	const current = parseBotContext(batch)!;
	const paused = parseBotContext({ ...batch, bot: { ...batch.bot, paused: true } })!;
	expect(botDigest(current, paused)).toBe(`Resumed.\n\n${hint}`);
	expect(botDigest({ ...current, host: "busy" }, current)).toBe("Host: busy.");
});

const guide = (name: string) => readFileSync(`resources/momo-builtin/skills/momo/references/${name}.md`, "utf8");

it("distinguishes saved conversations, assigned workers and paired bot homes", () => {
	const tool = (name: string) => desktop.hostTools.find(entry => entry.name === name);
	const open = tool("momo_session_open")?.parameters.properties;
	for (const text of [open?.reopen?.description, open?.sessions?.description]) {
		expect(text).toContain("item");
		expect(text).toContain("reopen");
	}
	for (const text of [cases.withSoul, guide("bots")]) {
		for (const term of ["momo_session_send", "request_id", "reopen", "worktree: false", "bot:<name>@<device>"]) {
			expect(text).toContain(term);
		}
	}
	for (const text of [guide("across"), tool("momo_sessions")?.description]) {
		expect(text).toContain("bot:<name>@<device>");
		expect(text).toContain("read-only");
	}
});

it("keeps review and merge work distinct from external waits after an idle worker notice", () => {
	const bot = botSection({ id: "ada", name: "Ada", folder: "/bots/ada", firstRun: false, paused: false }, null);
	const rule = bot.split("\n").find(line => line.includes("momo_item add"));
	expect(rule).toContain("Use wait only for external blockers or pauses");
	expect(rule).toContain("Never change status on Check alone");
	for (const source of [bot, guide("bots"), guide("orchestration"), guide("coordinator")]) {
		expect(source).toContain("momo_item set");
		expect(source).toContain('status: "review"');
		expect(source).toContain('status: "merge"');
	}
	expect(bot).toContain('Both override auto labels. Reset with status: "working"');
	expect(guide("bots")).toContain("persist without a worker tab or an `APPROVE` report");
	expect(guide("bots")).toContain("infer review from a finished worker and merge readiness from a passing review");
});

it("keeps diff reading and code review out of coordinator chats", () => {
	const bot = botSection({ id: "ada", name: "Ada", folder: "/bots/ada", firstRun: false, paused: false }, null);
	const landing = [bot, guide("bots"), guide("orchestration"), guide("coordinator")];
	for (const source of [...landing, guide("worktrees-review")]) {
		expect(source).not.toMatch(/inspect the worker's diff|self-review docs|read\/merge small final fixes/i);
		expect(source).not.toMatch(/read the child's diff|the coordinator reads (?:the diff|it)|you review and land/i);
		expect(source).not.toMatch(/one review of the whole diff|read each child's work/i);
		expect(source).toContain("Never read diffs or review code yourself");
	}
	for (const source of landing) {
		expect(source).toContain("without review once targeted checks pass");
		expect(source).toMatch(/data loss.*security.*permission.*crash.*core feature/);
		expect(source).toContain('model: "review"');
		expect(source).toContain("throwaway: true");
	}
	expect(guide("coordinator")).toContain("The implementer reads its own full diff once");
});

it("defaults to momo_ui for bot reports without waiting for an owner request", () => {
	const bot = botSection({ id: "ada", name: "Ada", folder: "/bots/ada", firstRun: false, paused: false }, null);
	for (const source of [bot, guide("bots")]) {
		const rule = source
			.replaceAll("`", "")
			.split("\n")
			.find(line => line.includes("Default to momo_ui unprompted"));
		for (const pair of [
			"Stat for status",
			"Progress for progress",
			"Table for comparisons",
			"Chart for deltas",
			"Steps for step summaries",
			"one ImageCompare for before/after screenshots",
		]) {
			expect(rule).toContain(pair);
		}
		expect(source).not.toMatch(/a2ui/i);
	}
});

it("maps explicit board stages and treats an owner pause as a stop across restarts", () => {
	const common = cases.withSoul.split("\n\nYou are the bot ")[0];
	expect(Buffer.byteLength(common)).toBeLessThanOrEqual(9_940);
	for (const source of [common, guide("bots")]) {
		for (const label of [
			"예정/Planned",
			"진행중/In progress",
			"대기/Waiting",
			"검토중/In review",
			"병합대기/Ready to merge",
			"완료/Done",
		]) {
			expect(source).toContain(label);
		}
		expect(source.replaceAll("`", "")).toContain("same item");
		expect(source).toContain("APPROVE");
		expect(source).toContain("CHANGES_REQUESTED");
	}
	expect(common).toContain("planned 예정/Planned until start (queued/after/snoozed)");
	expect(common).toContain("working 진행중/In progress");
	expect(common).toContain('status: "review" 검토중/In review');
	expect(common).toContain('status: "merge" 병합대기/Ready to merge.');
	expect(common).toContain("Report `APPROVE` or `CHANGES_REQUESTED` alone on line 1");
	expect(common).toContain("Mid-task pause? waiting 대기/Waiting + reason");
	expect(common).toContain('Set waiting wait="일시정지"');
	expect(common).toContain("Never resume until owner says so, even on item checks/restart/new chat");
});

it("keeps related work together unless parallel workers or separate deployments need their own items", () => {
	const bot = botSection({ id: "ada", name: "Ada", folder: "/bots/ada", firstRun: false, paused: false }, null);
	for (const source of [bot, guide("bots")]) {
		expect(source).toContain("Reuse one related item for similar work, small checks, follow-up notes and plan steps");
		expect(source).toContain("Split only for independent parallel workers or separate deployments");
		expect(source).not.toContain("Log each task/plan step");
	}
});

it("keeps delegated group items on the assigned bot's board across bot chats", () => {
	const common = botSection({ ...cases.planned.context.bot, firstRun: false }, null).split("\n\nYou are the bot ")[0];
	for (const source of [common, guide("bots")]) {
		const rule = source.split("\n").find(line => line.includes("momo_item list scope=group"));
		expect(rule).toContain("only on the assigned bot's board");
		expect(rule).toContain("Leaders never mirror");
	}
});

it("replaces a recurring check in place and reconciles stale waits when a milestone finishes", () => {
	const item = desktop.hostTools.find(tool => tool.name === "momo_item");
	const guides = [cases.withSoul, guide("bots")];
	for (const source of [...guides, item?.description]) {
		const text = source?.replaceAll("`", "");
		expect(text).toMatch(/one item per recurring or post-release\/deploy check/i);
		expect(text).toMatch(/replace .*title, description, done_means and any stale wait/i);
	}
	expect(item?.description).toContain("Compare suggested matches before dispatch");
	expect(item?.parameters.properties.wait?.description).toContain("change status or close");
	for (const source of guides) {
		expect(source).toMatch(/close superseded checks/i);
		expect(source).toMatch(/fold unresolved bugs into active work/i);
	}
	const orchestration = guide("orchestration");
	expect(orchestration).toMatch(/recurring checks reuse the same item .*skill:\/\/momo\/references\/bots\.md/i);
	for (const source of [...guides, orchestration]) {
		expect(source).toMatch(/milestone.*resolved waits immediately/i);
		expect(source).not.toMatch(/item for every task|one item per session/i);
	}
});

it("routes group reports to the room while keeping direct Home questions and internal checks private", () => {
	const help = (name: string) => desktop.hostTools.find(tool => tool.name === name)?.description;
	for (const source of [cases.withSoul, guide("bots"), help("momo_room"), help("momo_item")]) {
		expect(source?.replaceAll("`", "")).toMatch(
			/group .*momo_room post for completions, key updates and visuals.*except direct owner questions in Home or internal checks/i,
		);
	}
});

it("shows results on the device holding them and distinguishes a room comparison from a gallery", () => {
	const room = desktop.hostTools.find(tool => tool.name === "momo_room");
	for (const source of [cases.withSoul, guide("bots"), room?.description]) {
		expect(source).toMatch(/show local .*directly/i);
		expect(source).toMatch(/never hand .*paths .*display/i);
		expect(source).toContain("ImageCompare");
	}
	expect(room?.description).toContain("uiMessages for one ImageCompare");
	expect(room?.parameters.properties.images?.description).toContain("Gallery");
	const report = desktop.hostTools.find(tool => tool.name === "momo_report");
	for (const source of [report?.description, guide("across")]) {
		expect(source?.replaceAll("`", "")).toMatch(/Workers cannot call momo_ui\..*opener.*attachments/);
	}
});

it("keeps fixes, worker collection and release authority aligned with the bot contract", () => {
	const skill = readFileSync("resources/momo-builtin/skills/momo/SKILL.md", "utf8");
	for (const source of [cases.withSoul, skill, guide("bots"), guide("coordinator"), guide("orchestration")]) {
		expect(source).toContain("Fix root causes to prevent recurrence");
		expect(source).toMatch(/close .*one-offs/i);
		expect(source).not.toMatch(/one release per piece|merges, releases|ships later/i);
	}
	expect(skill).toContain("owner authorization");
	expect(desktop.hostTools.find(tool => tool.name === "momo_report")?.description).toContain(
		"final Result line delivers done automatically",
	);
});

it("requires advance registration, immediate reconciliation and recovery from the board across bot guides", () => {
	for (const source of [cases.withSoul, guide("bots"), guide("orchestration"), guide("coordinator")]) {
		const text = source.replaceAll("`", "");
		for (const term of [
			"before dispatch",
			"follow-up",
			"future batch",
			"momo_item add",
			'status: "planned"',
			"done_means",
			"after",
			"rollover",
			"restart",
			"Open items",
		]) {
			expect(text).toContain(term);
		}
	}
	for (const source of [cases.withSoul, guide("bots"), guide("orchestration")]) {
		const text = source.replaceAll("`", "");
		for (const term of [
			"wait",
			"until",
			"momo_item show",
			"momo_item done",
			"momo_item cancel",
			"duplicates",
			"obsolete",
			"past releases",
		]) {
			expect(text).toContain(term);
		}
		expect(text).toMatch(/resume authorized ready work/i);
	}
});

it("keeps investigations on worker and reserves fastHelper for simple checks across all bot guides", () => {
	const open = desktop.hostTools.find(tool => tool.name === "momo_session_open")?.parameters.properties;
	const model = open?.model?.description;
	expect(model).toContain("Omit for worker");
	expect(open?.sessions?.description).toContain("Same rules per worker, including model");
	const common = cases.withSoul.split("\n\nYou are the bot ")[0];
	const orchestration = guide("orchestration");
	const skill = readFileSync("resources/momo-builtin/skills/momo/SKILL.md", "utf8");
	for (const source of [common, model, skill, orchestration, guide("bots"), guide("coordinator")]) {
		const text = source?.replaceAll("`", "");
		expect(text).toMatch(/worker (?:\([^)]*\) )?for all analysis and investigation/);
		expect(text).toContain("review for code review");
		expect(text).toContain("design for UI/UX");
		expect(text).toContain("fastHelper only for simple status lookups or mechanical checks");
	}
	for (const source of [common, model, orchestration]) {
		const rule = source?.split("\n").find(line => line.includes("for all analysis and investigation"));
		for (const term of [
			"domain",
			"file",
			"form",
			"technical design",
			"architecture",
			"feasibility",
			"codebase integration",
			"root causes",
		])
			expect(rule).toContain(term);
	}
});

it("keeps coordinator batching guidance aligned with the host plan schema", () => {
	const bot = botSection({ id: "ada", name: "Ada", folder: "/bots/ada", firstRun: false, paused: false }, null);
	const orchestration = guide("orchestration");
	const schema = desktop.hostTools.find(tool => tool.name === "momo_ptc")?.parameters.properties;
	const allowed = schema?.steps?.items.properties.tool.enum;
	expect(allowed).toContain("momo_session_open");
	const open = desktop.hostTools.find(tool => tool.name === "momo_session_open")?.description;
	expect(open).toContain("momo_session_open { sessions: [...] }");
	expect(open).toContain("independent");
	expect(bot).not.toContain("BEFORE starting step 1");
	const plan = desktop.hostTools.find(tool => tool.name === "momo_ptc")?.description;
	for (const source of [bot, orchestration, guide("coordinator"), plan]) {
		expect(source).toMatch(/dependenc|dependent steps|earlier results/i);
		expect(source).toMatch(/large intermediate|intermediate results are large/i);
		expect(source).toContain("directly");
	}
	for (const text of [bot, orchestration, guide("bots"), guide("coordinator")]) {
		for (const term of ["momo_ptc", "group", "$from", "when", "request_id", "select"]) expect(text).toContain(term);
		expect(text).toContain("momo_session_open { sessions: [...] }");
		expect(text).toContain("same turn");
		expect(text).toContain("all independent ready items");
		expect(text).toContain("Parallel by default.");
		expect(text).toContain("never one at a time");
		expect(text).toContain("newly ready");
		expect(text).toContain("Use `after` only for a required merge or file conflict.");
		expect(text).toContain("`queued`");
	}
	for (const text of [bot, orchestration]) {
		const rule = text.split("\n").find(line => line.includes("2+ calls"));
		expect(rule?.split("prefer one")[0].match(/\b(?:momo_\w+|mcp)\b/g)).toEqual(
			allowed?.filter(name => name !== "momo_session_open"),
		);
		expect(rule).toContain("directly");
	}
});

describe("worker system maintenance", () => {
	it("matches the native worker sections byte for byte and keeps reporting obligations in every mode", async () => {
		for (const [kind, fields] of [
			["checkout", { worktree: true }],
			["plain", { worktree: false }],
			["delegated", { worktree: false, bot: true }],
		] as const) {
			const worker = chat([]);
			await worker.mark(fields);
			const section = worker.prompt().match(/<momo-worker>[\s\S]*?<\/momo-worker>/g);
			expect(section).toHaveLength(1);
			const contract = section?.[0] ?? "";
			expect(createHash("sha256").update(contract).digest("hex")).toBe(cases.workerSha256[kind]);
			for (const term of [
				"another checkout",
				"provider and turn restrictions",
				"MOMO_SCRATCH_DIR",
				"Never use `git stash`",
				"never guess approval",
				"dispatch id",
				"Wait for sessions you open",
				"git log --oneline HEAD..",
				"Result: ok",
				"Result: problem — <reason>",
				"Never send a separate done report",
			]) {
				expect(contract).toContain(term);
			}
		}
	});

	it("limits automatic OS temp cleanup to the bot and its delegated Full Access worker", async () => {
		const bot = botSection({ id: "ada", name: "Ada", folder: "/bots/ada", firstRun: false, paused: false }, null);
		const branch: JournalEntry[] = [];
		await chat(branch).mark({ worktree: false, bot: true });
		const worker = chat(structuredClone(branch));
		const rule = bot.split("\n").find(line => line.includes("OS temp roots"));
		expect(rule).toBeDefined();
		expect(rule).toContain("without owner approval or needs_you");
		expect(rule).toContain("expired temp files and folders");
		expect(rule).toContain("modified within 2h");
		expect(rule).toContain("user/project data");
		for (const text of [rule, guide("orchestration")]) {
			for (const term of [
				"/tmp",
				"%TEMP%",
				"$TMPDIR",
				"bot, worker, build or test",
				"active worker",
				"in use",
				"lock files",
				"links",
			])
				expect(text).toContain(term);
		}
		expect(worker.prompt()).toContain(rule);
		expect(worker.prompt()).toContain("For assigned paths only");
		expect(worker.prompt()).toContain("recheck just before deletion");
		expect(bot).toContain("deletion outside automatic cleanup");
		expect(bot).toContain("project files, user data, local DBs/settings, app removal");
		expect(bot).not.toContain("Payment, publishing, deletion,");
		expect(guide("bots")).toContain("deletion outside Momo's automatic cleanup rules");
		worker.settings.mode = "write";
		expect(worker.prompt()).not.toContain("OS temp roots");
	});

	it("leaves verified merged worktrees to disk care without asking about session history", async () => {
		const bot = botSection({ id: "ada", name: "Ada", folder: "/bots/ada", firstRun: false, paused: false }, null);
		const rule = bot.split("\n").find(line => line.includes("Momo disk care"));
		expect(rule).toContain("Never ask or set needs_you");
		expect(rule).toContain("idle rebuildable caches");
		expect(rule).toContain("clean, idle Momo worktrees");
		expect(rule).toContain(
			"No active session, process, open item, recent change, symlinked path, edits or untracked data",
		);
		const approval = bot.split("\n").find(line => line.includes("Only the owner can approve"));
		expect(approval).toContain("unmerged worktrees/branches, edits, untracked files, .env");
		expect(approval).toContain("remote branches");
		const guides = [guide("orchestration"), guide("bots")];
		for (const text of [rule, ...guides]) {
			for (const term of [
				"workspaces/",
				"momo/agent/*",
				"dev",
				"main",
				"remote default",
				"git merge-base --is-ancestor",
				"Missing session history and past owner input",
			])
				expect(text).toContain(term);
		}
		for (const text of guides) {
			expect(text).toContain("All other deletion requires owner approval");
			expect(text).toContain("unmerged worktrees or branches, remote branches");
			expect(text).toContain("untracked user files, `.env`, local databases, settings and app removal");
		}
		for (const fields of [{ worktree: true, bot: true }, { worktree: false }, { worktree: false, bot: true }]) {
			const worker = chat([]);
			await worker.mark(fields);
			if (!fields.worktree && fields.bot) {
				expect(worker.prompt()).toContain(rule);
				expect(worker.prompt()).toContain("Leave worktrees and branches to Momo");
				worker.settings.mode = "write";
			}
			expect(worker.prompt()).not.toContain(rule);
		}
	});

	it("requires an explicit plain open and the worker's current Full Access mode, including after restart", async () => {
		const branch: JournalEntry[] = [];
		const worker = chat(branch);
		expect(worker.prompt()).toContain("Uninstall named apps");
		// Only a bot's delegated worker gets automatic cleanup, whatever the brief says.
		const exception = "because a bot delegated it";
		expect(worker.prompt()).toContain("A worker brief alone grants no consent.");
		expect(worker.prompt()).not.toContain(exception);
		expect(worker.prompt()).not.toContain("canceled item");
		expect(worker.prompt()).not.toContain("OS temp roots");
		expect(WORKER_CONTRACT).not.toContain(exception);
		expect(WORKER_CONTRACT).not.toContain("OS temp roots");
		await worker.mark({ worktree: false });
		expect(worker.prompt()).not.toContain(exception);
		expect(worker.prompt()).not.toContain("canceled item");
		expect(worker.prompt()).not.toContain("OS temp roots");
		expect(worker.prompt()).toContain("worktree: false");
		expect(worker.prompt()).not.toContain("Work only in this session's folder");
		expect(worker.prompt()).toContain("Never read or change another checkout");
		expect(worker.prompt("task")).toBe("");
		const restored = chat(structuredClone(branch));
		for (const text of ["momo_session_read", "msiexec", "Remove-Item", "rm -rf", "user-writable", "Access Denied"])
			expect(restored.prompt()).toContain(text);
		for (const mode of ["write", "always-ask", "always-ask-cached"]) {
			restored.settings.mode = mode;
			expect(restored.prompt()).toContain(WORKER_CONTRACT);
			expect(restored.prompt()).not.toContain("msiexec");
		}
	});

	it("tells only a bot's plain worker of the exception for what a finished item left, and what proves it", async () => {
		const exception = "because a bot delegated it";
		const branch: JournalEntry[] = [];
		await chat(branch).mark({ worktree: false, bot: true });
		const bots = chat(structuredClone(branch));
		for (const text of [
			exception,
			"The brief proves none of it.",
			"momo_sessions with folder set to the worktree",
			"its item is done or canceled",
			"the user typed nothing into it",
			"git check-ignore",
		])
			expect(bots.prompt()).toContain(text);
		bots.settings.mode = "write";
		expect(bots.prompt()).not.toContain(exception);
		for (const fields of [{ bot: true }, { worktree: true, bot: true }, { worktree: false, bot: "true" }]) {
			const other = chat([]);
			await other.mark(fields);
			// Said later, it changes nothing.
			await other.mark({ worktree: false, bot: true });
			expect(other.prompt()).not.toContain(exception);
		}
	});

	it("keeps legacy, implicit and worktree opens confined even on duplicate setup", async () => {
		for (const fields of [{}, { worktree: true }, { worktree: "false" }]) {
			const worker = chat([]);
			await worker.mark(fields);
			await worker.mark({ worktree: false });
			expect(worker.prompt()).toContain("Work only in this session's folder");
			expect(worker.prompt()).not.toContain("msiexec");
		}
	});

	it("keeps the bot coordinator guard and directs system work outside the bot folder", async () => {
		const instructions = botSection(
			{ id: "ada", name: "Ada", folder: "/bots/ada", firstRun: false, paused: false },
			null,
		);
		expect(instructions).toContain("worktree: false and an existing working folder outside bot folders");
		const refusal = await botWriteRefusal(
			"/bots/ada",
			{ toolName: "bash", input: { command: "rm -rf ~/orca" } },
			undefined,
		);
		expect(refusal).toContain("worktree: false");
	});
});
