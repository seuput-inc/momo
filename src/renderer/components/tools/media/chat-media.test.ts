/**
 * Where the chat finds audio, video and documents: stock tool results carry
 * them only as paths (read's mediaPath, write's resolvedPath, tts's saved file,
 * a browser recording's returned path).
 */
import { describe, expect, it } from "vitest";
import type { ToolEntry } from "../../../stores/tools";
import { workOutcomes } from "../../chat/work/work-view";
import { chatMediaKind, chatReferenceKind, localFilePath, toolResultMedia } from "./chat-media";

describe("chat media kinds", () => {
	it("follows the Files viewer's extension table", () => {
		expect(chatMediaKind("out/demo.MP4")).toBe("video");
		expect(chatMediaKind("clip.webm")).toBe("video");
		expect(chatMediaKind("voice.mp3")).toBe("audio");
		expect(chatMediaKind("speech.wav")).toBe("audio");
		expect(chatMediaKind("notes.md")).toBeNull();
		expect(chatReferenceKind("report.pdf")).toBe("pdf");
		expect(chatReferenceKind("site/index.html")).toBe("html");
		expect(chatReferenceKind("chart.svg")).toBe("image");
		expect(chatReferenceKind("shot.png")).toBe("image");
		expect(chatReferenceKind("out/Q3.xlsx")).toBe("document");
		expect(chatReferenceKind("deck.PPTX")).toBe("document");
		expect(chatReferenceKind("data/rows.csv")).toBe("document");
		expect(chatReferenceKind("old.doc")).toBe("document");
		expect(chatReferenceKind("src/app.ts")).toBeNull();
		expect(chatReferenceKind("dist/app.zip")).toBe("file");
		expect(chatReferenceKind("Momo.dmg")).toBe("file");
		expect(chatReferenceKind("out/part.GLB")).toBe("model3d");
		expect(chatReferenceKind("out/part.stl")).toBe("model3d");
		expect(chatReferenceKind("notes.md")).toBeNull();
	});

	it("reads local paths out of hrefs and leaves web and other schemes alone", () => {
		expect(localFilePath("file:///tmp/my%20clip.mp4")).toBe("/tmp/my clip.mp4");
		expect(localFilePath("out/demo.mp4?t=3#x")).toBe("out/demo.mp4");
		expect(localFilePath("C:\\work\\demo.mp4")).toBe("C:\\work\\demo.mp4");
		expect(localFilePath("https://example.com/demo.mp4")).toBeNull();
		expect(localFilePath("//cdn.example.com/demo.mp4")).toBeNull();
		expect(localFilePath("local://demo.mp4")).toBeNull();
		expect(localFilePath("#demo")).toBeNull();
	});
});

it.each([
	["file:///C:/Users/test/shot.png", "C:/Users/test/shot.png"],
	["file://localhost/c:/My%20Files/%ED%95%9C.png#L10-L20", "c:/My Files/한.png"],
	["file:///Users/test/My%20shot.png", "/Users/test/My shot.png"],
])("decodes the path of a file link: %s", (href, path) => {
	expect(localFilePath(href)).toBe(path);
});

it("preserves a UNC link's authority", () => {
	const href = "file://server/share/a%20b.png";
	expect(localFilePath(href)).toBe("//server/share/a b.png");
});

describe("tool result media", () => {
	it("takes stock read's mediaPath for a video or a sound, not for a picture", () => {
		const read = (mediaPath: string) => ({
			content: [{ type: "text", text: "Read video" }],
			details: { mediaPath },
		});
		expect(toolResultMedia("read", { path: "demo.mp4" }, read("/w/demo.mp4"))).toEqual([
			{ path: "/w/demo.mp4", kind: "video" },
		]);
		expect(toolResultMedia("read", { path: "tone.mp3" }, read("/w/tone.mp3"))).toEqual([
			{ path: "/w/tone.mp3", kind: "audio" },
		]);
		expect(toolResultMedia("read", { path: "shot.png" }, read("/w/shot.png"))).toEqual([]);
	});

	it("shows a 3D model a tool made, by the path the call names when its backend reports none", () => {
		expect(
			toolResultMedia("write", { path: "a.obj" }, { content: [], details: { resolvedPath: "/w/a.obj" } }),
		).toEqual([{ path: "/w/a.obj", kind: "model3d" }]);
		expect(toolResultMedia("write", { file_path: "/w/b.gltf" }, { content: [] })).toEqual([
			{ path: "/w/b.gltf", kind: "model3d" },
		]);
		expect(toolResultMedia("browser", {}, { details: { value: { modelPath: "/tmp/c.glb" } } })).toEqual([
			{ path: "/tmp/c.glb", kind: "model3d" },
		]);
	});

	it("takes a write's resolved path only when it is media", () => {
		expect(
			toolResultMedia("write", { path: "a.webm" }, { content: [], details: { resolvedPath: "/w/a.webm" } }),
		).toEqual([{ path: "/w/a.webm", kind: "video" }]);
		expect(toolResultMedia("write", { path: "a.ts" }, { content: [], details: { resolvedPath: "/w/a.ts" } })).toEqual(
			[],
		);
	});

	it("takes tts's saved file, which may be a wav in place of the requested mp3", () => {
		const local = {
			content: [
				{ type: "text", text: "Saved 44 bytes to out/hi.wav (voice=k/af, codec=wav, backend=local, 24000 Hz)." },
			],
			details: { bytes: 44, codec: "wav" },
		};
		expect(toolResultMedia("tts", { output_path: "out/hi.mp3" }, local)).toEqual([
			{ path: "out/hi.wav", kind: "audio" },
		]);
		expect(toolResultMedia("tts", { output_path: "out/hi.mp3" }, { content: [], details: {} })).toEqual([
			{ path: "out/hi.mp3", kind: "audio" },
		]);
	});

	it("takes the path a browser run returned from tab.recordStop()", () => {
		const result = {
			content: [{ type: "text", text: "ok" }],
			details: {
				url: "https://example.com",
				value: { path: "/tmp/run.webm", durationMs: 1200, contactSheet: "x.png" },
			},
		};
		expect(toolResultMedia("browser", { code: "…" }, result)).toEqual([{ path: "/tmp/run.webm", kind: "video" }]);
		const nested = { details: { value: { recording: { outputPath: "/tmp/a.mp4" } } } };
		expect(toolResultMedia("browser", {}, nested)).toEqual([{ path: "/tmp/a.mp4", kind: "video" }]);
	});

	it("lists a run's media once in the work outcome, across tools and agents", () => {
		const entry = (toolName: string, args: Record<string, unknown>, details: Record<string, unknown>): ToolEntry => ({
			toolName,
			args,
			status: "done",
			streamingArgs: "",
			isError: false,
			startTime: 1,
			endTime: 2,
			result: { content: [], details },
		});
		const outcome = workOutcomes(
			[
				entry("write", { path: "out/demo.webm" }, { resolvedPath: "/w/out/demo.webm" }),
				{ entry: entry("read", { path: "out/demo.webm" }, { mediaPath: "/w/out/demo.webm" }), agentName: "child" },
				entry("tts", { output_path: "tone.mp3" }, {}),
			],
			undefined,
			"/w",
		);
		expect(outcome.media).toEqual([
			{ path: "/w/out/demo.webm", kind: "video" },
			{ path: "tone.mp3", kind: "audio" },
		]);
	});
});
