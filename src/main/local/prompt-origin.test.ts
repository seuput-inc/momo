import { afterAll, describe, expect, it, vi } from "vitest";
import { stopCore } from "../core/process";
import { localHandlerFor } from "./index";
import { handlers, noteTypedPrompt } from "./prompt-origin";
import type { LocalCommandContext } from "./types";

afterAll(() => stopCore());

function fakeCtx() {
	const request = vi.fn(async (_method: string, _params?: unknown) => ({ pending: 1 }));
	const ctx: LocalCommandContext = {
		cwd: "/repo",
		omp: { bin: "omp", version: "18.8.0", run: vi.fn() },
		send: vi.fn(async () => {
			throw new Error("stock must not be asked");
		}),
		bridge: {
			request: request as LocalCommandContext["bridge"]["request"],
			connected: true,
		},
	};
	return { ctx, request };
}

describe("prompt_origin_set", () => {
	const set = handlers.prompt_origin_set;
	if (!set) throw new Error("no prompt_origin_set handler");

	it("is served locally and hands the device and the text to the bridge", async () => {
		expect(localHandlerFor("prompt_origin_set")).toBe(set);
		const { ctx, request } = fakeCtx();
		const origin = { deviceId: "dev-1", name: "iPhone" };
		await expect(set({ type: "prompt_origin_set", origin, text: "hello" }, ctx)).resolves.toEqual({ pending: 1 });
		expect(request).toHaveBeenCalledExactlyOnceWith("prompt_origin_set", { origin, text: "hello" });
	});

	it("refuses a command that names no device or no text, before the bridge hears of it", async () => {
		const { ctx, request } = fakeCtx();
		await expect(set({ type: "prompt_origin_set", text: "hello" }, ctx)).rejects.toThrow();
		await expect(
			set({ type: "prompt_origin_set", origin: { deviceId: "", name: "iPhone" }, text: "hello" }, ctx),
		).rejects.toThrow();
		await expect(
			set({ type: "prompt_origin_set", origin: { deviceId: "d", name: "iPhone" } }, ctx),
		).rejects.toThrow();
		expect(request).not.toHaveBeenCalled();
	});
});

describe("noteTypedPrompt", () => {
	const idle = () => false;
	const running = () => true;
	const client = () => {
		const command = vi.fn(async (_command: unknown) => ({}));
		return { client: { command }, command };
	};

	it("marks a conditional prompt as a steer only when it joins a running turn", async () => {
		const { client: c, command } = client();
		await noteTypedPrompt(c, { type: "prompt", message: "start", streamingBehavior: "steer" }, idle);
		await noteTypedPrompt(c, { type: "steer", message: "how far?" }, running);
		await noteTypedPrompt(c, { type: "prompt", message: "join", streamingBehavior: "steer" }, running);
		await noteTypedPrompt(c, { type: "prompt", message: "later", streamingBehavior: "followUp" }, running);
		await noteTypedPrompt(c, { type: "follow_up", message: "after" }, running);
		await noteTypedPrompt(c, { type: "prompt", message: "fresh" }, idle);
		expect(command.mock.calls.map(([sent]) => sent)).toEqual([
			{ type: "typed_prompt", text: "start", steer: false },
			{ type: "typed_prompt", text: "how far?", steer: true },
			{ type: "typed_prompt", text: "join", steer: true },
			{ type: "typed_prompt", text: "later", steer: false },
			{ type: "typed_prompt", text: "after", steer: false },
			{ type: "typed_prompt", text: "fresh", steer: false },
		]);
	});

	it("says nothing for an agent's wrapped message, a retry or a command without text", async () => {
		const { client: c, command } = client();
		await noteTypedPrompt(
			c,
			{
				type: "steer",
				message: '<momo-agent-message from="worker">\nstatus?\n</momo-agent-message>',
			},
			running,
		);
		await noteTypedPrompt(c, { type: "abort_and_prompt", message: "again" }, running);
		await noteTypedPrompt(c, { type: "get_state" }, idle);
		expect(command).not.toHaveBeenCalled();
	});

	it("waits for a slow bridge no longer than its bound and swallows a refusal", async () => {
		// The core's answer is real I/O: only the bound's timer is faked.
		vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
		try {
			const never = vi.fn(() => new Promise<never>(() => {}));
			const slow = noteTypedPrompt({ command: never }, { type: "steer", message: "x" }, running);
			await vi.advanceTimersByTimeAsync(600);
			await expect(slow).resolves.toBeUndefined();
		} finally {
			vi.useRealTimers();
		}
		const refusing = vi.fn(async () => {
			throw new Error("Unknown bridge method: typed_prompt");
		});
		await expect(
			noteTypedPrompt({ command: refusing }, { type: "steer", message: "x" }, running),
		).resolves.toBeUndefined();
	});
});
