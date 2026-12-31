import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it, vi } from "vitest";
import { install } from "../../resources/gui-bridge/image-subscription";
import { IMAGE_MODEL_REFUSED, SUBSCRIPTION_IMAGE_MODEL } from "../../resources/gui-bridge/image-subscription-core";

vi.mock("../../resources/gui-bridge/health", () => ({ guard: () => ({}) }));

const HOST = "momo_generate_image";

function approved(cwd: string, enabled: boolean, answer: (paths: string[]) => object) {
	const original = vi.fn(
		async (_input: Record<string, unknown>, _ctx: { toolCallId: string }): Promise<unknown> => "stock",
	);
	const media = { name: "media", invoke: original };
	const secondApproval = vi.fn(() => {
		throw new Error("A second permission gate ran");
	});
	const rpc = vi.fn(async (_id: string, input: { reference_images: string[] }) => ({
		content: [{ type: "text", text: JSON.stringify(answer(input.reference_images)) }],
	}));
	const session = {
		hasRpcHostTool: (name: string) => name === HOST,
		getEnabledToolNames: () => (enabled ? ["eval", HOST] : ["eval"]),
		getEvalPreludes: () => [media],
		getToolForEvalBridge: secondApproval,
		getToolByName: (name: string) =>
			name === HOST ? { execute: secondApproval, tool: { execute: rpc } } : undefined,
	};
	const on = vi.fn();
	install({
		pi: { MAIN_AGENT_ID: "main", AgentRegistry: { global: () => new Map([["main", { session }]]) } },
		on,
	} as never);
	const hook = on.mock.calls[0][1];
	const run = (input: Record<string, unknown>, kind = "main") => {
		hook({ toolName: "eval", input: {} }, { agent: { id: "main", kind }, cwd });
		return media.invoke(input, { toolCallId: "call" });
	};
	return { original, secondApproval, rpc, run };
}

describe("the approved media image write", () => {
	it("passes raw and data-URL inputs intact to the RPC executor, cleans them up and previews the result", async () => {
		const cwd = mkdtempSync(join(tmpdir(), "image-subscription-"));
		try {
			const data = "iVBORw0KGgo=";
			const mimeType = "image/png";
			const path = join(cwd, "new.png");
			const bytes = Buffer.from(data, "base64");
			writeFileSync(path, bytes);
			let references: string[] = [];
			const { run, original, rpc, secondApproval } = approved(cwd, true, paths => {
				references = paths;
				expect(paths.map(p => readFileSync(p))).toEqual([bytes, bytes]);
				return {
					path,
					bytes: bytes.length,
					mimeType,
					width: 32,
					height: 64,
					provider: "antigravity-cli",
					backend: { kind: "omp" },
					model: "gemini-4-neon",
				};
			});
			const result = await run({ op: "image.edit", args: [[{ data }, `data:${mimeType};base64,${data}`], "cat"] });
			expect(references.some(p => existsSync(p))).toBe(false);
			expect(secondApproval).not.toHaveBeenCalled();
			expect(original).not.toHaveBeenCalled();
			expect(rpc).toHaveBeenCalledTimes(1);
			expect(result).toMatchObject({
				content: [
					{ type: "text", text: expect.stringContaining(path) },
					{ type: "image", data, mimeType },
				],
				details: {
					provider: "antigravity-cli",
					files: [{ path, size: bytes.length, contentType: mimeType, width: 32, height: 64 }],
				},
			});
		} finally {
			rmSync(cwd, { recursive: true, force: true });
		}
	});

	it.each([true, false])(
		"keeps one approval and the ChatGPT fallback for an empty or disabled pool (enabled %s)",
		async enabled => {
			const { run, original, rpc, secondApproval } = approved(".", enabled, () => ({ useSubscription: true }));
			expect(await run({ op: "image.gen", args: ["a cat"] })).toBe("stock");
			expect(secondApproval).not.toHaveBeenCalled();
			expect(rpc).toHaveBeenCalledTimes(enabled ? 1 : 0);
			expect(original.mock.calls[0][0]).toEqual({
				op: "image.gen",
				args: [],
				kwargs: { prompt: "a cat", model: SUBSCRIPTION_IMAGE_MODEL },
			});
		},
	);

	it("routes file objects and Python keywords through the enabled pool exactly once per call", async () => {
		const { run, rpc } = approved(".", true, () => ({ useSubscription: true }));
		const input = {
			op: "image.edit",
			args: [{ path: "cat.png", size: 5 }],
			kwargs: { prompt: "cat", aspect_ratio: "2:3", references: ["eyes.png"] },
		};
		await run(input);
		await run(input);
		expect(rpc).toHaveBeenCalledTimes(2);
		expect(rpc.mock.calls[0][1]).toMatchObject({
			prompt: "cat",
			aspect_ratio: "2:3",
			reference_images: ["cat.png", "eyes.png"],
		});
	});
	it("leaves other media calls alone and never runs a hosted image transform", async () => {
		const { run, original, rpc } = approved(".", true, () => ({}));
		const input = { op: "speech.speak", args: ["hi"] };
		expect(await run(input)).toBe("stock");
		expect(original.mock.calls[0][0]).toBe(input);
		await expect(run({ op: "image.upscale", args: ["cat.png"] })).rejects.toThrow();
		await expect(run({ op: "image.edit", args: ["cat.png", "cat", { mask: "mask.png" }] })).rejects.toThrow();
		await expect(run({ op: "image.edit", args: [[], "cat"] })).rejects.toThrow("reference image");
		for (const op of ["job.run", "job.submit"]) {
			await expect(run({ op, args: ["fal/image", { prompt: "cat" }] })).rejects.toThrow();
		}
		expect(original).toHaveBeenCalledTimes(1);
		expect(rpc).not.toHaveBeenCalled();
	});
	it("pins subagents and rejects billed selectors even in keyword options", async () => {
		const { run, original, rpc } = approved(".", true, () => ({}));
		await run({ op: "image.gen", args: ["cat"] }, "sub");
		expect(original.mock.calls[0][0]).toMatchObject({ kwargs: { model: SUBSCRIPTION_IMAGE_MODEL } });
		await expect(run({ op: "image.gen", args: ["cat"], kwargs: { model: "paid/img" } }, "sub")).rejects.toThrow(
			IMAGE_MODEL_REFUSED,
		);
		expect(original).toHaveBeenCalledTimes(1);
		expect(rpc).not.toHaveBeenCalled();
	});
});
