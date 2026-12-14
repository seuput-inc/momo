import { appendFileSync, existsSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import http from "node:http";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { describe, type ExpectStatic, it } from "vitest";
import { IMAGE_MODEL_REFUSED, SUBSCRIPTION_IMAGE_MODEL } from "../../resources/gui-bridge/image-subscription-core";
import { fakeAgent, onCleanup, sse, startOmp, startProvider, toolCall } from "./bridge-todo-stock-rig";
import { INSTALLED_OMP as omp } from "./test-bridge-probe";

/**
 * The installed omp uses a simulated host and no paid service. The agent has an
 * image model reachable with an API key (`paid/img`, the billed path) and no ChatGPT login. Stock alone would generate
 * on `paid/img`; with the bridge and no Momo pool, a call without `model` runs on the subscription model only and fails, and a call
 * naming `paid/img` is refused. Either way the paid endpoint never receives a generation request.
 *
 * Every case owns its omp, providers and folders and runs beside the others, with its own `expect`.
 */

/** An image endpoint that counts what reaches it and fails every request. */
async function startPaidImages(): Promise<{ url: string; hits: string[] }> {
	const hits: string[] = [];
	const server = http.createServer((req, res) => {
		// Stock probes local providers at startup. Only exempt known, read-only discovery routes.
		const discovery = [
			"/v1/models",
			"/",
			"/.well-known/serviceinfo",
			"/live",
			"/v1/cluster/auth",
			"/v1/system/info",
			"/version",
		];
		if (req.method !== "GET" || !discovery.includes(req.url ?? "")) hits.push(`${req.method} ${req.url}`);
		req.resume();
		res.writeHead(500, { "content-type": "application/json" });
		res.end(JSON.stringify({ error: { message: "paid endpoint reached" } }));
	});
	const listening = Promise.withResolvers<void>();
	server.listen(0, "127.0.0.1", listening.resolve);
	await listening.promise;
	onCleanup(() => {
		server.closeAllConnections();
		const closed = Promise.withResolvers<void>();
		server.close(() => closed.resolve());
		return closed.promise;
	});
	return { url: `http://127.0.0.1:${(server.address() as { port: number }).port}/v1`, hits };
}

/** Use the image tool directly or through the mounted transport advertised by this omp. */
function imageCall(firstRequest: string, args: Record<string, unknown>): unknown[] {
	const tools = (JSON.parse(firstRequest) as { tools?: Array<{ function?: { name?: string } }> }).tools ?? [];
	if (tools.some(tool => tool.function?.name === "generate_image")) return toolCall("generate_image", args);
	const content = JSON.stringify(args);
	if (firstRequest.includes("# Tool Commands"))
		return toolCall("bash", { command: `generate_image - <<'JSON'\n${content}\nJSON` });
	return toolCall("write", { path: "xd://generate_image", content });
}

async function run(
	expect: ExpectStatic,
	args: Record<string, unknown>,
	answer?: string,
	mode?: "write" | "always-ask",
) {
	const paid = await startPaidImages();
	const provider = await startProvider((step, body) =>
		step === 1 ? sse(imageCall(body, args), "tool_calls") : sse([{ content: "DONE" }], "stop"),
	);
	const agent = fakeAgent(provider.url);
	appendFileSync(
		join(agent.agentDir, "models.yml"),
		`  paid:\n    baseUrl: ${paid.url}\n    apiKey: y\n    api: openai-completions\n    models:\n      - id: img\n        name: img\n        api: openai-images\n        reasoning: false\n        cost: { input: 1, output: 1, cacheRead: 0, cacheWrite: 0 }\n`,
	);
	// The image role names the paid model, as a user's config or an inherited one could: stock alone generates there.
	writeFileSync(
		join(agent.agentDir, "config.yml"),
		"generate_image:\n  enabled: true\nmodelRoles:\n  image: paid/img\n" +
			(mode
				? `tools:\n  approvalMode: ${mode}\n  approval:\n    bash: allow\n    write: allow\n    generate_image: allow\n`
				: ""),
	);
	const session = await startOmp({
		...agent,
		model: "fake/m1",
		bridge: resolve("resources/gui-bridge/index.ts"),
		hostTools: answer
			? {
					momo_generate_image: {
						description: "Generate an image",
						parameters: { type: "object", properties: { prompt: { type: "string" } } },
						answer,
					},
				}
			: undefined,
		assert: expect,
	});
	await session.turn("Draw a cat");
	return {
		next: provider.bodies[1] ?? "",
		frames: session.frames,
		paidHits: paid.hits,
		calls: session.frames.filter(f => f.type === "host_tool_call"),
	};
}

describe.skipIf(!existsSync(omp)).concurrent("image pool and subscription fallback on stock omp", () => {
	it("runs a call without a model on the subscription model and never falls through to a paid one", async ({
		expect,
	}) => {
		const { next, paidHits } = await run(expect, { subject: "a cat" });
		expect(paidHits).toEqual([]);
		expect(next).toContain(SUBSCRIPTION_IMAGE_MODEL);
		expect(next).not.toContain("paid/img");
	}, 180_000);

	it("refuses a call that names another image model", async ({ expect }) => {
		const { next, paidHits } = await run(expect, { subject: "a cat", model: "paid/img" });
		expect(paidHits).toEqual([]);
		expect(next).toContain(IMAGE_MODEL_REFUSED.slice(0, 60));
	}, 180_000);

	it("routes an approved stock edit through the host once and returns its inline image", async ({ expect }) => {
		const path = join(mkdtempSync(join(tmpdir(), "momo-image-")), "new.png");
		onCleanup(() => rmSync(dirname(path), { recursive: true, force: true }));
		const data = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
		const bytes = Buffer.from(data, "base64");
		writeFileSync(path, bytes);
		const { next, paidHits, calls, frames } = await run(
			expect,
			{
				subject: "a cat",
				changes: ["green eyes"],
				input: [{ path: "cat.png" }],
				aspect_ratio: "3:2",
				image_size: "1536x1024",
			},
			JSON.stringify({
				path,
				model: "gemini-4-neon",
				accountId: "test",
				provider: "antigravity-cli",
				backend: { kind: "omp" },
				bytes: bytes.length,
				width: 1,
				height: 1,
				mimeType: "image/png",
			}),
			"write",
		);
		expect(paidHits).toEqual([]);
		expect(calls).toMatchObject([
			{
				toolName: "momo_generate_image",
				arguments: {
					prompt: "a cat\nEdit: green eyes",
					reference_images: ["cat.png"],
					aspect_ratio: "3:2",
					size: "1536x1024",
					model: "@stock",
				},
			},
		]);
		expect(next).toContain("new.png");
		// A shell-mounted tool re-encodes its outer PNG. Its nested card
		// receives only the original image and metadata under inner details.
		const end = frames.find(f => f.type === "tool_execution_end");
		expect(end?.result).toMatchObject({
			content: expect.arrayContaining([
				expect.objectContaining({ type: "image", data: expect.stringMatching(/^iVBOR/), mimeType: "image/png" }),
			]),
		});
		const details = { provider: "antigravity-cli", images: [{ data, mimeType: "image/png", size: "1x1" }] };
		if (end?.toolName === "bash") {
			expect(end.result?.details).toMatchObject({ toolCommands: [{ tool: "generate_image", inner: details }] });
		} else if (end?.toolName === "generate_image") {
			expect(end.result?.details).toMatchObject(details);
		}
	}, 180_000);
	it("preserves the stock ChatGPT pin when the host reports an empty pool", async ({ expect }) => {
		const { next, paidHits, calls } = await run(
			expect,
			{ subject: "a cat" },
			JSON.stringify({ useSubscription: true }),
			"always-ask",
		);
		expect(calls).toHaveLength(1);
		expect(paidHits).toEqual([]);
		expect(next).toContain(SUBSCRIPTION_IMAGE_MODEL);
	}, 180_000);

	it("never retries a pool failure with stock or a billed fallback", async ({ expect }) => {
		const { next, paidHits, calls } = await run(
			expect,
			{ subject: "a cat", model: "gpt-6.3-astra" },
			JSON.stringify({}),
		);
		expect(paidHits).toEqual([]);
		expect(calls).toMatchObject([{ toolName: "momo_generate_image", arguments: { model: "gpt-6.3-astra" } }]);
		expect(next).toContain("Momo returned no image path.");
		expect(next).not.toContain(SUBSCRIPTION_IMAGE_MODEL);
	}, 180_000);
	it("keeps a legacy explicit subscription pin on ChatGPT", async ({ expect }) => {
		const { next, paidHits, calls } = await run(
			expect,
			{ subject: "a cat", model: SUBSCRIPTION_IMAGE_MODEL },
			JSON.stringify({}),
		);
		expect(paidHits).toEqual([]);
		expect(calls).toEqual([]);
		expect(next).toContain(SUBSCRIPTION_IMAGE_MODEL);
	}, 180_000);
});
