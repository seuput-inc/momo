import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { NextPromptState, NextPromptUpdate } from "../../resources/gui-bridge/modes/next-prompt-contracts";
import { cleanCandidates, SentMessages, SUGGEST_DEBOUNCE_MS } from "../../resources/gui-bridge/modes/next-prompt-core";
import {
	type EngineEnv,
	handlers,
	install,
	type NextPromptSession,
	type NextPromptStock,
	resetNextPromptState,
	setNextPromptStock,
} from "../../resources/gui-bridge/modes/next-prompt-engine";

type Answer = Awaited<ReturnType<NextPromptStock["completeSimple"]>>;

function rig() {
	const hooks = new Map<string, () => void>();
	const updates: NextPromptUpdate[] = [];
	const session: NextPromptSession = {
		sessionId: "s1",
		messages: [{ role: "assistant", content: "Fixed the login bug." }],
		queuedMessageCount: 0,
		isStreaming: false,
		isCompacting: false,
		settings: {},
		modelRegistry: {
			getApiKey: async () => true,
			getAvailable: () => [],
			resolver: () => undefined,
		},
		sessionManager: { getSessionId: () => session.sessionId, getLeafId: () => null },
	};
	install({
		on: (event, handler) => {
			hooks.set(event, () => handler({}, { agent: { kind: "main" } }));
		},
		logger: { debug: () => {} },
		pi: { MAIN_AGENT_ID: 1, AgentRegistry: { global: () => ({ get: () => ({ session }) }) } },
	});
	const env: EngineEnv = {
		session: () => session,
		emit: frame => {
			if (frame.type === "next_prompt_update") updates.push(frame);
		},
	};
	const calls: Array<{ signal: AbortSignal; answer(text: string): void }> = [];
	const model = { provider: "test", id: "smol" };
	setNextPromptStock({
		shouldSkipHistory: draft => draft.startsWith("secret"),
		roleCandidatePool: () => [model],
		resolveRoleChain: () => [{ model }],
		completeSimple: (_model, _context, options) => {
			const pending = Promise.withResolvers<Answer>();
			// Even when the provider ignores cancellation the bridge must drop its late answer.
			calls.push({
				signal: (options as { signal: AbortSignal }).signal,
				answer: text => pending.resolve({ content: [{ type: "text", text }] }),
			});
			return pending.promise;
		},
	});
	return {
		updates,
		calls,
		session,
		trigger: (name: string) => hooks.get(name)?.(),
		run: (name: string, params: unknown) => handlers[name](params, env),
		state: () => handlers.next_prompt_state({}, env) as Promise<NextPromptState>,
	};
}

beforeEach(() => {
	vi.useFakeTimers();
	vi.stubEnv("MOMO_NEXT_PROMPT", JSON.stringify({ suggestions: true, inline: true }));
	resetNextPromptState();
});

afterEach(() => {
	vi.unstubAllEnvs();
	resetNextPromptState();
	setNextPromptStock(undefined);
	vi.useRealTimers();
});

it("shares one in-flight and cached suggestion across visibility changes and empty drafts", async () => {
	const { run, state, calls, updates } = rig();
	await run("next_prompt_refresh", { reason: "switch" });
	await vi.advanceTimersByTimeAsync(SUGGEST_DEBOUNCE_MS);
	await run("next_prompt_shown", { shown: false });
	await run("next_prompt_shown", { shown: true });
	await run("next_prompt_refresh", { reason: "switch" });
	await vi.advanceTimersByTimeAsync(SUGGEST_DEBOUNCE_MS);
	expect(calls).toHaveLength(1);
	expect(calls[0].signal.aborted).toBe(false);
	calls[0].answer("Review the diff\nCheck the logs");
	await vi.advanceTimersByTimeAsync(0);
	await run("next_prompt_draft", { empty: false });
	await run("next_prompt_draft", { empty: true });
	await vi.advanceTimersByTimeAsync(SUGGEST_DEBOUNCE_MS);
	expect(calls).toHaveLength(1);
	expect(updates).toHaveLength(1);
	expect((await state()).last).toMatchObject({ id: updates[0].id, candidates: ["Review the diff", "Check the logs"] });
});

it("distinguishes same-length branches without timestamps and suppresses a cancelled provider's late answer", async () => {
	const { run, calls, session, updates } = rig();
	await run("next_prompt_refresh", { reason: "switch" });
	await vi.advanceTimersByTimeAsync(SUGGEST_DEBOUNCE_MS);
	session.messages = [{ role: "assistant", content: "Repaired the database." }];
	await run("next_prompt_refresh", { reason: "switch" });
	expect(calls[0].signal.aborted).toBe(true);
	await vi.advanceTimersByTimeAsync(SUGGEST_DEBOUNCE_MS);
	calls[1].answer("Check migration logs");
	calls[0].answer("Check login logs");
	await vi.advanceTimersByTimeAsync(0);
	expect(updates.map(frame => frame.candidates)).toEqual([["Check migration logs"]]);
});

it("typing cancels an outstanding suggestion and a new turn invalidates a cached result", async () => {
	const { run, calls, updates, trigger } = rig();
	await run("next_prompt_refresh", { reason: "switch" });
	await vi.advanceTimersByTimeAsync(SUGGEST_DEBOUNCE_MS);
	await run("next_prompt_draft", { empty: false });
	expect(calls[0].signal.aborted).toBe(true);
	calls[0].answer("Stale suggestion");
	await run("next_prompt_draft", { empty: true });
	await vi.advanceTimersByTimeAsync(SUGGEST_DEBOUNCE_MS);
	calls[1].answer("Review the logs");
	await vi.advanceTimersByTimeAsync(0);
	expect(updates.map(frame => frame.candidates)).toEqual([["Review the logs"]]);
	trigger("agent_start");
	trigger("agent_end");
	await vi.advanceTimersByTimeAsync(SUGGEST_DEBOUNCE_MS);
	expect(calls).toHaveLength(3);
	calls[2].answer("Check mobile");
	await vi.advanceTimersByTimeAsync(0);
});

it("filters command chips and formatting duplicates without merging C++ and C#", () => {
	const lines = [
		"1. !test",
		"- /reset",
		"$foo",
		"-> foo",
		"=> bar",
		"NONE",
		"...",
		"로그 보여줘",
		"로그보여 줘?",
		"Check C++",
		"check   C++!",
		"Check C#",
	];
	expect(cleanCandidates(lines.join("\n"))).toEqual(["로그 보여줘", "Check C++", "Check C#"]);
});

it("keeps weighted subsequence scores with repeated and reordered units", () => {
	const sent = new SentMessages([]);
	expect(sent.similarity("a b a", "b a b")).toBeCloseTo(2 / 3);
	expect(sent.similarity("a b", "a a a")).toBeCloseTo(2 / 5);
	expect(
		new SentMessages(["로그인 고쳐줘\n모바일 화면 미리보기도 같이 뽑아줘"]).isCopy("모바일 화면 미리보기도 뽑아줘"),
	).toBe(true);
});

it("keeps sensitive drafts local and cancels only the named rewrite", async () => {
	const { run, calls } = rig();
	const rewrite = (requestId: string, draft: string) => run("rewrite_prompt", { requestId, draft, system: "Rewrite" });
	expect(await rewrite("private", "secret token")).toBeNull();
	expect(calls).toHaveLength(0);
	const pending = rewrite("new", "check the diff");
	await vi.advanceTimersByTimeAsync(0);
	await run("cancel_prompt_rewrite", { requestId: "older" });
	expect(calls[0].signal.aborted).toBe(false);
	await run("cancel_prompt_rewrite", { requestId: "new" });
	expect(calls[0].signal.aborted).toBe(true);
	calls[0].answer("Late answer");
	expect(await pending).toBeNull();
});

it("coalesces 100 refreshes of the same pending reply, then allows a deliberate new request", async () => {
	const { run, calls, updates } = rig();
	for (let i = 0; i < 100; i++) {
		await run("next_prompt_refresh", { reason: "refresh" });
		await vi.advanceTimersByTimeAsync(SUGGEST_DEBOUNCE_MS);
	}
	expect(calls).toHaveLength(1);
	calls[0].answer("Check the diff\nReview coverage");
	await vi.advanceTimersByTimeAsync(0);
	expect(updates[0]?.candidates).toEqual(["Check the diff", "Review coverage"]);
	await run("next_prompt_refresh", { reason: "refresh" });
	await vi.advanceTimersByTimeAsync(SUGGEST_DEBOUNCE_MS);
	expect(calls).toHaveLength(2);
	calls[1].answer("Show test output");
	await vi.advanceTimersByTimeAsync(0);
	expect(updates.at(-1)?.candidates).toEqual(["Show test output"]);
});
