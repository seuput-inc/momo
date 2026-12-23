import { describe, expect, it } from "vitest";
import {
	appendIfMissing,
	keepSectionsOnRestore,
	type PromptSectionHost,
	registerPromptSection,
	sectionContext,
	withTurnSections,
} from "../../resources/gui-bridge/prompt-sections";

describe("prompt assembly", () => {
	it("keeps stock bytes, line boundaries and the first spelling of an instruction", () => {
		const stock = Object.freeze(["# base\r\n- Visuals\r\nhere\r\nmore", "Never send mail."]);
		expect(appendIfMissing(stock, "- Visuals\nhere", " \t\n")).toBe(stock);
		const profile = "<profile>\r\n  값\r\n</profile>\n";
		const parts = appendIfMissing(stock, "send mail.", profile, profile.trim().replaceAll("\r\n", "\n"));
		expect(parts).toEqual([...stock, "send mail.", profile]);
		expect(appendIfMissing(parts, profile.replace("  값", "값"))).toHaveLength(parts.length + 1);
	});

	it("uses one ordered set of instructions for the prompt, inspector and restored turn", async () => {
		const hooks: Parameters<PromptSectionHost["on"]>[1][] = [];
		const host: PromptSectionHost = { on: (_event, fn) => hooks.push(fn) };
		registerPromptSection(host, "first", () => "old");
		registerPromptSection(host, "failing", () => {
			throw new Error("unavailable");
		});
		registerPromptSection(host, "second", () => "two");
		registerPromptSection(host, "first", () => "one");
		registerPromptSection(host, "copy", () => "\ntwo\n");
		let current = "profile";
		registerPromptSection(host, "dynamic", () => current);
		expect(hooks).toHaveLength(1);
		class Session {
			sessionManager = { getBranch: () => [] };
			baseSystemPrompt = ["base"];
			systemPrompt = this.baseSystemPrompt;
			beforeCall = new Set<() => void>();
			listeners = new Set<(event: { type: string }) => void>();
			canRestore = true;
			agent = {
				addBeforeModelCallHook: (hook: () => void) => {
					this.beforeCall.add(hook);
					return () => this.beforeCall.delete(hook);
				},
				subscribe: (listener: (event: { type: string }) => void) => {
					this.listeners.add(listener);
					return () => this.listeners.delete(listener);
				},
				setSystemPrompt: (parts: string[]) => {
					this.systemPrompt = parts;
				},
			};
			restoredWith: unknown[] = [];
			async restoreInterruptedTurn(...args: unknown[]) {
				this.restoredWith = args;
				return this.canRestore;
			}
		}
		const session = new Session();
		const ctx = sectionContext(session);
		const expected = ["base", "one", "two", "profile"];
		expect(hooks[0]?.({ systemPrompt: session.baseSystemPrompt }, ctx)?.systemPrompt).toEqual(expected);
		expect(hooks[0]?.({ systemPrompt: expected }, ctx)).toBeUndefined();
		const assembled = withTurnSections(session.baseSystemPrompt, ctx);
		expect(assembled).toEqual(expected);
		expect(withTurnSections([...session.baseSystemPrompt], ctx)).toBe(assembled);
		expect(withTurnSections(session.baseSystemPrompt, sectionContext(new Session()))).not.toBe(assembled);
		session.baseSystemPrompt[0] = "new";
		expect(withTurnSections(session.baseSystemPrompt, ctx)[0]).toBe("new");
		session.baseSystemPrompt[0] = "base";
		keepSectionsOnRestore(Session.prototype);
		// omp 19.6 passes the subagents that go on as background jobs; the wrapper hands them on.
		const continuing = { call_task: ["Worker"] };
		await (session.restoreInterruptedTurn as (continuing: unknown) => Promise<boolean>)(continuing);
		expect(session.systemPrompt).toEqual(expected);
		expect(session.restoredWith).toEqual([continuing]);
		// Newer stock reconciles the base after scheduling a restore, just before each model call.
		for (const base of ["base", "rebuilt"]) {
			session.systemPrompt = session.baseSystemPrompt = [base];
			for (const hook of session.beforeCall) hook();
			expect(session.systemPrompt).toEqual([base, "one", "two", "profile"]);
		}
		for (const listener of session.listeners) listener({ type: "agent_end" });
		expect(session.beforeCall.size).toBe(0);
		expect(session.listeners.size).toBe(0);
		session.canRestore = false;
		session.systemPrompt = ["held"];
		expect(await session.restoreInterruptedTurn()).toBe(false);
		expect(session.systemPrompt).toEqual(["held"]);
		expect(session.beforeCall.size).toBe(0);
		expect(session.listeners.size).toBe(0);
		session.baseSystemPrompt = ["base"];
		current = "changed";
		expect(withTurnSections(session.baseSystemPrompt, ctx)).toEqual(["base", "one", "two", "changed"]);
	});
});
