import { getValue, NodeResolver } from "@a2ui/web_core";
import { describe, expect, it } from "vitest";
import catalogDocument from "../../../../resources/gui-bridge/modes/a2ui-catalog.json";
import { parseA2uiToolResult } from "../../../../resources/gui-bridge/modes/a2ui-contracts";
import { localImagePointers } from "../../../../resources/gui-bridge/modes/a2ui-images-contracts";
import { A2UI_LIMITS } from "../../../../resources/gui-bridge/modes/a2ui-limits";
import type { AgentMessage } from "../../../shared/rpc-types";
import { createToolsStore, selectToolEntry, toolEntryKey } from "../../stores/tools";
import { parseStreamingArgs } from "../streaming-json";
import { A2uiSession, a2uiCalls } from "./session";

const A2UI_CATALOG_ID = catalogDocument.catalogId;
const env = (body: Record<string, unknown>) => ({ version: "1.0", ...body });

const FORM = [
	env({ createSurface: { surfaceId: "contact", catalogId: A2UI_CATALOG_ID, sendDataModel: true } }),
	env({
		updateComponents: {
			surfaceId: "contact",
			components: [
				{ id: "root", component: "Column", children: ["name", "send"] },
				{ id: "name", component: "TextField", label: "Name", value: { "@path": "/name" } },
				{ id: "send", component: "Button", child: "send_label", action: { event: { name: "submit" } } },
				{ id: "send_label", component: "Text", text: "Send" },
			],
		},
	}),
	env({ updateDataModel: { surfaceId: "contact", value: { name: "" } } }),
];

const CHART = [
	env({ createSurface: { surfaceId: "chart", catalogId: A2UI_CATALOG_ID } }),
	env({
		updateComponents: {
			surfaceId: "chart",
			components: [{ id: "root", component: "Text", text: "Weekly totals" }],
		},
	}),
];

const assistant = (id: string, messages: unknown[]): AgentMessage => ({
	role: "assistant",
	content: [{ type: "toolCall", id, name: "a2ui", arguments: { messages } }],
});
const result = (id: string, details: unknown, isError = false): AgentMessage => ({
	role: "toolResult",
	toolCallId: id,
	toolName: "a2ui",
	isError,
	details,
	content: [{ type: "text", text: "…" }],
});

/** The fold of a session, as plain data: each surface's components and data model, and who draws it. */
function snapshot(session: A2uiSession, surfaceIds: string[]) {
	return Object.fromEntries(
		surfaceIds.map(id => {
			const surface = session.surface(id);
			return [
				id,
				surface && {
					owner: session.owner(id),
					components: [...surface.componentsModel.keys].sort(),
					dataModel: surface.dataModel.get("/"),
				},
			];
		}),
	);
}

function fold(transcript: AgentMessage[]): A2uiSession {
	const session = new A2uiSession("en-US");
	session.sync(a2uiCalls(transcript));
	return session;
}

describe("a2uiCalls", () => {
	it("reads the a2ui calls in transcript order and pairs each result with its call", () => {
		const transcript: AgentMessage[] = [
			{ role: "user", content: "show me" },
			assistant("c1", CHART),
			result("c1", { shown: ["chart"] }),
			{
				role: "assistant",
				content: [{ type: "toolCall", id: "b1", name: "bash", arguments: { command: "ls" } }],
			},
			assistant("c2", FORM),
			result("c2", { action: { name: "submit", surfaceId: "contact", sourceComponentId: "send", context: {} } }),
			assistant("c3", [{ broken: true }]),
			result("c3", { errors: [{ code: "VALIDATION_FAILED", surfaceId: "x", path: "/", message: "bad" }] }, true),
			assistant("c4", CHART),
			result("c4", {}, true),
		];
		const calls = a2uiCalls(transcript, [{ id: "c5", key: "c5", args: { messages: [] } }]);
		expect(calls.map(c => [c.id, c.refused, c.streaming, c.answer?.sourceComponentId])).toEqual([
			["c1", false, false, undefined],
			["c2", false, false, "send"],
			["c3", true, false, undefined],
			// A Stop throws: stock reports `details: {}`, so its card stays drawn.
			["c4", false, false, undefined],
			["c5", false, true, undefined],
		]);
	});

	it.each(["call_mcp_tool", "MCP Tool", "MCP Tool momo_a2ui"])(
		"reads JSON arguments of %s and ignores another wrapped tool reusing its call id",
		name => {
			const wrapped = (ServerName: string, ToolName: string): AgentMessage => ({
				role: "assistant",
				content: [
					{
						type: "toolCall",
						id: "shared",
						name,
						arguments: { ServerName, ToolName, Arguments: JSON.stringify({ messages: CHART }) },
					},
				],
			});
			const calls = a2uiCalls([
				wrapped("momo", "momo_a2ui"),
				wrapped("momo", "momo_item"),
				{ ...result("shared", { errors: [] }, true), toolName: name },
				wrapped("another-server", "momo_a2ui"),
			]);
			expect(calls).toHaveLength(1);
			expect(calls[0]).toMatchObject({ messages: CHART, refused: false });
		},
	);

	it("pairs a reused call id with the newest call of that id, each keyed as the tools store keys it", () => {
		const transcript = [
			{
				role: "assistant" as const,
				content: [{ type: "toolCall" as const, id: "call_0", name: "read", arguments: { path: "a" } }],
			},
			assistant("call_0", CHART),
			result("call_0", { shown: ["chart"] }),
			assistant("call_0", FORM),
			result("call_0", { dismissed: true }),
		];
		const tools = createToolsStore();
		tools.getState().hydrateMessages(transcript);
		const keys = transcript
			.flatMap(m => (m.role === "assistant" && Array.isArray(m.content) ? m.content : []))
			.map(b => toolEntryKey(b as never));
		const calls = a2uiCalls(transcript);
		expect(calls.map(c => [c.key, c.messages.length])).toEqual([
			[keys[1], 2],
			[keys[2], 3],
		]);
		// The tools store numbers every call of the id, a `read` included: the card's key is the store's.
		expect(new Set(keys).size).toBe(3);
		expect(calls.map(c => selectToolEntry(tools.getState(), c.key)?.toolName)).toEqual(["a2ui", "a2ui"]);
	});

	it("adds a streaming call only while the transcript does not hold its key", () => {
		const answered = [assistant("c1", CHART), result("c1", { shown: ["chart"] })];
		const streaming = [{ id: "c2", key: "c2", args: { messages: FORM } }];
		expect(a2uiCalls(answered, streaming).map(c => [c.key, c.streaming])).toEqual([
			["c1", false],
			["c2", true],
		]);
		expect(a2uiCalls([...answered, assistant("c2", FORM)], streaming).map(c => [c.key, c.streaming])).toEqual([
			["c1", false],
			["c2", false],
		]);
	});
});

describe("A2uiSession with a reused call id", () => {
	it("keeps each call's surfaces apart and names the newest as the owner", () => {
		const session = new A2uiSession("en-US");
		const first = [assistant("call_0", CHART), result("call_0", { shown: ["chart"] })];
		session.sync(a2uiCalls(first, [{ id: "call_0", key: "second", args: { messages: [...FORM, {}] } }]));
		expect(session.owner("contact")).toBe("second");
		const block = { type: "toolCall" as const, id: "call_0", name: "a2ui", arguments: { messages: FORM } };
		const second: AgentMessage = { role: "assistant", content: [block] };
		const tools = createToolsStore();
		tools.getState().hydrateMessages([...first, second]);
		session.sync(a2uiCalls([...first, second]));
		const secondKey = toolEntryKey(block);
		expect(secondKey).not.toBe("call_0");
		expect([...(session.call("call_0")?.surfaces ?? [])]).toEqual(["chart"]);
		expect([...(session.call(secondKey)?.surfaces ?? [])]).toEqual(["contact"]);
		expect([session.owner("chart"), session.owner("contact")]).toEqual(["call_0", secondKey]);
	});
});

describe("image snapshots", () => {
	const picture = `momo-image:${"ab".repeat(32)}`;
	const other = `momo-image:${"54".repeat(32)}`;
	const pointer = "/0/createSurface/components/0/url";
	const imageSnapshots = { [pointer]: picture };
	const trailer = `\nMomo image snapshots: ${JSON.stringify(imageSnapshots)}`;
	const create = (surfaceId: string, url: unknown) =>
		env({ createSurface: { surfaceId, components: [{ id: "root", component: "Image", url }] } });

	it("asks the host about local literals only, including paths it may need to refuse", () => {
		for (const url of ["shot.png", "file:///tmp/shot.png", "../shot.png", "C:\\shots\\a.png", "momo-image:bad"])
			expect(localImagePointers([create("s", url)])).toEqual([pointer]);
		const untouched = [
			"https://a.test/x",
			"HTTP://b.test",
			"//c.test",
			"data:image/png;base64,AA==",
			"blob:x",
			picture,
		];
		expect(localImagePointers(untouched.map(url => create("s", url)))).toEqual([]);
		expect(
			localImagePointers([create("s", { "@path": "/url" }), env({ updateDataModel: { value: { url: "b.png" } } })]),
		).toEqual([]);
		const update = (component: object) => [env({ updateComponents: { surfaceId: "s", components: [component] } })];
		expect(localImagePointers(update({ component: "ImageCompare", before: picture, after: "a.png" }))).toEqual([
			"/0/updateComponents/components/0/after",
		]);
		expect(
			localImagePointers(update({ component: "Gallery", images: [{ url: picture }, { url: "b.png" }] })),
		).toEqual(["/0/updateComponents/components/0/images/1/url"]);
		expect(localImagePointers(update({ component: "File", path: "a.png" }))).toEqual([]);
	});

	it("switches streamed paths to a text-only result's snapshots without adding any steps or editing the transcript", () => {
		const messages = [create("s", "/worker/original.png")];
		const session = new A2uiSession("en-US");
		const url = () => session.surface("s")?.componentsModel.get("root")?.properties.url;
		session.sync(a2uiCalls([], [{ id: "c", key: "c", args: { messages: [...messages, {}] } }]));
		expect(url()).toBe("/worker/original.png");
		const call = assistant("c", messages);
		session.sync(a2uiCalls([call]));
		const shown: AgentMessage = {
			role: "toolResult",
			toolCallId: "c",
			toolName: "momo_ui",
			content: [{ type: "text", text: `Shown to the person: s. It needs no answer.${trailer}` }],
		};
		session.sync(a2uiCalls([call, shown]));
		expect(url()).toBe(picture);
		expect(messages).toEqual([create("s", "/worker/original.png")]);
		const version = session.version;
		session.sync(a2uiCalls([call, shown]));
		expect(session.version).toBe(version);
		expect(fold([call, shown]).surface("s")?.componentsModel.get("root")?.properties.url).toBe(picture);
	});

	it("keeps unsent edits across a late image receipt and lets a new answer take precedence", () => {
		const call = assistant("c1", [create("s", "a.png"), ...FORM]);
		const session = fold([call]);
		session.surface("contact")?.dataModel.set("/name", "Bo");
		session.sync(a2uiCalls([call, result("c1", { dismissed: true, imageSnapshots }), assistant("c2", CHART)]));
		expect(session.surface("s")?.componentsModel.get("root")?.properties.url).toBe(picture);
		expect(session.surface("contact")?.dataModel.get("/name")).toBe("Bo");

		const other = fold([call]);
		other.surface("contact")?.dataModel.set("/name", "Bo");
		const action = {
			name: "submit",
			surfaceId: "contact",
			sourceComponentId: "send",
			context: {},
			dataModel: { name: "Ann" },
		};
		other.sync(a2uiCalls([call, result("c1", { action, imageSnapshots })]));
		expect(other.surface("contact")?.dataModel.get("/name")).toBe("Ann");
	});

	it("keeps reused ids apart and only substitutes local image fields with exact host references", () => {
		const update = env({
			updateComponents: {
				surfaceId: "s",
				components: [
					{ id: "pair", component: "ImageCompare", before: "before.png", after: "after.png" },
					{
						id: "grid",
						component: "Gallery",
						images: [
							{ url: "local.png", caption: "Keep" },
							{ url: "https://a.test/p" },
							{ url: "data:image/png;base64,AA==" },
							{ url: "blob:abc" },
						],
					},
					{ id: "text", component: "Text", text: "Keep" },
					{ id: "bad", component: "Image", url: "unchanged.png" },
				],
			},
		});
		const base = "/1/updateComponents/components";
		const transcript = [
			assistant("c", [create("first", "a.png")]),
			result("c", { shown: ["first"], imageSnapshots }),
			assistant("c", [create("s", "b.png"), update]),
			result("c", {
				shown: ["s"],
				imageSnapshots: {
					[pointer]: other,
					[`${base}/0/before`]: picture,
					[`${base}/0/after`]: other,
					[`${base}/1/images/0/url`]: picture,
					[`${base}/1/images/0/caption`]: other,
					[`${base}/1/images/1/url`]: other,
					[`${base}/1/images/2/url`]: other,
					[`${base}/1/images/3/url`]: other,
					[`${base}/2/text`]: picture,
					[`${base}/3/url`]: "/etc/other.png",
				},
			}),
		];
		createToolsStore().getState().hydrateMessages(transcript);
		const session = fold(transcript);
		expect(session.surface("first")?.componentsModel.get("root")?.properties.url).toBe(picture);
		const components = session.surface("s")?.componentsModel;
		expect(components?.get("root")?.properties.url).toBe(other);
		expect(components?.get("pair")?.properties).toMatchObject({ before: picture, after: other });
		expect(components?.get("grid")?.properties.images).toEqual([
			{ url: picture, caption: "Keep" },
			{ url: "https://a.test/p" },
			{ url: "data:image/png;base64,AA==" },
			{ url: "blob:abc" },
		]);
		expect(components?.get("text")?.properties.text).toBe("Keep");
		expect(components?.get("bad")?.properties.url).toBe("unchanged.png");
	});

	it("retains native answers and ignores markers in failed results", () => {
		const action = { name: "submit", surfaceId: "s", sourceComponentId: "go", context: {}, dataModel: { x: 1 } };
		expect(parseA2uiToolResult(`The person pressed go.\n${JSON.stringify(action)}${trailer}`)).toEqual({
			action,
			imageSnapshots,
		});
		expect(parseA2uiToolResult(`The person dismissed the surface without acting.${trailer}`)).toEqual({
			dismissed: true,
			imageSnapshots,
		});
		expect(parseA2uiToolResult(`The person answered in text:\nfirst\nsecond${trailer}`)).toEqual({
			text: "first\nsecond",
			imageSnapshots,
		});
		expect(parseA2uiToolResult(`Not shown: invalid${trailer}`, true)).toEqual({ errors: [] });
		expect(parseA2uiToolResult(`Stopped${trailer}`, true)).toBeUndefined();
		expect(
			fold([assistant("c", [create("s", "a.png")]), result("c", { shown: ["s"], imageSnapshots }, true)])
				.surface("s")
				?.componentsModel.get("root")?.properties.url,
		).toBe("a.png");
	});

	it("does not mistake ordinary text or an invalid reference for native image metadata", () => {
		const words = `Answer${trailer}`;
		expect(parseA2uiToolResult({ details: { text: words }, text: words })).toEqual({ text: words });
		for (const url of [picture.toUpperCase(), picture.slice(0, -1), `${picture}.png`, "/tmp/untrusted.png"]) {
			const text = `Reply\nMomo image snapshots: ${JSON.stringify({ [pointer]: url })}`;
			expect(parseA2uiToolResult(`The person answered in text:\n${text}`)).toEqual({ text });
		}
	});
});

describe("A2uiSession", () => {
	it("bounds streamed and replayed envelopes by UTF-8 bytes before applying them", () => {
		const update = (value: string) => env({ updateDataModel: { surfaceId: "chart", path: "/week", value } });
		const limit = A2UI_LIMITS.messagesBytes;
		const fitting = "x".repeat(limit - JSON.stringify([update("")]).length);
		const tooLarge = update("한".repeat(Math.ceil(limit / 3)));
		const session = fold([assistant("c1", CHART), assistant("c2", [update(fitting)])]);
		expect(session.call("c2")?.errors).toEqual([]);
		const history = [assistant("c1", CHART), assistant("c2", [update(fitting)])];
		session.sync(a2uiCalls(history, [{ id: "c3", key: "c3", args: { messages: [tooLarge, {}] } }]));
		const replay = fold([...history, assistant("c3", [tooLarge])]);
		for (const current of [session, replay]) {
			expect(current.call("c3")?.errors).toMatchObject([
				{ error: { code: "VALIDATION_FAILED", message: expect.stringContaining("256 KB") } },
			]);
			expect(current.owner("chart")).toBe("c2");
			expect(current.surface("chart")?.dataModel.get("/week")).toBe(fitting);
		}
	});

	it("uses Momo's default catalog for later components only when createSurface omitted it", () => {
		const createSurface = { surfaceId: "chart" };
		const session = fold([assistant("c1", [env({ createSurface })]), assistant("c2", CHART.slice(1))]);
		expect(session.call("c2")?.errors).toEqual([]);
		expect(session.surface("chart")?.componentsModel.keys).toContain("root");
		expect(createSurface).not.toHaveProperty("catalogId");
		const foreign = env({ createSurface: { ...createSurface, catalogId: "https://example.org/other" } });
		const rejected = fold([assistant("c1", [foreign, ...CHART.slice(1)])]);
		expect(rejected.call("c1")?.errors.length).toBeGreaterThan(0);
	});

	it("folds a transcript into its surfaces, each drawn by the newest call that touched it", () => {
		const update = env({ updateDataModel: { surfaceId: "chart", path: "/week", value: 48 } });
		const session = fold([
			assistant("c1", CHART),
			result("c1", { shown: ["chart"] }),
			assistant("c2", [...FORM, update]),
		]);
		expect(snapshot(session, ["chart", "contact"])).toEqual({
			chart: { owner: "c2", components: ["root"], dataModel: { week: 48 } },
			contact: { owner: "c2", components: ["name", "root", "send", "send_label"], dataModel: { name: "" } },
		});
		expect([...(session.call("c1")?.surfaces ?? [])]).toEqual(["chart"]);
		expect([...(session.call("c2")?.surfaces ?? [])].sort()).toEqual(["chart", "contact"]);
		expect(session.call("c2")?.errors).toEqual([]);
	});

	it("applies streamed arguments one complete envelope at a time, each once", () => {
		const text = JSON.stringify({ messages: [...CHART, ...FORM] });
		const streamed = new A2uiSession("en-US");
		const createsSeen: number[] = [];
		for (let end = 1; end < text.length; end++) {
			streamed.sync(a2uiCalls([], [{ id: "c1", key: "c1", args: parseStreamingArgs(text.slice(0, end)) }]));
			createsSeen.push(streamed.surface("contact") ? 1 : 0);
		}
		// While streaming, the form's last envelope (its data model) is held back even once it parsed whole.
		expect(streamed.surface("contact")?.dataModel.get("/")).toEqual({});
		streamed.sync(a2uiCalls([assistant("c1", [...CHART, ...FORM])]));
		expect(streamed.call("c1")?.errors).toEqual([]);
		expect(snapshot(streamed, ["chart", "contact"])).toEqual(
			snapshot(fold([assistant("c1", [...CHART, ...FORM])]), ["chart", "contact"]),
		);
		// The surface appeared once and never went away: nothing was rebuilt along the way.
		expect(createsSeen.indexOf(1)).toBeGreaterThan(0);
		expect(createsSeen.slice(createsSeen.indexOf(1))).not.toContain(0);
	});

	it("rebuilds the same state on reload, including what the person submitted", () => {
		const live = new A2uiSession("en-US");
		const asked = [assistant("c1", FORM)];
		live.sync(a2uiCalls(asked));
		const field = new NodeResolver(live.surface("contact") as never);
		expect(getValue(field.rootNode)?.type).toBe("Column");
		live.surface("contact")?.dataModel.set("/name", "Ann");
		const action = {
			name: "submit",
			surfaceId: "contact",
			sourceComponentId: "send",
			context: {},
			dataModel: { name: "Ann" },
		};
		const answered = [...asked, result("c1", { action })];
		live.sync(a2uiCalls(answered));
		const reloaded = fold(answered);
		expect(snapshot(reloaded, ["contact"])).toEqual(snapshot(live, ["contact"]));
		expect(reloaded.surface("contact")?.dataModel.get("/name")).toBe("Ann");
	});

	it("keeps what the person typed while the transcript only grows", () => {
		const session = fold([assistant("c1", FORM)]);
		let notified = 0;
		session.subscribe(() => notified++);
		session.surface("contact")?.dataModel.set("/name", "Bo");
		session.sync(a2uiCalls([assistant("c1", FORM)]));
		expect(notified).toBe(0);
		session.sync(a2uiCalls([assistant("c1", FORM), result("c1", { dismissed: true }), assistant("c2", CHART)]));
		expect(session.surface("contact")?.dataModel.get("/name")).toBe("Bo");
		expect(session.owner("chart")).toBe("c2");
		expect(notified).toBe(1);
	});

	it("replays a confirmed Image pointer from recorded updates only, never from form edits or a refused payload", () => {
		const surfaceId = "picture";
		const create = assistant("image", [
			env({ createSurface: { surfaceId } }),
			env({
				updateComponents: {
					surfaceId,
					components: [{ id: "root", component: "Image", url: { "@path": "/files/0" } }],
				},
			}),
			env({ updateDataModel: { surfaceId, value: { files: ["first.png"] } } }),
		]);
		const session = fold([create]);
		const url = () => session.surface(surfaceId)?.componentsModel.get("root")?.properties.url;
		expect(url()).toBeUndefined();
		const confirmed = [
			create,
			result("image", {
				shown: [surfaceId],
				imageSnapshots: { "/1/updateComponents/components/0/url": `momo-image:${"cd".repeat(32)}` },
			}),
		];
		session.sync(a2uiCalls(confirmed));
		expect(url()).toBe("first.png");
		session.surface(surfaceId)?.dataModel.set("/files/0", "typed.png");
		expect(url()).toBe("first.png");
		const update = assistant("update", [
			env({ updateDataModel: { surfaceId, path: "/files/0", value: "final.png" } }),
		]);
		session.sync(a2uiCalls([...confirmed, update, result("update", { shown: [surfaceId] })]));
		expect(url()).toBe("final.png");
		session.sync(a2uiCalls([create, result("image", { errors: [] }, true)]));
		expect(url()).toBeUndefined();
	});

	it("drops a call the bridge refused, even after it was drawn while streaming", () => {
		const session = new A2uiSession("en-US");
		session.sync(a2uiCalls([], [{ id: "c1", key: "c1", args: { messages: [...CHART, {}] } }]));
		expect(session.surface("chart")).toBeDefined();
		session.sync(a2uiCalls([assistant("c1", CHART), result("c1", { errors: [{ code: "INTEGRITY_ERROR" }] }, true)]));
		expect(session.surface("chart")).toBeUndefined();
		expect(session.call("c1")).toBeUndefined();
	});

	it("rebuilds in transcript order when an older page brings earlier calls", () => {
		const session = fold([assistant("c2", [env({ updateDataModel: { surfaceId: "chart", value: { n: 2 } } })])]);
		expect(session.call("c2")?.errors.map(e => e.error.code)).toEqual(["INTEGRITY_ERROR"]);
		session.sync(
			a2uiCalls([
				assistant("c1", CHART),
				assistant("c2", [env({ updateDataModel: { surfaceId: "chart", value: { n: 2 } } })]),
			]),
		);
		expect(session.call("c2")?.errors).toEqual([]);
		expect(session.surface("chart")?.dataModel.get("/")).toEqual({ n: 2 });
	});

	it("hands a pressed button's action, with its resolved context, to its listeners", async () => {
		const session = fold([
			assistant("c1", [
				env({ createSurface: { surfaceId: "s", catalogId: A2UI_CATALOG_ID } }),
				env({
					updateComponents: {
						surfaceId: "s",
						components: [
							{
								id: "root",
								component: "Button",
								child: "l",
								action: { event: { name: "go", context: { who: { "@path": "/who" } } } },
							},
							{ id: "l", component: "Text", text: "Go" },
						],
					},
				}),
				env({ updateDataModel: { surfaceId: "s", value: { who: "Ann" } } }),
			]),
		]);
		const actions: unknown[] = [];
		session.onAction(action => void actions.push(action));
		const root = getValue(new NodeResolver(session.surface("s") as never).rootNode);
		await (getValue(root?.props ?? ({} as never)) as { action: () => Promise<void> }).action();
		expect(actions).toMatchObject([
			{ name: "go", surfaceId: "s", sourceComponentId: "root", context: { who: "Ann" } },
		]);
	});

	it("folds non-OMP MCP and Direct API tool names and replays text-only tool results", () => {
		const actionJson = JSON.stringify({
			name: "submit",
			surfaceId: "contact",
			sourceComponentId: "send",
			context: { name: "Kai" },
			dataModel: { name: "Kai" },
		});
		const mcpAssistant: AgentMessage = {
			role: "assistant",
			content: [{ type: "toolCall", id: "mcp-1", name: "mcp_momo_momo_a2ui", arguments: { messages: FORM } }],
			timestamp: 1,
		};
		const mcpResult: AgentMessage = {
			role: "toolResult",
			toolCallId: "mcp-1",
			toolName: "mcp_momo_momo_a2ui",
			isError: false,
			content: [
				{ type: "text", text: `The person pressed send (action "submit") on surface contact.\n${actionJson}` },
			],
			timestamp: 2,
		};
		const directRefusedCall: AgentMessage = {
			role: "assistant",
			content: [{ type: "toolCall", id: "dir-2", name: "momo_a2ui", arguments: { messages: CHART } }],
			timestamp: 3,
		};
		const directRefusedResult: AgentMessage = {
			role: "toolResult",
			toolCallId: "dir-2",
			toolName: "momo_a2ui",
			isError: true,
			content: [
				{
					type: "text",
					text: 'Not shown: the messages are not valid A2UI for Momo. Fix these and call a2ui again.\n{"code":"VALIDATION_FAILED","path":"/messages","message":"bad"}',
				},
			],
			timestamp: 4,
		};
		const session = fold([mcpAssistant, mcpResult, directRefusedCall, directRefusedResult]);
		expect(session.surface("contact")?.dataModel.get("/name")).toBe("Kai");
		// Refused text-only non-OMP call is dropped from the fold
		expect(session.surface("chart")).toBeUndefined();
		expect(session.call("dir-2")).toBeUndefined();
	});
});
