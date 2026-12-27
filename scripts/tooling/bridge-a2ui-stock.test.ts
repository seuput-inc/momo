import { type ChildProcessWithoutNullStreams, spawn } from "node:child_process";
import { chmodSync, existsSync, mkdirSync, mkdtempSync, realpathSync, writeFileSync } from "node:fs";
import * as http from "node:http";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { afterAll, describe, expect, it } from "vitest";
import { A2UI_ANSWER_FIELD, a2uiMarkerToolCallId } from "../../resources/gui-bridge/modes/a2ui-contracts";
import { GuiBridgeClient, newBridgeAddress, removeBridgeAddress } from "./bridge-client";
import { configDirName, OMP_COMMAND, INSTALLED_OMP as omp, runStock, stockSource } from "./test-bridge-probe";
import { removeWhenFree } from "./test-folders";

/**
 * The `momo_ui` tool on the installed stock omp (docs/design/a2ui.md §8, unit 1's first tests):
 * - stock's JSON-Schema validator over the merged A2UI schema, with the core's own rules, agrees with every one of
 *   A2UI's own v1.0 test cases (src/shared/a2ui-spec-cases.json) and terminates on its recursive refs;
 * - with the real bridge and a scripted OpenAI-compatible provider on loopback (no credentials, no model spend): the main
 *   agent is offered the tool; a surface without an event button returns at once; one with it raises one stock `form`
 *   request carrying the marker, and the answer, a dismissal and Stop each end the call as the design says; a refused
 *   call raises no request.
 */

describe.skipIf(!stockSource("pi-ai", "utils/schema/json-schema-validator.ts"))(
	"A2UI messages on stock's validator",
	() => {
		it("agree with A2UI's own v1.0 test cases, and the tool description's example is valid", () => {
			const validator = stockSource("pi-ai", "utils/schema/json-schema-validator.ts");
			const verdicts = runStock<{ disagree: string[]; total: number; example: unknown[] }>(`
			import cases from ${JSON.stringify(resolve("src/shared/a2ui-spec-cases.json"))};
			import { a2uiToolDescription, checkA2uiMessages, checkA2uiCall } from ${JSON.stringify(resolve("resources/gui-bridge/modes/a2ui-core.ts"))};
			import { validateJsonSchemaValue } from ${JSON.stringify(validator)};
			const BASIC = "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json";
			const OURS = "https://github.com/seuput-inc/momo/a2ui/v1";
			const disagree = [];
			for (const c of cases.cases) {
				// Momo's catalog stands in for the basic one the cases name.
				const messages = (Array.isArray(c.data) ? c.data : [c.data]).map(m => JSON.parse(JSON.stringify(m).replaceAll(BASIC, OURS)));
				const valid = checkA2uiMessages(messages, validateJsonSchemaValue).length === 0;
				if (valid !== c.valid) disagree.push(c.file + ": " + c.description);
			}
			const example = JSON.parse(a2uiToolDescription().split("\\nExample: ")[1]);
			console.log(JSON.stringify({ disagree, total: cases.cases.length, example: checkA2uiCall(example, [], validateJsonSchemaValue).errors }));
		`);
			expect(verdicts.total).toBe(106);
			expect(verdicts.disagree).toEqual([]);
			expect(verdicts.example).toEqual([]);
		});

		it("checks nested function arguments against Momo's catalog while keeping @index and Unicode ids", () => {
			const validator = stockSource("pi-ai", "utils/schema/json-schema-validator.ts");
			const results = runStock<Record<string, boolean>>(`
			import { checkA2uiMessages } from ${JSON.stringify(resolve("resources/gui-bridge/modes/a2ui-core.ts"))};
			import { validateJsonSchemaValue } from ${JSON.stringify(validator)};
			const valid = component => checkA2uiMessages([{
				version: "1.0", updateComponents: { surfaceId: "s", components: [{ id: "금액", ...component }] },
			}], validateJsonSchemaValue).length === 0;
			const amount = args => ({ component: "Text", text: { "@call": "formatCurrency", args } });
			console.log(JSON.stringify({
				index: valid(amount({ value: { "@call": "@index" }, currency: "KRW" })),
				stringLiteral: valid(amount({ value: "12", currency: "USD" })),
				noCurrency: valid(amount({ value: 10 })),
				noText: valid({ component: "Text" }),
				unknown: valid({ component: "Video", url: "clip.mp4" }),
			}));
		`);
			expect(results).toEqual({
				index: true,
				stringLiteral: false,
				noCurrency: false,
				noText: false,
				unknown: false,
			});
		});

		it("take Momo's display components and refuse what their schema does not allow", () => {
			const validator = stockSource("pi-ai", "utils/schema/json-schema-validator.ts");
			const paths = runStock<{ ok: unknown[]; refused: string[] }>(`
			import { checkA2uiMessages } from ${JSON.stringify(resolve("resources/gui-bridge/modes/a2ui-core.ts"))};
			import { validateJsonSchemaValue } from ${JSON.stringify(validator)};
			const surface = components => [{ version: "1.0", createSurface: { surfaceId: "s", catalogId: "https://github.com/seuput-inc/momo/a2ui/v1", components } }];
			const ok = checkA2uiMessages(surface([
				{ id: "root", component: "Column", children: ["b", "p", "s", "t", "c", "n"] },
				{ id: "b", component: "Badge", label: "Shipped", tone: "success" },
				{ id: "p", component: "Progress", value: { "@path": "/done" }, max: 8, label: "Tests" },
				{ id: "s", component: "Stat", label: "Builds", value: "1,204", delta: "+12%", tone: "success" },
				{ id: "t", component: "Table", columns: [{ key: "a", label: "A", align: "end" }], rows: [{ a: 1 }], compact: true },
				{ id: "c", component: "Code", code: "bun run build", language: "bash", copyable: false },
				{ id: "n", component: "Callout", tone: "tip", title: "Tip", body: "Run it twice." },
			]), validateJsonSchemaValue);
			const refused = [
				{ id: "root", component: "Badge", label: "x", tone: "pink" },
				{ id: "root", component: "Progress", value: 1, max: 0 },
				{ id: "root", component: "Table", columns: [{ key: "a", label: "A", align: "left" }], rows: [] },
				{ id: "root", component: "Table", columns: [], rows: [] },
				{ id: "root", component: "Callout", tone: "note", body: "x" },
			].map(component => checkA2uiMessages(surface([component]), validateJsonSchemaValue).length > 0 ? "refused" : component.component);
			console.log(JSON.stringify({ ok, refused }));
		`);
			expect(paths.ok).toEqual([]);
			expect(paths.refused).toEqual(["refused", "refused", "refused", "refused", "refused"]);
		});

		it("validate the rich components and require exactly one complete Diff input", () => {
			const validator = stockSource("pi-ai", "utils/schema/json-schema-validator.ts");
			const failures = runStock<unknown[]>(`
			import { checkA2uiMessages } from ${JSON.stringify(resolve("resources/gui-bridge/modes/a2ui-core.ts"))};
			import { validateJsonSchemaValue } from ${JSON.stringify(validator)};
			const errors = props => checkA2uiMessages([{
				version: "1.0", createSurface: { surfaceId: "s", components: [{ id: "root", ...props }] },
			}], validateJsonSchemaValue);
			const bound = { "@path": "/value" };
			const valid = [
				{ component: "Diagram", kind: "mermaid", source: "graph LR; A-->B", caption: bound },
				{ component: "Diagram", kind: "svg", source: "<svg/>" },
				{ component: "File", path: "report.pdf", label: bound },
				{ component: "Media", url: "clip.mp4", kind: "video", description: bound },
				{ component: "Media", url: "tone.wav" },
				{ component: "Diff", before: "", after: "hello", path: "a.ts", language: "ts" },
				{ component: "Diff", patch: "+hello" },
				{ component: "Diff", diff: "-hello" },
				{ component: "ImageCompare", before: "/a.png", after: "b.png", afterLabel: bound, initialPosition: 0, fit: "cover" },
				{ component: "Gallery", images: [{ url: "a.png", caption: bound }, { url: "b.png" }], layout: "carousel" },
				{ component: "Accordion", items: [{ title: bound, child: "log", badge: "3", tone: "warning", open: true }] },
				{ component: "KeyValue", items: [{ label: "Commit", value: bound, code: true, tone: "success" }] },
				{ component: "Steps", items: [{ title: "Build", status: "active", detail: bound, time: "2 min" }] },
				{ component: "FileTree", files: [{ path: "src/a.ts", status: "added", note: bound }], collapsed: true },
				{ component: "Stat", label: "Tests", value: "12", trend: [1, 2.5] },
				{ component: "Stat", label: "Tests", value: "12", trend: bound },
			];
			const invalid = [
				{ component: "Diagram", kind: "html", source: "<script/>" },
				{ component: "Diagram", source: "<svg/>" },
				{ component: "Diagram", kind: "svg", source: bound },
				{ component: "File", path: bound },
				{ component: "Media", url: bound },
				{ component: "Media", url: "tone.wav", kind: "image" },
				{ component: "ImageCompare", before: "a.png" },
				{ component: "ImageCompare", before: "a.png", after: bound },
				{ component: "ImageCompare", before: "a.png", after: "b.png", initialPosition: 101 },
				{ component: "Gallery", images: [] },
				{ component: "Gallery", images: Array(25).fill({ url: "a.png" }) },
				{ component: "Gallery", images: [{ url: bound }] },
				{ component: "Accordion", items: [{ title: "Log" }] },
				{ component: "KeyValue", items: [{ label: "Commit" }] },
				{ component: "Steps", items: [{ title: "Build", status: "running" }] },
				{ component: "FileTree", files: [{ path: "a.ts", size: 3 }] },
				{ component: "Stat", label: "Tests", value: "12", trend: [1] },
				...[
					{}, { before: "" }, { after: "" }, { before: "", patch: "+" }, { after: "", diff: "+" },
					{ patch: "+", diff: "+" }, { before: "", after: "", patch: "+" }, { patch: bound },
					{ before: bound, after: "" }, { before: "", after: false }, { patch: "+", path: bound },
				].map(fields => ({ component: "Diff", ...fields })),
			];
			console.log(JSON.stringify([...valid.flatMap(errors), ...invalid.filter(props => !errors(props).length)]));
		`);
			expect(failures).toEqual([]);
		});

		it("take the 3D model viewer with its props and refuse a bound url or a prop of another type", () => {
			const validator = stockSource("pi-ai", "utils/schema/json-schema-validator.ts");
			const verdicts = runStock<{ ok: unknown[]; refused: string[] }>(`
			import { checkA2uiMessages } from ${JSON.stringify(resolve("resources/gui-bridge/modes/a2ui-core.ts"))};
			import { validateJsonSchemaValue } from ${JSON.stringify(validator)};
			const surface = components => [{ version: "1.0", createSurface: { surfaceId: "s", catalogId: "https://github.com/seuput-inc/momo/a2ui/v1", components } }];
			const model = { id: "root", component: "Model3D", url: "/m/hero.glb" };
			const ok = [
				model,
				{ ...model, description: { "@path": "/caption" }, height: 480, autoRotate: true, showGrid: true, wireframe: false, animation: "Walk", weight: 1 },
				{ ...model, url: "/m/hero.fbx", renderMode: "unlit", showAxes: true, showBounds: true, showSkeleton: true, showStats: true, background: "checker" },
				...["pbr", "unlit", "wireframe", "normals"].map(renderMode => ({ ...model, renderMode })),
				...["dark", "light", "checker"].map(background => ({ ...model, background })),
				...["obj", "fbx", "stl", "ply", "dae", "gltf"].map(suffix => ({ ...model, url: "/m/hero." + suffix })),
				{ ...model, animation: true },
				{ ...model, animation: false },
				{ ...model, height: 1 },
				{ ...model, height: 99999 },
			].flatMap(component => checkA2uiMessages(surface([component]), validateJsonSchemaValue));
			const refused = [
				{ id: "root", component: "Model3D" },
				{ ...model, url: { "@path": "/secret" } },
				{ ...model, url: "/m/hero.mtl" },
				{ ...model, height: "tall" },
				{ ...model, autoRotate: "yes" },
				{ ...model, showGrid: 1 },
				{ ...model, wireframe: { "@path": "/w" } },
				{ ...model, animation: 3 },
				{ ...model, animation: { "@path": "/clip" } },
				{ ...model, renderMode: "toon" },
				{ ...model, background: { "@path": "/bg" } },
				{ ...model, showAxes: "yes" },
				{ ...model, showBounds: 1 },
				{ ...model, showSkeleton: { "@path": "/s" } },
				{ ...model, showStats: "on" },
				{ ...model, camera: "top" },
			].map(component => {
				const errors = checkA2uiMessages(surface([component]), validateJsonSchemaValue);
				return errors.length > 0 ? errors[0].path.split("/").pop() : "accepted";
			});
			console.log(JSON.stringify({ ok, refused }));
		`);
			expect(verdicts.ok).toEqual([]);
			expect(verdicts.refused).toEqual([
				"url",
				"url",
				"url",
				"height",
				"autoRotate",
				"showGrid",
				"wireframe",
				"animation",
				"animation",
				"renderMode",
				"background",
				"showAxes",
				"showBounds",
				"showSkeleton",
				"showStats",
				"camera",
			]);
		});
	},
);

type Frame = { type: string; [key: string]: unknown };
type ToolStep = { tool: string; args: Record<string, unknown> };
type Step = { text: string } | ToolStep;

interface ProviderRequest {
	tools: string[];
	uiTool?: string;
	toolResults: string[];
}

function sse(chunks: unknown[]): string {
	return `${chunks.map(chunk => `data: ${JSON.stringify(chunk)}\n\n`).join("")}data: [DONE]\n\n`;
}

function completion(step: Step, tools: string[]): string {
	const base = { id: "c1", object: "chat.completion.chunk", created: 1, model: "m1" };
	const usage = { prompt_tokens: 1000, completion_tokens: 100, total_tokens: 1100 };
	if ("text" in step) {
		return sse([
			{ ...base, choices: [{ index: 0, delta: { role: "assistant", content: step.text }, finish_reason: null }] },
			{ ...base, choices: [{ index: 0, delta: {}, finish_reason: "stop" }], usage },
		]);
	}
	const name = tools.find(tool => tool === step.tool || tool.endsWith(`_${step.tool}`)) ?? step.tool;
	const call = { index: 0, id: `call_${Math.random().toString(36).slice(2, 8)}`, type: "function" };
	return sse([
		{
			...base,
			choices: [
				{
					index: 0,
					delta: {
						role: "assistant",
						tool_calls: [{ ...call, function: { name, arguments: JSON.stringify(step.args) } }],
					},
					finish_reason: null,
				},
			],
		},
		{ ...base, choices: [{ index: 0, delta: {}, finish_reason: "tool_calls" }], usage },
	]);
}

function textOf(content: unknown): string {
	if (typeof content === "string") return content;
	if (Array.isArray(content)) return content.map(part => textOf((part as { text?: unknown }).text ?? "")).join("");
	return "";
}

/** Each user prompt names the momo_ui call to make; after its result the model ends the turn with "done". */
async function startProvider(calls: Record<string, ToolStep>) {
	const requests: ProviderRequest[] = [];
	const server = http.createServer((req, res) => {
		let body = "";
		req.on("data", chunk => {
			body += chunk;
		});
		req.on("end", () => {
			// A newer omp first lists the provider's models (`GET /v1/models`, no body); this one serves chat only.
			if (req.method !== "POST") {
				res.writeHead(404).end();
				return;
			}
			const parsed = JSON.parse(body) as {
				messages: Array<{ role: string; content: unknown }>;
				tools?: Array<{ function?: { name?: string } }>;
			};
			const tools = (parsed.tools ?? []).map(tool => tool.function?.name ?? "");
			const last = parsed.messages.findLast(
				m => m.role === "tool" || (m.role === "user" && textOf(m.content).includes("a2ui-case ")),
			);
			requests.push({
				tools,
				uiTool: JSON.stringify(parsed.tools?.find(tool => tool.function?.name === "momo_ui")),
				toolResults: parsed.messages.filter(m => m.role === "tool").map(m => textOf(m.content)),
			});
			res.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-cache" });
			// The prompt names its case (`a2ui-case <name>`); what else rides the user message does not matter.
			const named = last?.role === "user" ? /a2ui-case (\w+)/.exec(textOf(last.content))?.[1] : undefined;
			const step = named ? calls[named] : undefined;
			res.end(completion(step ?? { text: "done" }, tools));
		});
	});
	await new Promise<void>(done => server.listen(0, "127.0.0.1", done));
	const { port } = server.address() as { port: number };
	return {
		url: `http://127.0.0.1:${port}/v1`,
		requests,
		close: () => {
			server.closeAllConnections();
			return new Promise<void>(done => server.close(() => done()));
		},
	};
}

const cleanups: Array<() => Promise<void> | void> = [];
afterAll(async () => {
	for (const cleanup of cleanups.reverse()) await cleanup();
});

async function startOmp(providerUrl: string, config?: string) {
	const isolated = mkdtempSync(join(tmpdir(), "momo-a2ui-"));
	chmodSync(isolated, 0o700);
	const agentDir = join(isolated, "agent");
	mkdirSync(agentDir, { recursive: true });
	if (config) writeFileSync(join(agentDir, "config.yml"), config);
	const root = realpathSync(mkdtempSync(join(tmpdir(), "momo-a2ui-cwd-")));
	writeFileSync(
		join(agentDir, "models.yml"),
		[
			"providers:",
			"  fake:",
			`    baseUrl: ${providerUrl}`,
			"    apiKey: x",
			"    api: openai-completions",
			"    models:",
			"      - id: m1",
			"        name: m1",
			"        reasoning: false",
			"        cost: { input: 1, output: 1, cacheRead: 0, cacheWrite: 0 }",
			"",
		].join("\n"),
	);
	const address = newBridgeAddress();
	const env: Record<string, string | undefined> = {
		...process.env,
		PI_CODING_AGENT_DIR: agentDir,
		PI_CONFIG_DIR: configDirName(isolated),
		OMP_PROFILE: "",
		PI_PROFILE: "",
		MOMO_BRIDGE: address,
		MOMO_TEST_A2UI: "1",
	};
	Reflect.deleteProperty(env, "ELECTRON_RUN_AS_NODE");
	for (const key of ["ANTHROPIC_API_KEY", "OPENAI_API_KEY", "ANTHROPIC_OAUTH_TOKEN"]) Reflect.deleteProperty(env, key);
	const child: ChildProcessWithoutNullStreams = spawn(
		OMP_COMMAND.file,
		[
			...OMP_COMMAND.args,
			"--mode",
			"rpc-ui",
			"--no-extensions",
			"--no-skills",
			"--no-rules",
			"--model",
			"fake/m1",
			"-e",
			resolve("resources/gui-bridge/index.ts"),
		],
		{ cwd: root, env: env as NodeJS.ProcessEnv },
	);
	let stderr = "";
	child.stderr.on("data", chunk => {
		stderr += chunk;
	});
	const exited = Promise.withResolvers<void>();
	child.once("exit", () => exited.resolve());
	const frames: Frame[] = [];
	const waiters: Array<() => void> = [];
	function received(frame: Frame) {
		frames.push(frame);
		for (const wake of waiters.splice(0)) wake();
	}
	createInterface({ input: child.stdout }).on("line", line => {
		try {
			received(JSON.parse(line) as Frame);
		} catch {
			// not a frame
		}
	});
	const bridge = new GuiBridgeClient(address);
	bridge.onEvent(event => {
		if (event.type === "momo_ui_images") received(event);
	});
	let counter = 0;
	const harness = {
		bridge,
		frames,
		write(frame: Record<string, unknown>) {
			child.stdin.write(`${JSON.stringify(frame)}\n`);
		},
		prompt(message: string) {
			harness.write({ id: `p${++counter}`, type: "prompt", message });
		},
		/** The first frame from `from` on that matches, and its index. */
		async waitFrame(
			predicate: (frame: Frame) => boolean,
			from = 0,
			ms = 60_000,
		): Promise<{ frame: Frame; index: number }> {
			const end = Date.now() + ms;
			let seen = from;
			for (;;) {
				for (; seen < frames.length; seen++)
					if (predicate(frames[seen])) return { frame: frames[seen], index: seen };
				const left = end - Date.now();
				if (left <= 0) {
					throw new Error(
						`timeout waiting for a frame; frames: ${JSON.stringify(frames.slice(-6)).slice(0, 1500)}\nstderr: ${stderr.slice(-1500)}`,
					);
				}
				await Promise.race([
					new Promise<void>(wake => waiters.push(wake)),
					new Promise(wake => setTimeout(wake, left)),
				]);
			}
		},
		async stop() {
			bridge.close();
			child.kill("SIGKILL");
			await exited.promise;
			removeBridgeAddress(address);
			await removeWhenFree(isolated);
			await removeWhenFree(root);
		},
	};
	cleanups.push(() => harness.stop());
	await harness.waitFrame(frame => frame.type === "ready");
	const deadline = Date.now() + 60_000;
	for (;;) {
		try {
			await bridge.connect(1_000);
			break;
		} catch (error) {
			if (Date.now() > deadline) throw new Error(`bridge never came up: ${String(error)}\n${stderr.slice(-2000)}`);
			await new Promise(wake => setTimeout(wake, 300));
		}
	}
	return harness;
}

const text = (id: string, value: string) => ({ id, component: "Text", text: value });
function surface(surfaceId: string, withButton: boolean, image?: string) {
	const children = withButton ? ["title", "ok"] : ["title"];
	if (image) children.push("picture");
	return {
		version: "1.0",
		createSurface: {
			surfaceId,
			sendDataModel: true,
			components: [
				{ id: "root", component: "Column", children },
				text("title", "Ship it?"),
				...(image ? [{ id: "picture", component: "Image", url: image }] : []),
				...(withButton
					? [
							{
								id: "ok",
								component: "Button",
								child: "ok_label",
								action: { event: { name: "ship", context: { how: { "@path": "/how" } } } },
							},
							text("ok_label", "Ship"),
						]
					: []),
			],
			dataModel: { how: "fast" },
		},
	};
}

const localImage = "/worktree/screenshot.png";
const CALLS: Record<string, ToolStep> = {
	show: { tool: "momo_ui", args: { messages: [surface("info", false, "https://example.org/info.png")] } },
	picture: { tool: "momo_ui", args: { messages: [surface("picture", false, localImage)] } },
	denied: { tool: "momo_ui", args: { messages: [surface("denied", true, localImage)] } },
	ask: { tool: "momo_ui", args: { messages: [surface("ship_1", true, localImage)] } },
	dismiss: { tool: "momo_ui", args: { messages: [surface("ship_2", true, localImage)] } },
	stale: {
		tool: "momo_ui",
		args: { messages: [{ version: "1.0", updateDataModel: { surfaceId: "ship_1", path: "/how", value: "slow" } }] },
	},
	stop: { tool: "momo_ui", args: { messages: [surface("ship_3", true)] } },
};

const isFormRequest = (frame: Frame) => frame.type === "extension_ui_request" && frame.method === "form";
const toolEnd = (frame: Frame) => frame.type === "tool_execution_end";
const turnEnd = (frame: Frame) => frame.type === "agent_end";

describe.skipIf(!existsSync(omp))("the momo_ui tool on stock omp", () => {
	it("is offered to the main agent, shows at once, waits for the person, and ends on an answer, a dismissal or Stop", async () => {
		const provider = await startProvider(CALLS);
		cleanups.push(() => provider.close());
		const harness = await startOmp(provider.url);
		const imageSnapshots = { "/0/createSurface/components/2/url": `momo-image:${"a".repeat(64)}` };
		async function withPicture(name: string, reply: Record<string, unknown> = { imageSnapshots }) {
			const from = harness.frames.length;
			harness.prompt(`a2ui-case ${name}`);
			const { frame } = await harness.waitFrame(
				frame => frame.type === "momo_ui_images" || isFormRequest(frame) || toolEnd(frame),
				from,
			);
			expect(frame).toMatchObject({
				type: "momo_ui_images",
				messages: CALLS[name].args.messages,
				session: expect.any(String),
				sessionId: expect.any(String),
			});
			expect(await harness.bridge.request("momo_ui.images", { id: frame.id, ...reply })).toBe(true);
			return from;
		}

		// Display only: no form request, the result says it was shown.
		harness.prompt("a2ui-case show");
		const shown = await harness.waitFrame(turnEnd);
		const names = provider.requests[0].tools.filter(name => ["momo_ui", "momo_a2ui", "a2ui"].includes(name));
		expect(names).toEqual(["momo_ui"]);
		expect(provider.requests[0].uiTool).not.toMatch(/a2ui/i);
		expect(harness.frames.slice(0, shown.index).some(isFormRequest)).toBe(false);
		expect(harness.frames.some(frame => frame.type === "momo_ui_images")).toBe(false);
		expect(provider.requests.at(-1)?.toolResults.at(-1)).toContain("Shown to the person: info");

		// The host saves the image before display. Only the tool details carry its snapshot.
		const picture = await harness.waitFrame(toolEnd, await withPicture("picture"));
		expect(picture.frame).toMatchObject({
			isError: false,
			result: { details: { shown: ["picture"], imageSnapshots } },
		});
		await harness.waitFrame(turnEnd, picture.index + 1);
		expect(provider.requests.at(-1)?.toolResults.at(-1)).not.toContain("momo-image:");
		harness.write({ type: "get_messages", id: "saved-pictures" });
		const history = await harness.waitFrame(frame => frame.type === "response" && frame.id === "saved-pictures");
		expect(history.frame).toMatchObject({
			success: true,
			data: {
				messages: expect.arrayContaining([
					expect.objectContaining({
						role: "toolResult",
						toolCallId: picture.frame.toolCallId,
						details: expect.objectContaining({ imageSnapshots }),
					}),
				]),
			},
		});

		// A rejected image cannot open the question or leave an unsaved surface.
		const errors = [
			{ code: "VALIDATION_FAILED", path: "/messages/0/createSurface/components/2/url", message: "Too large" },
		];
		const rejecting = await withPicture("denied", { errors });
		const denied = await harness.waitFrame(toolEnd, rejecting);
		expect(denied.frame).toMatchObject({ isError: true, result: { details: { errors } } });
		await harness.waitFrame(turnEnd, denied.index + 1);
		expect(harness.frames.slice(rejecting).some(isFormRequest)).toBe(false);

		// An event button: one form request carrying the marker of this call; the answer is the tool result.
		const asking = await withPicture("ask");
		const asked = await harness.waitFrame(isFormRequest, asking);
		const callId = a2uiMarkerToolCallId(String(asked.frame.html));
		// Stock may print the call's start after the request it raised.
		const started = await harness.waitFrame(
			frame => frame.type === "tool_execution_start" && frame.toolCallId === callId,
			asking,
		);
		expect(started.frame.toolName).toBe("momo_ui");
		const action = {
			name: "ship",
			surfaceId: "ship_1",
			sourceComponentId: "ok",
			context: { how: "fast" },
			dataModel: { how: "fast" },
		};
		harness.write({
			type: "extension_ui_response",
			id: asked.frame.id,
			data: { [A2UI_ANSWER_FIELD]: JSON.stringify(action) },
		});
		const answered = await harness.waitFrame(toolEnd, asked.index + 1);
		expect(answered.frame).toMatchObject({
			toolCallId: callId,
			isError: false,
			result: { details: { action, imageSnapshots } },
		});
		await harness.waitFrame(turnEnd, answered.index + 1);
		expect(provider.requests.at(-1)?.toolResults.at(-1)).toContain('pressed ok (action "ship") on surface ship_1');

		// Dismissed: the person closed the card.
		const dismissing = await harness.waitFrame(isFormRequest, await withPicture("dismiss"));
		harness.write({ type: "extension_ui_response", id: dismissing.frame.id, cancelled: true });
		const dismissed = await harness.waitFrame(toolEnd, dismissing.index + 1);
		expect(dismissed.frame).toMatchObject({
			isError: false,
			result: { details: { dismissed: true, imageSnapshots } },
		});
		const afterDismiss = await harness.waitFrame(turnEnd, dismissed.index + 1);

		// A surface of an earlier turn cannot change: an error result with the spec's error, and nobody is asked.
		harness.prompt("a2ui-case stale");
		const refused = await harness.waitFrame(toolEnd, afterDismiss.index + 1);
		expect(refused.frame).toMatchObject({
			isError: true,
			result: { details: { errors: [{ code: "INTEGRITY_ERROR", surfaceId: "ship_1" }] } },
		});
		const afterStale = await harness.waitFrame(turnEnd, refused.index + 1);
		expect(provider.requests.at(-1)?.toolResults.at(-1)).toContain("call momo_ui again");
		expect(harness.frames.slice(afterDismiss.index + 1, afterStale.index).some(isFormRequest)).toBe(false);

		// Stop while it waits: stock withdraws the request and the call ends as an error without details.
		harness.prompt("a2ui-case stop");
		const waiting = await harness.waitFrame(isFormRequest, afterStale.index + 1);
		harness.write({ id: "abort-1", type: "abort" });
		const stopped = await harness.waitFrame(toolEnd, waiting.index + 1);
		expect(stopped.frame).toMatchObject({ isError: true });
		// A thrown error: stock gives it empty details, never `errors`, so the renderer keeps the card drawn.
		expect(stopped.frame.result).not.toHaveProperty("details.errors");
		await harness.waitFrame(
			frame =>
				frame.type === "extension_ui_request" && frame.method === "cancel" && frame.targetId === waiting.frame.id,
			waiting.index + 1,
		);
	}, 180_000);

	it("keeps the person's existing deny policy after the rename", async () => {
		const provider = await startProvider(CALLS);
		cleanups.push(() => provider.close());
		const harness = await startOmp(provider.url, "tools:\n  approval:\n    a2ui: deny\n");
		harness.prompt("a2ui-case show");
		await harness.waitFrame(turnEnd);
		expect(provider.requests[0].tools).toContain("momo_ui");
		expect(provider.requests.at(-1)?.toolResults.at(-1)).toContain("blocked by user policy");
	}, 120_000);
});
