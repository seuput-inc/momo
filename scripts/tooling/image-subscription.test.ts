import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it, vi } from "vitest";
import { install } from "../../resources/gui-bridge/image-subscription";
import { SUBSCRIPTION_IMAGE_MODEL } from "../../resources/gui-bridge/image-subscription-core";

vi.mock("../../resources/gui-bridge/health", () => ({ guard: () => ({}) }));

const HOST = "momo_generate_image";

function approved(cwd: string, enabled: boolean, answer: (paths: string[]) => object) {
	const original = vi.fn(async (_id: string, _input: Record<string, unknown>): Promise<unknown> => "stock");
	const tool = { execute: original };
	const secondApproval = vi.fn(() => {
		throw new Error("A second permission gate ran");
	});
	const rpc = vi.fn(async (_id: string, input: { reference_images: string[] }) => ({
		content: [{ type: "text", text: JSON.stringify(answer(input.reference_images)) }],
	}));
	const session = {
		hasRpcHostTool: (name: string) => name === HOST,
		getEnabledToolNames: () => (enabled ? ["generate_image", HOST] : ["generate_image"]),
		getToolForEvalBridge: secondApproval,
		getToolByName: (name: string) => (name === HOST ? { execute: secondApproval, tool: { execute: rpc } } : { tool }),
	};
	const on = vi.fn();
	install({
		pi: { MAIN_AGENT_ID: "main", AgentRegistry: { global: () => new Map([["main", { session }]]) } },
		on,
	} as never);
	const hook = on.mock.calls[0][1];
	const run = (input: Record<string, unknown>) => {
		hook({ toolName: "generate_image", input }, { agent: { kind: "main" }, cwd });
		return tool.execute("call", input);
	};
	return { original, secondApproval, rpc, run };
}

describe("the approved generate_image write", () => {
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
			const result = await run({ subject: "cat", input: [{ data }, { data: `data:${mimeType};base64,${data}` }] });
			expect(references.some(p => existsSync(p))).toBe(false);
			expect(secondApproval).not.toHaveBeenCalled();
			expect(original).not.toHaveBeenCalled();
			expect(rpc).toHaveBeenCalledTimes(1);
			expect(result).toMatchObject({
				content: [
					{ type: "text", text: expect.stringContaining(path) },
					{ type: "image", data, mimeType },
				],
				details: { provider: "antigravity-cli", imagePaths: [path], images: [{ size: "32x64", data, mimeType }] },
			});
		} finally {
			rmSync(cwd, { recursive: true, force: true });
		}
	});

	it.each([true, false])(
		"keeps one approval and the ChatGPT fallback for an empty or disabled pool (enabled %s)",
		async enabled => {
			const { run, original, rpc, secondApproval } = approved(".", enabled, () => ({ useSubscription: true }));
			expect(await run({ subject: "a cat" })).toBe("stock");
			expect(secondApproval).not.toHaveBeenCalled();
			expect(rpc).toHaveBeenCalledTimes(enabled ? 1 : 0);
			expect(original.mock.calls[0][1]).toEqual({ subject: "a cat", model: SUBSCRIPTION_IMAGE_MODEL });
		},
	);
});
