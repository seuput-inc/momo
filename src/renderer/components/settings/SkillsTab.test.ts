import { parseHTML } from "linkedom";
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { BotLearningRequest } from "../../../shared/bots";
import type { IpcAgentBackendId } from "../../../shared/ipc-types";
import type { RpcSkillDetail, RpcSkillInfo } from "../../../shared/rpc-types";
import type { HomeSkill } from "../../../shared/skills-hub";
import { I18nProvider } from "../../lib/i18n";
import { learningActivity } from "../../lib/learning-activity";
import { preloadMarkdownPipeline } from "../../lib/markdown";
import { resetTabRoute } from "../../lib/tab-routing";
import { useModelStore } from "../../stores/model";
import { useSessionStore } from "../../stores/session";
import { setFocusedSessionRuntime } from "../../stores/session-runtime-context";
import { useTabsStore } from "../../stores/tabs";
import { BotLearning } from "../bots/BotLearning";
import { combineSkills, filterSkills, SkillsTab } from "./SkillsTab";

const { document, window, Event, HTMLElement, Node } = parseHTML("<html><body></body></html>");
const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.Event = Event;
globals.HTMLElement = HTMLElement;
globals.Node = Node;
globals.IS_REACT_ACT_ENVIRONMENT = true;

interface TestElement {
	textContent: string | null;
	remove(): void;
	dispatchEvent(event: object): boolean;
}

let root: Root | null = null;
let container: TestElement | null = null;

async function flush(): Promise<void> {
	await act(async () => {
		await Promise.resolve();
		await Promise.resolve();
	});
}

afterEach(async () => {
	if (root) await act(async () => root?.unmount());
	container?.remove();
	root = null;
	container = null;
	setFocusedSessionRuntime(null);
	useSessionStore.getState().reset();
	useModelStore.getState().reset();
	useTabsStore.getState().reset();
	resetTabRoute();
	vi.restoreAllMocks();
});

function skill(partial: Partial<RpcSkillInfo> & { name: string }): RpcSkillInfo {
	return {
		description: "",
		source: "native:user",
		enabled: true,
		location: "/tmp/SKILL.md",
		provider: "native",
		providerName: "OMP",
		level: "user",
		managed: false,
		hidden: false,
		...partial,
	};
}

describe("Skills settings filtering", () => {
	const skills = combineSkills(
		[],
		[
			skill({ name: "release-review", description: "Review releases", level: "project" }),
			skill({
				name: "managed-notes",
				description: "Capture notes",
				provider: "omp-managed",
				providerName: "Managed Skills",
				managed: true,
			}),
			skill({ name: "disabled-research", description: "Search the web", enabled: false, provider: "codex" }),
		],
	);

	it("combines global search with the selected status/source filter", () => {
		expect(filterSkills(skills, "review", "project").map(item => item.name)).toEqual(["release-review"]);
		expect(filterSkills(skills, "notes", "all", "managed").map(item => item.name)).toEqual(["managed-notes"]);
		expect(filterSkills(skills, "web", "enabled")).toEqual([]);
	});

	it("distinguishes disabled, managed, project, and user views", () => {
		expect(filterSkills(skills, "", "all", "disabled").map(item => item.name)).toEqual(["disabled-research"]);
		expect(filterSkills(skills, "", "all", "managed").map(item => item.name)).toEqual(["managed-notes"]);
		expect(filterSkills(skills, "", "project").map(item => item.name)).toEqual(["release-review"]);
		expect(filterSkills(skills, "", "global").map(item => item.name)).toEqual(["disabled-research", "managed-notes"]);
	});

	it.each([
		"/app/resources/momo-builtin/ponytail/skills/ponytail/SKILL.md",
		"/profile/builtin-skill-packs/ponytail/skills/ponytail/SKILL.md",
		"C:\\Profile\\builtin-skill-packs\\ponytail\\skills\\ponytail\\SKILL.md",
	])("recognizes pack locations from older hosts at %s", location => {
		const rows = combineSkills([], [skill({ name: "ponytail", location })]);
		expect(filterSkills(rows, "", "builtin").map(row => row.name)).toEqual(["ponytail"]);
	});
});

const item = {
	name: "review",
	scope: "bot" as const,
	bot: "ada",
	location: "/ada/skills/review/SKILL.md",
	enabled: true,
	learned: true,
	generated: true,
	tags: "[quality, ui]",
	description: null,
	uses: 12,
	successes: 11,
	failures: 1,
	successRate: 11 / 12,
	version: 3,
	digest: "digest",
};

const home: HomeSkill = {
	scope: "home",
	name: "review",
	description: "Check the release",
	location: "skills/review/SKILL.md",
	enabled: true,
};

it("keeps home skills distinct from managed skills and built-ins with the same name", () => {
	const builtin = {
		...home,
		scope: "builtin" as const,
		pack: "demo",
		location: "/packs/review/SKILL.md",
		hidden: false,
	};
	const rows = combineSkills([item], [], [builtin], [home]);
	expect(rows.map(row => row.scope)).toEqual(["bot", "home", "builtin"]);
	expect(filterSkills(rows, "release", "home").map(row => row.home)).toEqual([home]);
	expect(filterSkills(rows, "", "all", "managed").map(row => row.native)).toEqual([item]);
	expect(filterSkills(combineSkills([item], [], [builtin]), "", "home")).toEqual([]);
});

it("merges equivalent locations without hiding same-named bot and project skills", () => {
	const project = {
		...item,
		scope: "project" as const,
		bot: null,
		location: "/repo/.momo/skills/review/SKILL.md",
		learned: false,
	};
	const rows = combineSkills(
		[item, project],
		[skill({ name: item.name, location: item.location }), skill({ name: "builtin", level: "native" })],
	);
	expect(rows).toHaveLength(3);
	expect(filterSkills(rows, "", "all", "managed")).toHaveLength(2);
	expect(
		filterSkills(rows, "Review", "learned", "tag:quality", "Ara", [{ id: "ada", name: "Ara" }]).map(r => r.native),
	).toEqual([item]);
	expect(filterSkills(rows, "", "project", "tag:ui").map(r => r.native)).toEqual([project]);
	expect(filterSkills(rows, "", "bot", "tag:docs")).toEqual([]);
	expect(filterSkills(rows, "", "builtin").map(r => r.name)).toEqual(["builtin"]);
});

async function mountHub(backend?: IpcAgentBackendId, device?: string) {
	setFocusedSessionRuntime("tab-1");
	useSessionStore.setState({ status: "ready", cwd: "/repo" });
	useTabsStore.setState({
		activeTabId: "tab-1",
		tabs: [{ id: "tab-1", cwd: "/repo", status: "ready", kind: "agent", device, backend, unreadDone: false }],
		bundles: new Map(),
	});
	resetTabRoute();
	container = document.createElement("div") as unknown as TestElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
	await act(async () => root?.render(createElement(I18nProvider, null, createElement(SkillsTab, { query: "" }))));

	await flush();
}

describe("Skills settings management", () => {
	const learning = async () => ({ skills: [item], bots: [], catalog: [], unavailable: [] });
	const builtins = [
		["skills", "momo"],
		["formal", "momo-formal-verify"],
		["ponytail", "ponytail"],
		["ponytail", "ponytail-audit"],
		["ponytail", "ponytail-debt"],
		["ponytail", "ponytail-gain"],
		["ponytail", "ponytail-help"],
		["ponytail", "ponytail-review"],
		["matt", "grilling"],
		["interfaces", "better-ui"],
		["pstack", "poteto-mode"],
		["ecc", "rust-patterns"],
	].map(([pack, name]) => ({
		name,
		pack,
		scope: "builtin" as const,
		location: `/resources/momo-builtin/${pack}/skills/${name}/SKILL.md`,
		enabled: true as const,
		hidden: pack === "pstack" || pack === "ecc",
		description: "Instructions",
	}));
	const disconnected = { success: false, code: "bridge_disconnected", error: "gui-bridge not connected" };
	const backends: (IpcAgentBackendId | undefined)[] = [
		{ kind: "provider_cli", provider: "claude_code" },
		{ kind: "provider_cli", provider: "codex" },
		{ kind: "provider_cli", provider: "antigravity" },
		{ kind: "provider_cli", provider: "generic_pty" },
		{ kind: "direct_api", provider: "open_ai" },
		undefined,
	];
	it.each([...backends, { kind: "omp" } as const])("lists every active pack from the host on %j", async backend => {
		const getSkills = vi.fn(async () => ({ success: true, data: { skills: [] } }));
		Reflect.set(window, "omp", {
			rpc: { getSkills },
			bots: { learning: async () => ({ ...(await learning()), builtins }) },
		});
		useModelStore.setState({ nativeBackend: true });
		await mountHub(backend);
		for (const { name, pack } of builtins) {
			const row = document.querySelector(`[data-skill="${name}"]`);
			expect(row?.textContent).toContain("Built-in");
			expect(row?.textContent).toContain(pack);
			expect(row?.querySelector('[role="switch"]')).toBeNull();
		}
	});
	it.each([true, false])("shows Ponytail once when the plugin is installed (enabled %s)", enabled => {
		const pack = builtins.filter(s => s.pack === "ponytail");
		const plugin = pack.map(({ name }) =>
			skill({
				name,
				enabled,
				provider: "omp-plugins",
				source: "omp-plugins:user",
				location: `/home/.omp/plugins/cache/plugins/ponytail___ponytail___1.0.0/skills/${name}/SKILL.md`,
			}),
		);
		const rows = combineSkills([], plugin, pack);
		expect(rows.map(row => row.builtin)).toEqual(pack);
		expect(combineSkills([], plugin).map(row => row.provider)).toEqual(plugin);
	});
	it("keeps local Ponytail skills alongside the pack and drops only the plugin copy", () => {
		const name = "ponytail";
		const bot = { ...item, name, location: "/ada/skills/ponytail/SKILL.md" };
		const local = { ...bot, bot: null, scope: "project" as const, location: "/repo/.momo/skills/ponytail/SKILL.md" };
		const user = { ...local, scope: "global" as const, location: "/home/.momo/skills/ponytail/SKILL.md" };
		const project = skill({
			name,
			level: "project",
			source: "native:project",
			location: "/repo/.omp/skills/ponytail/SKILL.md",
		});
		const global = skill({ name, location: "/home/.omp/skills/ponytail/SKILL.md" });
		const plugin = skill({
			name,
			provider: "claude-plugins",
			source: "claude-plugins:user",
			location: "/home/.claude/plugins/cache/ponytail/ponytail/1.0.0/skills/ponytail/SKILL.md",
		});
		const rows = combineSkills([bot, local, user], [project, global, plugin], builtins);
		const locations = (scope: string) =>
			filterSkills(rows, "", scope).map(row => row.native?.location ?? row.provider?.location);
		expect(locations("bot")).toEqual([bot.location]);
		expect(locations("project")).toEqual([local.location, project.location]);
		expect(locations("global")).toEqual([user.location, global.location]);
		expect(filterSkills(rows, "", "builtin").filter(row => row.name === name)).toHaveLength(1);
	});
	it("searches by pack and ignores stale provider copies, including packs switched off since launch", () => {
		const providers = [
			skill({ name: "poteto-mode", location: "/app/momo-builtin/pstack/skills/poteto-mode/SKILL.md" }),
			skill({ name: "rust-patterns", location: "/app/builtin-skill-packs/ecc/skills/rust-patterns/SKILL.md" }),
			skill({ name: "personal" }),
		];
		const rows = combineSkills(
			[],
			providers,
			builtins.filter(skill => skill.pack !== "ecc"),
		);
		expect(filterSkills(rows, "", "builtin", "all", "pstack").map(row => row.name)).toEqual(["poteto-mode"]);
		expect(rows.filter(row => row.name === "poteto-mode")).toHaveLength(1);
		expect(rows.some(row => row.name === "rust-patterns")).toBe(false);
		expect(filterSkills(rows, "", "global").map(row => row.name)).toEqual(["personal"]);
		expect(filterSkills(combineSkills([], providers, []), "", "builtin")).toEqual([]);
	});
	it.each([undefined, "peer"])("previews manual-only pack skills read-only on host %s", async device => {
		const read = vi.fn(async (_id: string, _device: string | null, request: BotLearningRequest) => {
			if (request.op === "skillHub" && request.params.action === "preview")
				return { content: "# Playbook body", versions: [], patches: [] };
			return { ...(await learning()), builtins };
		});
		Reflect.set(window, "omp", { bots: { learning: read } });
		await mountHub({ kind: "provider_cli", provider: "codex" }, device);
		const row = document.querySelector("[data-skill=poteto-mode]");
		expect(read).toHaveBeenCalledTimes(1);
		await act(async () =>
			row?.querySelector("[aria-expanded]")?.dispatchEvent(new Event("click", { bubbles: true, cancelable: true })),
		);
		await flush();
		expect(read).toHaveBeenCalledWith("", device ?? null, {
			op: "skillHub",
			params: { action: "preview", scope: "builtin", name: "poteto-mode", cwd: "/repo" },
		});
		expect(row?.textContent).toContain("Manual only");
		expect(row?.textContent).toContain("Playbook body");
		expect(row?.querySelectorAll("button")).toHaveLength(1);
	});
	it.each([undefined, "peer"])("previews home skills without a session or write actions on host %s", async device => {
		await preloadMarkdownPipeline();
		const read = vi.fn(async (_id: string, _device: string | null, request: BotLearningRequest) => {
			if (request.op === "skillHub" && request.params.action === "preview")
				return { content: "# Review checklist\n\n[local file](file:///tmp/local.md)", versions: [], patches: [] };
			return { ...(await learning()), home: [home] };
		});
		Reflect.set(window, "omp", { bots: { learning: read } });
		await mountHub({ kind: "provider_cli", provider: "codex" }, device);
		expect(document.querySelector('option[value="home"]')?.textContent).toBe("Home repo");
		const rows = Array.from(document.querySelectorAll("[data-skill=review]"));
		expect(rows).toHaveLength(2);
		const row = rows.find(r => r.textContent?.includes("Home repo"));
		expect(row?.querySelector('[role="switch"]')).toBeNull();
		await act(async () =>
			row?.querySelector("[aria-expanded]")?.dispatchEvent(new Event("click", { bubbles: true, cancelable: true })),
		);
		await flush();
		expect(read).toHaveBeenCalledWith("", device ?? null, {
			op: "skillHub",
			params: { action: "preview", scope: "home", name: home.name, cwd: "/repo" },
		});
		expect(row?.textContent).toContain(home.location);
		expect(row?.textContent).toContain("Review checklist");
		expect(row?.textContent).toContain("local file");
		expect(row?.querySelector("a")).toBeNull();
		expect(row?.querySelectorAll("button")).toHaveLength(1);
	});
	it("shows the hub while provider discovery is still pending", async () => {
		const pending = Promise.withResolvers<unknown>();
		Reflect.set(window, "omp", {
			rpc: { getSkills: () => pending.promise },
			bots: { learning: async () => ({ ...(await learning()), builtins }) },
		});
		await mountHub({ kind: "omp" });
		expect(document.querySelector("[data-skill=ponytail]")).not.toBeNull();
		await act(async () => pending.resolve({ success: true, data: { skills: [skill({ name: "custom" })] } }));
		expect(document.querySelector("[data-skill=custom]")).not.toBeNull();
	});
	it.each(backends)("shows the native hub without bridge calls for %j", async backend => {
		const getSkills = vi.fn(async () => disconnected);
		Reflect.set(window, "omp", { rpc: { getSkills }, bots: { learning } });
		// Known backend wins even before the model store hydrates.
		useModelStore.setState({ nativeBackend: !backend });
		await mountHub(backend);
		expect(getSkills).not.toHaveBeenCalled();
		expect(document.querySelector("[data-skill=review]")).not.toBeNull();
		expect(document.body.textContent).toContain("New managed skill");
		expect(document.body.textContent).not.toContain(disconnected.error);
		await click("Catalog");
	});

	it.each([
		async () => ({ ...disconnected, error: "Disconnected by code" }),
		async () => {
			throw new Error(disconnected.error);
		},
	])("keeps the native inventory on a disconnected bridge", async read => {
		const getSkills = vi.fn(read);
		Reflect.set(window, "omp", { rpc: { getSkills }, bots: { learning } });
		useModelStore.setState({ nativeBackend: true });
		await mountHub({ kind: "omp" });
		expect(getSkills).toHaveBeenCalledTimes(1);
		expect(document.querySelector("[data-skill=review]")).not.toBeNull();
		expect(document.body.textContent).toContain("New managed skill");
		expect(document.body.textContent).not.toContain(disconnected.error);
		expect(document.body.textContent).not.toContain("Disconnected by code");
	});

	it("keeps unrelated bridge errors visible", async () => {
		Reflect.set(window, "omp", {
			rpc: { getSkills: async () => ({ success: false, error: "Provider read failed" }) },
			bots: { learning },
		});
		await mountHub({ kind: "omp" });
		expect(document.body.textContent).toContain("Provider read failed");
	});

	it("imports a provider skill through review and keeps the original read-only", async () => {
		const listed = skill({
			name: "existing-skill",
			description: "Existing skill",
			managed: true,
			location: "/home/test/.omp/skills/existing-skill/SKILL.md",
		});
		const detail: RpcSkillDetail = { ...listed, body: "# Existing" };
		const getSkills = vi.fn(async () => ({ success: true as const, data: { skills: [listed] } }));
		const getSkillDetail = vi.fn(async () => ({ success: true as const, data: detail }));
		Reflect.set(window, "omp", { rpc: { getSkills, getSkillDetail }, bots: { learning } });
		await mountHub({ kind: "omp" });
		const row = document.querySelector('[data-skill="existing-skill"]');
		expect(row?.querySelector('[role="switch"]')).toBeNull();
		await act(async () =>
			row?.querySelector("[aria-expanded]")?.dispatchEvent(new Event("click", { bubbles: true, cancelable: true })),
		);
		await flush();
		expect(row?.textContent).not.toContain("Edit");
		await click("Import");
		expect(document.querySelector("form input")?.getAttribute("value")).toBe(listed.location);
	});

	it.each([...backends, { kind: "omp" } as const])("saves new skills via the native hub on %j", async backend => {
		const learn = vi.fn(learning);
		const getSkills = vi.fn(async () => disconnected);
		Reflect.set(window, "omp", { rpc: { getSkills }, bots: { learning: learn } });
		useModelStore.setState({ nativeBackend: true });
		await mountHub(backend);
		await click("New managed skill");
		expect(document.body.textContent).toContain("Create managed skill");
		expect(document.querySelector("textarea")).not.toBeNull();
		for (const [selector, value] of [
			['input[placeholder="my-skill"]', "audit"],
			['input[placeholder^="When should"]', "Review releases"],
			["textarea", "Run checks."],
		]) {
			const input = document.querySelector(selector) as unknown as Record<string, unknown>;
			const key = Object.keys(input).find(k => k.startsWith("__reactProps$"));
			if (!key) throw new Error("Missing React field");
			const props = input[key] as { onChange: (e: object) => void };
			await act(async () => props.onChange({ target: { value } }));
		}
		await click("Save");
		expect(learn).toHaveBeenCalledWith("", null, {
			op: "skillHub",
			params: {
				action: "create",
				scope: "global",
				cwd: "/repo",
				name: "audit",
				description: "Review releases",
				body: "Run checks.",
			},
		});
		expect(document.querySelector("textarea")).toBeNull();
	});
});

const click = async (label: string) => {
	const button = Array.from(document.querySelectorAll("button")).find(b => b.textContent === label);
	if (!button) throw new Error(`Missing ${label}`);
	await act(async () => button.dispatchEvent(new Event("click", { bubbles: true, cancelable: true })));
	await flush();
};
it("routes the version viewer, promotion and rollback to the selected bot host", async () => {
	const learning = vi.fn(async (_id: string, _device: string | null, request: BotLearningRequest) => {
		if (request.op === "skills") return { skills: [item] };
		if (request.op === "memory")
			return { count: 0, lines: 0, lineBudget: 8, recent: [], archived: null, recall: null };
		if (request.op === "skillHub" && request.params.action === "preview")
			return {
				markdown: "Review changes",
				content: "Review changes",
				patches: [],
				versions: [{ version: 2, available: true, at: null, successes: 3, failures: 1 }],
			};
		return null;
	});
	Reflect.set(window, "omp", { bots: { learning } });
	container = document.createElement("div") as unknown as TestElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
	await act(async () =>
		root?.render(
			createElement(I18nProvider, null, createElement(BotLearning, { bot: { id: "ada", device: "peer" } })),
		),
	);
	expect(document.body.textContent).toContain("v3");
	expect(learning).toHaveBeenCalledTimes(2);
	const open = document.querySelector("[data-learning-skill=review] [aria-expanded]");
	await act(async () => open?.dispatchEvent(new Event("click", { bubbles: true, cancelable: true })));
	const ref = { scope: "bot", bot: "ada", name: "review", digest: "digest" };
	expect(learning).toHaveBeenCalledWith("", "peer", { op: "skillHub", params: { ...ref, action: "preview" } });
	await click("Edit");
	expect(document.querySelector("textarea")?.defaultValue).toBe("Review changes");
	await click("Cancel");
	await click("Promote to global");
	expect(learning).toHaveBeenCalledWith("", "peer", { op: "skillHub", params: { ...ref, action: "promote" } });
	await click("Restore");
	expect(learning).toHaveBeenCalledWith("", "peer", {
		op: "skillHub",
		params: { ...ref, action: "rollback", version: 2 },
	});
});

it.each([
	["catalog", "input.skills.searchLabel"],
	["scan", "tools.label.security_scan"],
	["install", "marketplace.install"],
])("labels %s activity without exposing the source path", (action, labelKey) => {
	expect(learningActivity("momo_skill", { action, source: "/private/SKILL.md" })).toEqual({ kind: "skill", labelKey });
});

describe("Skill catalog review", () => {
	it.each(["pass", "warning", "danger"])("enforces %s before sending install", async risk => {
		const calls: string[] = [];
		const source = "https://github.com/example/skills/tree/main/check";
		const candidate = {
			name: "check",
			digest: "verified",
			content: "# Instructions",
			review: {
				risk,
				findings:
					risk === "pass"
						? []
						: [{ risk, line: 4, rule: risk === "danger" ? "injection" : "network", text: "review this line" }],
			},
		};
		const learning = vi.fn(
			async (_id: string, _device: string | null, { params }: { params: { action: string } }) => {
				calls.push(params.action);
				if (params.action === "list")
					return {
						skills: [],
						bots: [],
						unavailable: [],
						catalog: [{ name: "check", source, category: "quality", group: "community" }],
					};
				if (params.action === "scan") return candidate;
				return { installed: "check" };
			},
		);
		Reflect.set(window, "omp", {
			rpc: { getSkills: async () => ({ success: true, data: { skills: [] } }) },
			bots: { learning },
		});
		await mountHub();
		expect(learning.mock.calls[0][0]).toBe("");
		await click("Catalog");
		await click("Install");
		if (risk !== "pass") {
			expect(calls).toEqual(["list", "scan"]);
			expect(document.querySelector("[data-skill-review]")?.textContent).toContain("review this line");
			if (risk === "danger") {
				expect(document.querySelector("[data-skill-review]")?.textContent).toContain("Blocked");
				expect(document.querySelector("[data-skill-review]")?.textContent).toContain("Prompt injection");
				return;
			}
			await click("Install with warnings");
		}
		expect(calls).toEqual(["list", "scan", "install", "list"]);
		expect(learning.mock.calls[2][2].params).toMatchObject({
			action: "install",
			source,
			scope: "global",
			digest: "verified",
			acceptWarning: risk === "warning",
		});
	});
});
