import { describe, expect, it, vi } from "vitest";
import type { RpcResponse } from "../shared/rpc-types";
import { RpcClient } from "./rpc-client";

const ok = (command: string): RpcResponse => ({ type: "response", command, success: true, data: { title: null } });

describe("RpcClient.command", () => {
	it("calls a cancellable GUI-side handler off when its caller's signal aborts, before or while it runs", async () => {
		const cancel = vi.fn();
		const { promise: answered, resolve } = Promise.withResolvers<RpcResponse>();
		const client = new RpcClient({
			send: async () => ok("stock"),
			local: () => ({ response: answered, cancel }),
		});
		const controller = new AbortController();
		const pending = client.command({ type: "regenerate_session_title" }, Number.POSITIVE_INFINITY, controller.signal);
		expect(cancel).not.toHaveBeenCalled();
		controller.abort();
		expect(cancel).toHaveBeenCalledTimes(1);
		resolve(ok("regenerate_session_title"));
		await expect(pending).resolves.toMatchObject({ command: "regenerate_session_title" });

		const early = new AbortController();
		early.abort();
		const late = vi.fn();
		const quick = new RpcClient({
			send: async () => ok("stock"),
			local: () => ({ response: Promise.resolve(ok("regenerate_session_title")), cancel: late }),
		});
		await quick.command({ type: "regenerate_session_title" }, 1_000, early.signal);
		expect(late).toHaveBeenCalledTimes(1);
	});

	it("leaves a settled handler alone when the signal aborts later", async () => {
		const cancel = vi.fn();
		const client = new RpcClient({
			send: async () => ok("stock"),
			local: () => ({ response: Promise.resolve(ok("regenerate_session_title")), cancel }),
		});
		const controller = new AbortController();
		await client.command({ type: "regenerate_session_title" }, 1_000, controller.signal);
		await Promise.resolve();
		controller.abort();
		expect(cancel).not.toHaveBeenCalled();
	});
});
