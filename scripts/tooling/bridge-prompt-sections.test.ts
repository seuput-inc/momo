import { describe, expect, it } from "vitest";
import {
	appendIfMissing,
	keepSectionsOnRestore,
	type PromptSectionHost,
	registerPromptSection,
	sectionContext,
	withTurnSections,
} from "../../resources/gui-bridge/prompt-sections";

class Session {
	sessionManager = { getBranch: () => [] };
	baseSystemPrompt = ["base"];
	systemPrompt = this.baseSystemPrompt;
	beforeCall = new Set<() => void>();
	listeners = new Set<(event: { type: string }) => void>();
	canRestore = true;
	scheduled = Promise.withResolvers<(() => void | Promise<void>) | undefined>();
	idle = Promise.resolve();
	waitForIdle() {
		return this.idle;
	}
	emit(type: string) {
		for (const listener of this.listeners) listener({ type });
	}
	callModel() {
		for (const hook of this.beforeCall) hook();
	}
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
		if (!this.canRestore) return false;
		// As in stock, the scheduled task may never start an agent loop.
		this.idle = this.scheduled.promise.then(async run => {
			if (!run) return;
			this.emit("agent_start");
			await run();
			this.emit("agent_end");
		});
		return true;
	}
}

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
		expect(session.restoredWith).toEqual([continuing]);
		session.scheduled.resolve(() => {
			session.callModel();
			expect(session.systemPrompt).toEqual(expected);
			// Stock can rebuild the prompt immediately before a later model call.
			session.systemPrompt = session.baseSystemPrompt = ["rebuilt"];
			session.callModel();
			expect(session.systemPrompt).toEqual(["rebuilt", "one", "two", "profile"]);
		});
		await session.waitForIdle();
		expect(session.systemPrompt).toBe(session.baseSystemPrompt);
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

	it("keeps the sections through a second agent loop until all recovery work settles", async () => {
		registerPromptSection({ on: () => {} }, "dynamic", () => "restored");
		keepSectionsOnRestore(Session.prototype);
		const session = new Session();
		await session.restoreInterruptedTurn();
		session.scheduled.resolve(() => {
			session.callModel();
			expect(session.systemPrompt).toContain("restored");
			session.emit("agent_end");
			session.emit("agent_start");
			session.systemPrompt = session.baseSystemPrompt;
			session.callModel();
			expect(session.systemPrompt).toContain("restored");
		});
		await session.waitForIdle();
		expect(session.systemPrompt).toBe(session.baseSystemPrompt);
		expect(session.beforeCall.size).toBe(0);
		expect(session.listeners.size).toBe(0);
	});

	it("leaves a new turn's prompt intact when it starts before the restore reaches idle", async () => {
		registerPromptSection({ on: () => {} }, "dynamic", () => "restored");
		keepSectionsOnRestore(Session.prototype);
		const session = new Session();
		const started = Promise.withResolvers<void>();
		const finish = Promise.withResolvers<void>();
		await session.restoreInterruptedTurn();
		session.scheduled.resolve(async () => {
			session.callModel();
			started.resolve();
			await finish.promise;
		});
		await started.promise;
		expect(session.systemPrompt).toContain("restored");
		const fresh = ["base", "new"];
		session.systemPrompt = fresh;
		session.emit("agent_start");
		session.callModel();
		expect(session.systemPrompt).toBe(fresh);
		expect(session.beforeCall.size).toBe(0);
		expect(session.listeners.size).toBe(0);
		finish.resolve();
		await session.waitForIdle();
		expect(session.systemPrompt).toBe(fresh);
	});

	it("does not carry restored sections into a queued user message in the same loop", async () => {
		const hooks: Parameters<PromptSectionHost["on"]>[1][] = [];
		let instruction = "restored";
		registerPromptSection({ on: (_event, hook) => hooks.push(hook) }, "dynamic", () => instruction);
		keepSectionsOnRestore(Session.prototype);
		const session = new Session();
		await session.restoreInterruptedTurn();
		session.scheduled.resolve(() => {
			session.callModel();
			expect(session.systemPrompt).toContain("restored");
			instruction = "queued";
			const next = hooks[0]?.({ systemPrompt: session.baseSystemPrompt }, sectionContext(session));
			session.systemPrompt = next?.systemPrompt ?? session.baseSystemPrompt;
			session.callModel();
			expect(session.systemPrompt).toContain("queued");
			expect(session.systemPrompt).not.toContain("restored");
			expect(session.beforeCall.size).toBe(0);
			expect(session.listeners.size).toBe(0);
		});
		await session.waitForIdle();
	});

	it.each(["skipped", "superseded"])("drops the %s continuation before the next turn", async outcome => {
		const host: PromptSectionHost = { on: () => {} };
		let instruction = "old profile";
		registerPromptSection(host, "dynamic", () => instruction);
		keepSectionsOnRestore(Session.prototype);
		const session = new Session();
		session.systemPrompt = ["held"];
		expect(await session.restoreInterruptedTurn()).toBe(true);
		expect(session.systemPrompt).toEqual(["held"]);
		if (outcome === "skipped") {
			session.scheduled.resolve(undefined);
			await session.waitForIdle();
			expect.soft(session.systemPrompt).toEqual(["held"]);
		}
		instruction = "new profile";
		const next = [...withTurnSections(session.baseSystemPrompt, sectionContext(session))];
		session.systemPrompt = next;
		session.emit("agent_start");
		session.callModel();
		expect.soft(session.systemPrompt).toBe(next);
		expect.soft(session.beforeCall.size).toBe(0);
		expect.soft(session.listeners.size).toBe(0);
		session.scheduled.resolve(undefined);
		await session.waitForIdle();
		expect(session.systemPrompt).toBe(next);
	});

	it("rolls back the model hook when subscription throws", async () => {
		registerPromptSection({ on: () => {} }, "dynamic", () => "profile");
		keepSectionsOnRestore(Session.prototype);
		const session = new Session();
		session.agent.subscribe = () => {
			throw new Error("cannot subscribe");
		};
		await expect(session.restoreInterruptedTurn()).rejects.toThrow("cannot subscribe");
		expect(session.beforeCall.size).toBe(0);
		expect(session.listeners.size).toBe(0);
		expect(session.systemPrompt).toBe(session.baseSystemPrompt);
	});
});
