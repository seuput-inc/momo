import { existsSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { describe, expect, it } from "vitest";
import {
	A2UI_ANSWER_MAX_CHARS,
	A2UI_MCP_TOOL,
	A2UI_TOOL,
	a2uiMarkerForm,
	a2uiMarkerToolCallId,
	a2uiToolArgs,
} from "../../resources/gui-bridge/modes/a2ui-contracts";
import {
	A2UI_COMPONENT_NAMES,
	A2UI_USE_HINT,
	a2uiAnswer,
	a2uiErrorText,
	a2uiPriorCalls,
	a2uiToolDescription,
	a2uiUnanswerable,
	checkA2uiCall,
	type PriorCall,
	type SchemaValidate,
} from "../../resources/gui-bridge/modes/a2ui-core";
import {
	MODEL3D_BACKGROUNDS,
	MODEL3D_FORMATS,
	MODEL3D_HEIGHT,
	MODEL3D_RENDER_MODES,
	MODEL3D_URL_MESSAGE,
	model3dBackground,
	model3dFormat,
	model3dHeight,
	model3dRenderMode,
} from "../../resources/gui-bridge/modes/a2ui-model3d-contracts";
import { a2uiLocalPath, IMAGE_COMPARE_MESSAGE } from "../../resources/gui-bridge/modes/a2ui-rich-contracts";
import { A2UI_SCHEMA_PACKAGE_DIR, a2uiSchemaText, buildA2uiSchema } from "../../scripts/gen-a2ui-schema";

/**
 * The `momo_ui` tool's own rules (resources/gui-bridge/modes/a2ui-core.ts). The schema check is stock's validator, run in
 * bridge-a2ui-stock.test.ts; here it always passes, so every refusal below is one of the core's own rules.
 */

const passes: SchemaValidate = () => ({ success: true, issues: [] });

function create(surfaceId: string, components: unknown[], extra: Record<string, unknown> = {}) {
	return { version: "1.0", createSurface: { surfaceId, components, ...extra } };
}
const text = (id: string, value = "hi") => ({ id, component: "Text", text: value });
const column = (id: string, children: string[]) => ({ id, component: "Column", children });
const button = (id: string, child: string) => ({
	id,
	component: "Button",
	child,
	action: { event: { name: "go", context: { pick: { "@path": "/pick" } } } },
});

function check(messages: unknown[], prior: PriorCall[] = []) {
	return checkA2uiCall(messages, prior, passes);
}

describe("a momo_ui call", () => {
	it("returns at once for a surface without an event button and waits for one with it", () => {
		expect(check([create("info", [column("root", ["a"]), text("a")])])).toEqual({
			errors: [],
			touched: ["info"],
			interactive: false,
		});
		const form = check([create("form", [column("root", ["b"]), button("b", "l"), text("l", "Go")])]);
		expect(form.errors).toEqual([]);
		expect(form.interactive).toBe(true);
	});

	it("changes a surface only in the turn that created it, and never reuses a surface id", () => {
		const made = { messages: [create("s1", [text("root")])], ok: true, sameTurn: false };
		const update = { version: "1.0", updateDataModel: { surfaceId: "s1", path: "/a", value: 1 } };
		expect(check([update], [made]).errors[0]).toMatchObject({ code: "INTEGRITY_ERROR", surfaceId: "s1" });
		expect(check([update], [made]).errors[0].message).toContain("earlier turn");
		expect(check([create("s1", [text("root")])], [made]).errors[0].message).toContain("already exists");
		expect(check([update], [{ ...made, sameTurn: true }]).errors).toEqual([]);
		// A refused call drew nothing: its surface does not exist.
		expect(check([update], [{ ...made, sameTurn: true, ok: false }]).errors[0].message).toContain("no surface s1");
		// A deleted surface frees its id.
		const deleted = { messages: [{ version: "1.0", deleteSurface: { surfaceId: "s1" } }], ok: true, sameTurn: false };
		expect(check([create("s1", [text("root")])], [made, deleted]).errors).toEqual([]);
	});

	it("checks Unicode definitions and references even with an older stock validator", () => {
		const messages = [create("s", [column("root", ["요약_1"]), text("요약_1")])];
		const legacy: SchemaValidate = (schema, value, root) => {
			// Before 19.8.9 stock would compile this pattern without the Unicode flag.
			expect(root).not.toHaveProperty("$defs.ComponentId.pattern");
			return passes(schema, value, root);
		};
		expect(checkA2uiCall(messages, [], legacy).errors).toEqual([]);
		expect(check([create("s", [column("root", ["1요약"])])]).errors[0]).toMatchObject({
			code: "VALIDATION_FAILED",
			path: "/messages/0/createSurface/components/0/children/0",
		});
	});

	it("needs one root, resolvable children, no cycles and bounded size and depth", () => {
		expect(check([create("s", [text("a")])]).errors[0].message).toContain('"root"');
		expect(check([create("s", [column("root", ["missing"])])]).errors[0].message).toContain('"missing"');
		expect(check([create("s", [column("root", ["a"]), column("a", ["root"])])]).errors[0].message).toContain(
			"contain each other",
		);
		const deep = Array.from({ length: 22 }, (_, index) =>
			column(index === 0 ? "root" : `c${index}`, [`c${index + 1}`]),
		);
		expect(check([create("s", [...deep, text("c22")])]).errors[0].message).toContain("deeper than 20");
		const wide = Array.from({ length: 201 }, (_, index) => text(`t${index}`));
		expect(
			check([
				create("s", [
					column(
						"root",
						wide.map(item => item.id),
					),
					...wide,
				]),
			]).errors[0].message,
		).toContain("at most 200");
		// A template's componentId is a child too.
		const template = { id: "root", component: "List", children: { path: "/rows", componentId: "row" } };
		expect(check([create("s", [template])]).errors[0].message).toContain('"row"');
		expect(check([create("s", [template, text("row")])]).errors).toEqual([]);
	});

	it("refuses what the catalog does not have, with the place it is", () => {
		const first = (messages: unknown[]) => check(messages).errors[0];
		expect(first([create("s", [{ id: "root", component: "Video", url: "x" }])])).toMatchObject({
			path: "/messages/0/createSurface/components/0/component",
		});
		expect(first([create("s", [{ ...text("root"), label: "x" }])]).message).toBe('Text has no property "label".');
		expect(first([create("s", [{ ...text("root"), id: "user-card" }])]).path).toBe(
			"/messages/0/createSurface/components/0/id",
		);
		const extraArg = {
			id: "root",
			component: "TextField",
			label: "Mail",
			value: "",
			"@checks": [{ condition: { "@call": "email", args: { value: "", strict: true } }, message: "m" }],
		};
		expect(first([create("s", [extraArg])]).message).toBe('"email" takes no argument "strict".');
		const link = {
			...button("root", "l"),
			action: { functionCall: { "@call": "openUrl", args: { url: "file:///etc" } } },
		};
		expect(first([create("s", [link, text("l")])]).message).toContain("http(s)");
		expect(first([create("s", [text("root")], { catalogId: "https://example.com/other" })]).path).toBe(
			"/messages/0/createSurface/catalogId",
		);
		// A function the catalog does not have is named, with what Momo runs.
		const unknownCall = {
			...button("root", "l"),
			action: { functionCall: { "@call": "launchRockets", args: {} } },
		};
		const unknown = first([create("s", [unknownCall, text("l")])]);
		expect(unknown.path).toBe("/messages/0/createSurface/components/0/action/functionCall/@call");
		expect(unknown.message).toContain('Unknown function "launchRockets"');
		expect(unknown.message).toContain("openUrl");
		// Surface metadata is pointed at once, under the message's kind.
		expect(first([create("s", [text("root")], { metadata: { extensions: { "not-an-id": {} } } })]).path).toBe(
			"/messages/0/createSurface/metadata/extensions/not-an-id",
		);
	});

	it("checks File and Media paths before any host reads and decodes local file links once", () => {
		const checkPath = (path: string) =>
			check([
				create("local", [
					column("root", ["file", "media"]),
					{ id: "file", component: "File", path },
					{ id: "media", component: "Media", url: path },
				]),
			]).errors;
		for (const [input, path] of [
			["file://localhost/C:/demo%20clip.mp4", "C:/demo clip.mp4"],
			["file:///tmp/demo.wav", "/tmp/demo.wav"],
			["C:\\tmp\\demo.wav", "C:\\tmp\\demo.wav"],
			["./demo.mp4", "./demo.mp4"],
			["한글%2520clip.mp4", "한글%20clip.mp4"],
		]) {
			expect(checkPath(input)).toEqual([]);
			expect(a2uiLocalPath(input)).toBe(path);
		}
		for (const path of [
			"",
			" ",
			"//example.org/a",
			"\\\\share\\a",
			"/\\share",
			"https://example.org/a",
			"javascript:alert(1)",
			"file://elsewhere/a",
			"file:////share/a",
			"C://share/a",
			"%5c%5cshare",
			"data:audio/mp3,secret",
			"../a",
			"folder\\..\\a",
			"folder/.. /a",
			"file:///tmp/%2E%2e%2fa",
			"%00bad",
			"%0abad",
			"%ff",
		]) {
			expect(
				checkPath(path).map(error => error.path),
				path,
			).toEqual(["/messages/0/createSurface/components/1/path", "/messages/0/createSurface/components/2/url"]);
			expect(a2uiLocalPath(path)).toBeUndefined();
		}
		expect(a2uiLocalPath({ "@path": "/secret" })).toBeUndefined();
	});

	it("requires content for diagrams and unified patches, but permits empty file contents", () => {
		for (const props of [
			{ component: "Diagram", kind: "svg", source: "\n" },
			{ component: "Diff", patch: " " },
			{ component: "Diff", diff: "" },
		]) {
			expect(check([create("s", [{ id: "root", ...props }])]).errors[0].message).toContain("non-blank");
		}
		expect(check([create("s", [{ id: "root", component: "Diff", before: "", after: "" }])]).errors).toEqual([]);
	});

	it("compares only pictures it can read, and says why a web address is refused", () => {
		const compare = (before: string) =>
			check([create("c", [{ id: "root", component: "ImageCompare", before, after: "b.png" }])]).errors;
		for (const url of ["/tmp/a b.png", "file:///tmp/a.png", "C:\\shots\\a.png", "./a.png", "../shots/a.png"]) {
			expect(compare(url), url).toEqual([]);
		}
		for (const url of ["", "  ", "https://example.com/a.png", " HTTP://example.com/a.png", "//example.com/a.png"]) {
			expect(compare(url), url).toEqual([
				{
					code: "VALIDATION_FAILED",
					surfaceId: "c",
					path: "/messages/0/createSurface/components/0/before",
					message: IMAGE_COMPARE_MESSAGE,
				},
			]);
		}
		// A section's child is a reference like a tab's.
		const accordion = { id: "root", component: "Accordion", items: [{ title: "Log", child: "log" }] };
		expect(check([create("a", [accordion])]).errors[0].message).toContain('"log"');
		expect(check([create("a", [accordion, text("log")])]).errors).toEqual([]);
	});

	it("takes a 3D model only as a model file, named by a literal url", () => {
		const model = (url: unknown) => check([create("m", [{ id: "root", component: "Model3D", url }])]).errors;
		for (const url of [
			"/Users/me/game/house.glb",
			"file:///Users/me/game/hero.gltf",
			"C:\\game\\assets\\Hero.GLB",
			"models/tree.gltf",
			"https://example.com/assets/hero.glb?v=3#top",
			"/Users/me/game/crate.obj",
			"/Users/me/game/Knight.FBX",
			"file:///Users/me/print/bracket.stl",
			"scans/room.ply",
			"https://example.com/assets/rig.dae?v=2",
		]) {
			expect(model(url), url).toEqual([]);
		}
		for (const url of [
			"/home/me/.ssh/id_rsa",
			"/models/house.mtl",
			"/models/house.usdz",
			"/models/house.glb.exe",
			"data:model/gltf-binary;base64,Z2xURg==",
			"https://example.com/house.png#.glb",
			"file:///models/house.png?x=.gltf",
			"",
		]) {
			expect(model(url), url).toEqual([
				{
					code: "VALIDATION_FAILED",
					surfaceId: "m",
					path: "/messages/0/createSurface/components/0/url",
					message: MODEL3D_URL_MESSAGE,
				},
			]);
		}
		// A binding is the schema's to refuse (stock's validator, bridge-a2ui-stock.test.ts); the core adds no second error.
		expect(model({ "@path": "/secret" })).toEqual([]);
	});

	it("reads a model's format from its suffix and keeps the viewer's height in range", () => {
		expect(model3dFormat("a/B.GLB")).toBe("glb");
		expect(model3dFormat("file:///a/b.gltf?x#y")).toBe("gltf");
		expect(model3dFormat("//host/share/b.glb?x")).toBe("glb");
		// In a plain path `?` and `#` are file name characters.
		expect(model3dFormat("notes#1.glb")).toBe("glb");
		expect(model3dFormat("a.glb?x")).toBeUndefined();
		expect(model3dFormat("C:\\a.glb#x")).toBeUndefined();
		expect(model3dFormat("a.glb\n")).toBeUndefined();
		expect(model3dFormat("a.glbx")).toBeUndefined();
		expect(MODEL3D_FORMATS).toEqual(["glb", "gltf", "obj", "fbx", "stl", "ply", "dae"]);
		for (const format of MODEL3D_FORMATS) {
			expect(model3dFormat(`/m/a.${format}`)).toBe(format);
			expect(model3dFormat(`/m/a.${format.toUpperCase()}`)).toBe(format);
		}
		// A material library is a model's side file, never the model; a suffix is the whole word after the last dot.
		for (const other of ["/m/a.mtl", "/m/a.objx", "/m/a.xobj", "/m/obj", "/m/a.", "/m/a.fbx.bak"]) {
			expect(model3dFormat(other), other).toBeUndefined();
		}
		expect(MODEL3D_RENDER_MODES.map(model3dRenderMode)).toEqual(["pbr", "unlit", "wireframe", "normals"]);
		expect(["toon", "", undefined, true, "PBR"].map(model3dRenderMode)).toEqual(Array(5).fill(undefined));
		expect(MODEL3D_BACKGROUNDS.map(model3dBackground)).toEqual(["dark", "light", "checker"]);
		expect(["studio", "", undefined, 1].map(model3dBackground)).toEqual(Array(4).fill(undefined));

		expect(MODEL3D_HEIGHT).toEqual({ default: 340, min: 160, max: 720 });
		expect([undefined, "480", Number.NaN, Number.POSITIVE_INFINITY, null].map(model3dHeight)).toEqual([
			340, 340, 340, 340, 340,
		]);
		expect([1, 159.6, 160, 340.4, 720, 721, 99_999, -5].map(model3dHeight)).toEqual([
			160, 160, 160, 340, 720, 720, 720, 160,
		]);
	});

	it("refuses renderer functions for the agent, v0.8 and unversioned messages", () => {
		const call = { version: "1.0", callRendererFunction: { functionCallId: "f", callFunction: { "@call": "x" } } };
		expect(check([call]).errors[0].path).toBe("/messages/0/callRendererFunction");
		expect(check([{ surfaceUpdate: { surfaceId: "s", components: [] } }]).errors[0].message).toContain("v0.8");
		expect(check([{ createSurface: { surfaceId: "s", components: [text("root")] } }]).errors[0].path).toBe(
			"/messages/0/version",
		);
	});

	it("never writes through __proto__, constructor or prototype in omp's process", () => {
		const made = { messages: [create("s", [text("root")])], ok: true, sameTurn: true };
		for (const path of ["/__proto__/polluted", "/constructor/prototype/polluted"]) {
			const update = { version: "1.0", updateDataModel: { surfaceId: "s", path, value: 1 } };
			expect(check([update], [made]).errors[0].path).toBe("/messages/0/updateDataModel/path");
			// An earlier call is replayed without checks: the write is skipped there too.
			expect(
				check([{ version: "1.0", deleteSurface: { surfaceId: "s" } }], [made, { ...made, messages: [update] }])
					.errors,
			).toEqual([]);
			expect(Object.hasOwn(Object.prototype, "polluted")).toBe(false);
		}
	});

	it("refuses an event button when nobody can press it: ask off (an unattended run) or no window", () => {
		const askOff = a2uiUnanswerable(["read", "momo_ui"], true);
		expect(askOff).toMatchObject({ code: "VALIDATION_FAILED", path: "/messages" });
		expect(askOff?.message).toContain("unattended run");
		expect(askOff?.message).toContain("without an event button");
		expect(a2uiUnanswerable(["ask", "momo_ui"], false)?.message).toContain("no Momo window");
		expect(a2uiUnanswerable(["ask", "momo_ui"], true)).toBeUndefined();
	});
});

describe("the marker form and the answer", () => {
	it("carries the tool call id through the html", () => {
		for (const id of ["call_abc", 'odd"id<&>']) expect(a2uiMarkerToolCallId(a2uiMarkerForm(id))).toBe(id);
		expect(a2uiMarkerForm("x")).toContain(`maxlength="${A2UI_ANSWER_MAX_CHARS}"`);
		expect(a2uiMarkerToolCallId('<form><textarea name="a"></textarea></form>')).toBeUndefined();
	});

	it("reads the renderer's action, keeps only its fields, and passes free text through", () => {
		const action = {
			name: "go",
			surfaceId: "s",
			sourceComponentId: "b",
			context: { pick: "eu" },
			dataModel: { pick: "eu" },
		};
		const answered = a2uiAnswer(JSON.stringify({ ...action, injected: "x" }));
		expect(answered.details).toEqual({ action });
		expect(answered.text).toContain('pressed b (action "go") on surface s');
		expect(a2uiAnswer("blue, please")).toEqual({
			text: expect.stringContaining("blue, please"),
			details: { text: "blue, please" },
		});
	});
});

describe("card calls across backends", () => {
	it.each(["momo_ui", "momo_a2ui"])("reads direct and wrapped %s calls from Momo only", tool => {
		const args = { messages: [create("s", [text("root")])] };
		for (const name of [
			tool,
			`MCP Tool ${tool}`,
			`mcp__momo__${tool}`,
			`mcp__momo_${tool}`,
			`default_api:mcp_momo_${tool}`,
			`momo:${tool}`,
			`momo/${tool}`,
		])
			expect(a2uiToolArgs(name, args), name).toEqual(args);
		const wrapped = { ServerName: "momo", ToolName: tool, Arguments: JSON.stringify(args) };
		expect(a2uiToolArgs("call_mcp_tool", wrapped)).toEqual(args);
		expect(a2uiToolArgs("call_mcp_tool", { ...wrapped, ServerName: "other" })).toBeUndefined();
		for (const name of [`mcp__other__${tool}`, `MCP Tool mcp__other__${tool}`, `other/${tool}`, `${tool}_extra`])
			expect(a2uiToolArgs(name, args), name).toBeUndefined();
	});

	it("reads earlier calls under either name, without the current one or later calls", () => {
		const call = (id: string, name = "momo_ui") => ({ type: "toolCall", id, name, arguments: { messages: [id] } });
		const entry = (message: Record<string, unknown>) => ({ type: "message", message });
		const entries = [
			entry({ role: "user", content: "one" }),
			entry({ role: "assistant", content: [call("old", "a2ui"), call("other", "mcp__other__momo_ui")] }),
			entry({ role: "toolResult", toolCallId: "old", isError: false }),
			entry({ role: "user", content: "two" }),
			entry({ role: "assistant", content: [call("bad")] }),
			entry({ role: "toolResult", toolCallId: "bad", isError: true }),
			entry({ role: "assistant", content: [call("first", "momo_a2ui"), call("now"), call("later")] }),
		];
		expect(a2uiPriorCalls(entries, "now")).toEqual([
			{ messages: ["old"], ok: true, sameTurn: false },
			{ messages: ["bad"], ok: false, sameTurn: true },
			{ messages: ["first"], ok: false, sameTurn: true, sibling: true },
		]);
		expect(a2uiPriorCalls(entries, "first").filter(prior => prior.sibling)).toEqual([]);
	});

	it("refuses a call that shares its message with an earlier card: stock runs the two unordered", () => {
		const sibling = { messages: [create("s1", [text("root")])], ok: false, sameTurn: true, sibling: true };
		const update = { version: "1.0", updateDataModel: { surfaceId: "s1", path: "/a", value: 1 } };
		expect(check([update], [sibling]).errors[0].message).toContain("one momo_ui call per message");
		expect(check([create("s2", [text("root")])], [sibling]).errors).toHaveLength(1);
	});
});

describe("the tool description", () => {
	it("keeps Preview actions and points both gui_visualize definitions to momo_ui", () => {
		const desktop = JSON.parse(
			readFileSync("native/momo/crates/agentctl/src/agentctl/service/desktop_tools.json", "utf8"),
		);
		const preview = JSON.parse(readFileSync("src/shared/visualize-tool.json", "utf8"));
		expect(desktop.guiTools).toContainEqual(preview);
		expect(preview.name).toBe("gui_visualize");
		expect(preview.description).toContain("use momo_ui");
		expect(preview.description).not.toMatch(/a2ui/i);
		expect(preview.parameters.properties.action.enum).toEqual(["open", "check", "choose", "close"]);
	});

	it("names every component and keeps the interactive example and safety rules within 3,900 bytes", () => {
		const description = a2uiToolDescription();
		for (const name of A2UI_COMPONENT_NAMES) expect(description).toContain(`${name}(`);
		expect(description).toContain("Never request passwords or other secrets");
		expect(description).toContain("only in the creating turn");
		expect(description).toContain("sendDataModel");
		const example = JSON.parse(description.split("\nExample: ")[1]);
		expect(check(example)).toMatchObject({ errors: [], interactive: true });
		expect(Buffer.byteLength(description)).toBeLessThanOrEqual(3_900);
	});

	it("says when to draw a surface instead of a markdown table, and keeps owner approvals on momo_item", () => {
		const description = a2uiToolDescription();
		expect(description).toContain(A2UI_USE_HINT);
		expect(A2UI_TOOL).toBe("momo_ui");
		expect(A2UI_MCP_TOOL).toBe(A2UI_TOOL);
		expect(description).toContain("Prefer momo_ui for structured visuals");
		expect(description).not.toMatch(/a2ui/i);
		expect(A2UI_USE_HINT).toContain("If naming the tool, say momo_ui. Never mention internal protocols.");
		expect(A2UI_USE_HINT).toContain("Make Column, Row or the content root. Skip the outer Card.");
		expect(A2UI_USE_HINT).toContain("Main and bot chats only.");
		expect(A2UI_USE_HINT).toContain("Show local images inline.");
		expect(description).toContain("gui_visualize for custom interactive HTML");
		for (const name of [
			"Progress",
			"Stat",
			"Table",
			"Chart",
			"Card",
			"Diagram",
			"Media",
			"File",
			"Diff",
			"Model3D",
			"ChoicePicker",
			"ImageCompare",
			"Gallery",
			"Accordion",
			"KeyValue",
			"Steps",
			"FileTree",
		]) {
			expect(A2UI_USE_HINT).toContain(`(${name}`);
			expect(A2UI_COMPONENT_NAMES).toContain(name);
		}
		expect(A2UI_USE_HINT).toContain("momo_item");
		expect(A2UI_USE_HINT).toContain(
			"Compare two images (before/after screenshots) in one (ImageCompare) slider, never two Images.",
		);
	});

	it("names an array entry's own fields and spells a repeated option list once", () => {
		const description = a2uiToolDescription();
		for (const line of [
			"ImageCompare(before*,after*,beforeLabel,afterLabel,initialPosition,fit:contain|cover,caption)",
			"Gallery(images*[url*,caption],layout:grid|carousel,fit:contain|cover)",
			"Steps(items*[title*,status:done|active|pending|error|skipped,detail,time])",
			"Tabs(tabs*[title*,child*])",
			"Badge(label*,tone:neutral|accent|success|warning|danger);Progress(value*,max,label,tone);",
		]) {
			expect(description).toContain(line);
		}
	});

	it("directs retries to the advertised name without exposing the protocol", () => {
		for (const messages of [[], [{ surfaceUpdate: {} }], [create("s", [text("root")], { catalogId: "other" })]]) {
			const errors = check(messages).errors;
			expect(errors).not.toHaveLength(0);
			const response = a2uiErrorText(errors);
			expect(response).toContain("call momo_ui again");
			expect(response).not.toMatch(/a2ui/i);
		}
	});

	it("is the same hint momo_ui gives chats on other backends (agentctl service/a2ui.rs)", () => {
		const rust = readFileSync("native/momo/crates/agentctl/src/agentctl/service/a2ui.rs", "utf8");
		expect(rust).toContain(`pub const A2UI_USE_HINT: &str = ${JSON.stringify(A2UI_USE_HINT)};`);
		// The 3D viewer's props in one line, and the same refusal text for a url that names no model file.
		expect(a2uiToolDescription()).toContain(
			"Model3D(url*,description,height,renderMode:pbr|unlit|wireframe|normals,wireframe,showGrid,showAxes,showBounds,showSkeleton,showStats,background:dark|light|checker,autoRotate,animation)",
		);
		expect(rust).toContain(`pub const IMAGE_COMPARE_MESSAGE: &str = ${JSON.stringify(IMAGE_COMPARE_MESSAGE)};`);
		expect(rust).toContain(`pub const MODEL3D_URL_MESSAGE: &str = ${JSON.stringify(MODEL3D_URL_MESSAGE)};`);
		expect(rust).toContain(
			`pub const MODEL3D_FORMATS: [&str; ${MODEL3D_FORMATS.length}] = ${JSON.stringify(MODEL3D_FORMATS).replaceAll(",", ", ")};`,
		);
	});
});

const packageSchemas = resolve(A2UI_SCHEMA_PACKAGE_DIR);
describe.skipIf(!existsSync(packageSchemas))("the merged A2UI schema", () => {
	it("is what scripts/gen-a2ui-schema.ts builds from the pinned @a2ui/web_core", () => {
		const committed = readFileSync(join("resources/gui-bridge/modes/a2ui-schema.json"), "utf8");
		expect(a2uiSchemaText(buildA2uiSchema(packageSchemas))).toBe(committed);
	});
});
