import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeEach, describe, expect, it } from "vitest";
import { DELEGATION_MODES } from "../../resources/gui-bridge/modes/delegation-contracts";
import { EXPERIENCE_LEVELS, isUserProfile } from "../../resources/gui-bridge/modes/user-profile-contracts";
import { COMPUTER_USE_ENGINES } from "../shared/computer-use";
import { CHROMIUM_BROWSER_IDS } from "../shared/default-browser";
import { isPreviewHomePage, isPreviewSearch } from "../shared/preview-search";
import { REPLY_LANGUAGE_CHOICES } from "../shared/reply-language";
import { CorePort, packBinRefs, unpackBinRefs } from "./core/ports";
import { core, stopCore } from "./core/process";
import { normalizePrefsBinary, PrefsStore } from "./prefs-store";
import { IPC_POLICY } from "./web/ipc-policy";
import type { CoreIpcPortCall } from "./web/ipc-registry";

const dir = mkdtempSync(join(tmpdir(), "prefs-store-"));
let file = "";
let count = 0;

beforeEach(() => {
	file = join(dir, `prefs-${++count}.json`);
});

afterAll(async () => {
	await stopCore();
	rmSync(dir, { recursive: true, force: true });
});

describe("the preference files the core owns", () => {
	it("reads a change in the same tick, a dotted key as a nested path", () => {
		writeFileSync(file, JSON.stringify({ theme: "dark", gui: { sidebar: true } }));
		const prefs = new PrefsStore<Record<string, unknown>>(file);
		const other = new PrefsStore<Record<string, unknown>>(file);

		prefs.set("gui.panelWidth", 320);
		prefs.set("mobileWeb.confirmNewDevices", false);
		expect(other.get("gui")).toEqual({ sidebar: true, panelWidth: 320 });
		expect(other.get("mobileWeb.confirmNewDevices")).toBe(false);
		expect(prefs.has("gui.sidebar")).toBe(true);

		prefs.delete("gui.sidebar");
		prefs.delete("theme");
		expect(prefs.has("gui.sidebar")).toBe(false);
		expect(prefs.get("theme", "light")).toBe("light");
		expect(prefs.store).toEqual({ gui: { panelWidth: 320 }, mobileWeb: { confirmNewDevices: false } });
	});

	it("answers a copy, refuses undefined and keeps a null", () => {
		const prefs = new PrefsStore<Record<string, unknown>>(file);
		prefs.set("layout", { tabs: ["a"] });
		const read = prefs.get("layout") as { tabs: string[] };
		read.tabs.push("b");
		expect(prefs.get("layout")).toEqual({ tabs: ["a"] });

		expect(() => prefs.set("layout", undefined)).toThrow("Use `delete()` to clear values");
		prefs.set("cleared", null);
		expect(prefs.has("cleared")).toBe(true);
		expect(prefs.get("cleared", "fallback")).toBeNull();
	});

	it("writes every change to the file in electron-store's format before the core exits", async () => {
		writeFileSync(file, JSON.stringify({ keep: 1 }));
		const prefs = new PrefsStore<Record<string, unknown>>(file);
		prefs.set("language", "ko");
		prefs.store = { ...prefs.store, proxyUrl: "http://proxy" };
		await stopCore();

		expect(readFileSync(file, "utf8")).toBe(
			JSON.stringify({ keep: 1, language: "ko", proxyUrl: "http://proxy" }, undefined, "\t"),
		);
		// The next core reads it back.
		expect(prefs.get("proxyUrl")).toBe("http://proxy");
	});

	it("answers a change made through another store of the same file, nested or escaped, in the same tick", () => {
		writeFileSync(file, `\uFEFF${JSON.stringify({ gui: { panelWidth: 300 }, language: "en", "a.b": 1 })}`);
		const reader = new PrefsStore<Record<string, unknown>>(file);
		const writer = new PrefsStore<Record<string, unknown>>(file);
		expect(reader.get("gui.panelWidth")).toBe(300);
		expect(reader.get("gui")).toEqual({ panelWidth: 300 });
		expect(reader.get("a\\.b")).toBe(1);
		expect(reader.store).toEqual({ gui: { panelWidth: 300 }, language: "en", "a.b": 1 });

		writer.set("gui", { panelWidth: 420 });
		expect(reader.get("gui.panelWidth")).toBe(420);
		writer.set("a\\.b", 2);
		expect(reader.get("a\\.b")).toBe(2);
		writer.delete("language");
		expect(reader.has("language")).toBe(false);
		expect(reader.store).toEqual({ gui: { panelWidth: 420 }, "a.b": 2 });
	});

	it("refuses a key no value can be written to, and conf's own bookkeeping", () => {
		const prefs = new PrefsStore<Record<string, unknown>>(file);
		expect(() => prefs.set("a[1", 1)).toThrow("The key `a[1` is not a key a value can be written to.");
		expect(() => prefs.set("__internal__.migrations", 1)).toThrow(/__internal__ key/);
		prefs.set("__proto__.polluted", true);
		expect(prefs.store).toEqual({});
	});

	it("reads a key owner's change in the same tick, and its refusal keeps the page's error code", () => {
		const prefs = new PrefsStore<Record<string, unknown>>(file);
		const cwd = join(dir, "work");
		expect(prefs.get("launchProfiles")).toBeUndefined();
		expect(prefs.updateLaunchProfile(cwd, { noRules: true, profile: " p " })).toEqual({
			noRules: true,
			profile: "p",
		});
		expect(prefs.get("launchProfiles")).toEqual({ [cwd]: { noRules: true, profile: "p" } });
		expect(prefs.launchFlags(cwd)).toEqual(["--no-rules", "--profile", "p"]);
		expect(() => prefs.launchProfile("relative")).toThrow("[invalid_launch_profile] Invalid workspace");

		expect(prefs.get("sidebar")).toBeUndefined();
		const pinned = prefs.updateSidebar({ op: "set-session-pinned", path: "/s/1", pinned: true }, "window");
		expect(pinned.change).toEqual({ op: "set-session-pinned", path: "/s/1", pinned: true });
		expect(prefs.get("sidebar")).toMatchObject({ pinnedSessions: ["/s/1"] });
		expect(prefs.moveSidebarPin("/s/1", "/s/2")).toBe(true);
		expect(prefs.get("sidebar")).toMatchObject({ pinnedSessions: ["/s/2"] });
		expect(() => prefs.updateSidebar({ op: "set-everything" }, "web")).toThrow(
			"[invalid_preference_key] Invalid sidebar change",
		);
		expect(prefs.themeSource()).toBe("system");
		prefs.set("theme", "dark");
		expect(prefs.themeSource()).toBe("dark");
		prefs.set("themeName", "matcha");
		expect(prefs.themeSource()).toBe("light");
	});

	it("preserves binary prefs:set payloads in Node Buffer JSON shape instead of numeric-keyed objects", () => {
		const plain = { key: "theme", value: { mode: "dark", tags: ["a", "b"] } };
		expect(normalizePrefsBinary(plain)).toBe(plain);

		const packed = packBinRefs([
			{
				key: "blob",
				value: {
					bytes: new Uint8Array([7, 8, 9]),
					nested: [new Uint8Array(0), new Uint8Array([255])],
				},
			},
		]);
		const unpacked = unpackBinRefs(packed.value, packed.bin as Uint8Array);
		const normalized = normalizePrefsBinary(unpacked) as Array<{
			key: string;
			value: { bytes: Buffer; nested: Buffer[] };
		}>;

		expect(Buffer.isBuffer(normalized[0]?.value.bytes)).toBe(true);
		expect(Buffer.isBuffer(normalized[0]?.value.nested[0])).toBe(true);
		expect(Buffer.isBuffer(normalized[0]?.value.nested[1])).toBe(true);
		expect(JSON.parse(JSON.stringify(normalized[0]?.value))).toEqual({
			bytes: { type: "Buffer", data: [7, 8, 9] },
			nested: [
				{ type: "Buffer", data: [] },
				{ type: "Buffer", data: [255] },
			],
		});

		const prefs = new PrefsStore<Record<string, unknown>>(file);
		prefs.set("blob", normalized[0]?.value);
		expect(prefs.get("blob")).toEqual({
			bytes: { type: "Buffer", data: [7, 8, 9] },
			nested: [
				{ type: "Buffer", data: [] },
				{ type: "Buffer", data: [255] },
			],
		});
	});
});

it("commits page edits before the key-only notification and agrees with the page and bridge contracts", async () => {
	const host = core();
	const profile = mkdtempSync(join(dir, "page-"));
	const prefs = new PrefsStore(join(profile, "prefs.json"));
	const seen: unknown[] = [];
	const models = new CorePort({
		rotationSupport: () => true,
		rotationApplied: (fact: { mode: string; lanes: string[] }) => {
			seen.push([fact.mode, fact.lanes]);
			return true;
		},
		creditSpendApplied: (fact: { enabled: boolean }) => {
			seen.push(fact);
		},
	});
	const port = new CorePort({
		changed(call: CoreIpcPortCall) {
			const effect = call.args?.[0] as { key: string };
			prefs.invalidate(effect.key);
			seen.push([effect, prefs.get(effect.key)]);
		},
	});
	try {
		await host.call("ipc.start", { policy: IPC_POLICY, userData: profile });
		await host.call("models.ipcPort", { port: models.id });
		await host.call("prefs.ipcPort", { port: port.id, prefsFile: prefs.path, locale: "en" });
		const invoke = async (channel: string, payload: unknown) => {
			const { value, bin } = packBinRefs([payload]);
			return (
				await host.call<{ value?: unknown }>(
					"ipc.call",
					{
						channel,
						dir: "invoke",
						caller: { key: "w1", window: 1 },
						args: value,
					},
					{ bin },
				)
			).result.value;
		};
		const set = (key: string, value: unknown) => invoke("prefs:set", { key, value });
		for (const payload of [{}, { key: undefined }]) expect(await invoke("prefs:get", payload)).toEqual({});
		for (const bad of [undefined, null, "fontSize", 42, [], ["fontSize"]]) {
			await expect(invoke("prefs:get", bad)).rejects.toThrow("[invalid_preference_key]");
		}
		for (const key of [null, 123, true, {}]) {
			await expect(invoke("prefs:get", { key })).rejects.toThrow("[invalid_preference_key]");
		}
		expect(prefs.get("blob")).toBeUndefined();
		await set("blob", { bytes: new Uint8Array([7, 8, 9]), nested: [new Uint8Array(0)] });
		const blob = { bytes: { type: "Buffer", data: [7, 8, 9] }, nested: [{ type: "Buffer", data: [] }] };
		expect(seen).toEqual([[{ key: "blob" }, blob]]);
		expect(await invoke("prefs:get", { key: "blob" })).toEqual(blob);
		await set("blob", null);
		expect(await invoke("prefs:get", { key: "blob" })).toBeNull();
		await set("blob", undefined);
		expect(await invoke("prefs:get", { key: "blob" })).toBeUndefined();
		for (const [key, values] of Object.entries({
			replyLanguage: ["auto", "off", ...REPLY_LANGUAGE_CHOICES],
			defaultBrowser: ["auto", "ego", "builtin", ...CHROMIUM_BROWSER_IDS.map(id => `chromium:${id}`)],
			computerUse: COMPUTER_USE_ENGINES,
			delegationMode: DELEGATION_MODES,
			autoTitle: [true, false],
			autoTitleEvolve: [true],
			nextPromptSuggestions: [false],
			nextPromptInline: [true],
			judgeAssist: [true],
		})) {
			for (const value of values) await set(key, value);
			await expect(set(key, "invalid")).rejects.toThrow("[invalid_preference_key]");
		}
		const contract = async (key: string, check: (v: unknown) => boolean, cases: unknown[]) => {
			for (const value of cases) {
				if (check(value)) await set(key, value);
				else await expect(set(key, value)).rejects.toThrow("[invalid_preference_key]");
			}
		};
		await contract("userProfile", isUserProfile, [
			...[null, ...EXPERIENCE_LEVELS].map(experience => ({ name: "이름", experience })),
			{ name: "a\nb", experience: null },
			{ name: "🌍".repeat(33), experience: null },
			{ name: "missing" },
		]);
		await contract("previewHomePage", isPreviewHomePage, [
			"",
			"https://example.com/",
			"https://example.com",
			"file:///tmp",
			null,
		]);
		await contract("previewSearch", isPreviewSearch, [
			{ engine: "google" },
			{ engine: "bing", template: "x" },
			{ engine: "custom", template: "https://example.com/?q=%s" },
			{ engine: "custom", template: "https://%s.example.com/" },
			{ engine: "custom", template: "https://user@example.com/?q=%s" },
		]);
		// Both entry points use the same native writer. Live effects finish before the window hears the change.
		seen.length = 0;
		await set("accountRotation", "drain");
		await set("creditSpend", true);
		await set("localEngineDetect", false);
		expect(seen).toEqual([
			["drain", []],
			[{ key: "accountRotation", machine: true }, "drain"],
			{ enabled: true },
			[{ key: "creditSpend", machine: true }, true],
			[{ key: "localEngineDetect", machine: true }, false],
		]);
		expect(await invoke("account-rotation:get", undefined)).toEqual({ mode: "drain", evenSupported: true });
		expect(await invoke("credit-spend:get", undefined)).toEqual({ enabled: true });
		expect(await invoke("local-engines:get", undefined)).toEqual({ enabled: false });
		const before = seen.length;
		for (const key of ["sidebar", "creditSpend", "accountRotation", "terminalCommands", "localEngineDetect"]) {
			await expect(set(key, "invalid")).rejects.toThrow("[invalid_preference_key]");
		}
		expect(seen).toHaveLength(before);
	} finally {
		port.close();
		models.close();
	}
});
