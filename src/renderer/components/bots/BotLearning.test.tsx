import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { BOTS_COMMAND, type BotLearningRequest, type BotSkill } from "../../../shared/bots";
import { createOmpApi } from "../../../shared/omp-api";
import { type HubSkill, SkillLearningSchema } from "../../../shared/skills-hub";
import { I18nProvider } from "../../lib/i18n";
import { preloadMarkdownPipeline } from "../../lib/markdown";
import { useToastStore } from "../../stores/toast";
import { BotLearning } from "./BotLearning";

beforeAll(() => preloadMarkdownPipeline());

let root: Root;
let skills: BotSkill[];
let failSkills: boolean;
const requests: BotLearningRequest[] = [];
const memory = {
	count: 3,
	lines: 4,
	lineBudget: 8,
	recall: "latest release",
	recent: [{ date: "2026-12-10", text: "Check mobile layout" }],
};
function handle(request: BotLearningRequest) {
	requests.push(request);
	switch (request.op) {
		case "skills":
			if (failSkills) throw new Error("offline");
			return { skills };
		case "toggle":
			skills = skills.map(skill => (skill.name === request.name ? { ...skill, enabled: request.enabled } : skill));
			return null;
		case "delete":
			skills = skills.filter(skill => skill.name !== request.name);
			return null;
		case "preview":
			return { content: "**Verify** first", patches: [{ version: 2, reason: "Add tests", at: null }] };
		case "skillHub":
			return {
				content: "**Verify** first",
				versions: [{ version: 3, at: null, available: true, successes: 2, failures: 1 }],
				patches: [
					{ version: 4, reason: "Check mobile", at: null, fromVersion: 3, evidence: "passed" },
					{ version: 3, reason: "Restore checks", at: null },
					{ version: 2, reason: "Add tests", at: null },
				],
			};
		case "memory":
			return memory;
		case "curate":
			return { ...memory, count: 2, lines: 3, archived: 1 };
	}
}
beforeEach(async () => {
	const { window, document, HTMLElement, Event, Node } = parseHTML("<html><body><div id='app'></div></body></html>");
	for (const [key, value] of Object.entries({
		window,
		document,
		HTMLElement,
		Event,
		Node,
		IS_REACT_ACT_ENVIRONMENT: true,
	})) {
		vi.stubGlobal(key, value);
	}
	requests.length = 0;
	skills = [
		{ name: "check", digest: "sha", generated: true, enabled: true, uses: 4, successRate: 0.75 },
		{ name: "manual", digest: "other", generated: false, enabled: false, uses: 0, successRate: null },
	];
	failSkills = false;
	Reflect.set(
		window,
		"omp",
		createOmpApi({
			async invoke<T>(channel: string, payload: unknown) {
				expect(channel).toBe(BOTS_COMMAND);
				const { request } = payload as { request: BotLearningRequest };
				expect(payload).toMatchObject({
					action: "learning",
					id: request.op === "skillHub" ? "" : "ada",
					device: "peer",
				});
				return handle(request) as T;
			},
			send: vi.fn(),
			on: () => () => {},
		}),
	);
	root = createRoot(globalThis.document.getElementById("app")!);
});
afterEach(async () => {
	await act(async () => root.unmount());
	useToastStore.setState({ toasts: [] });
	vi.unstubAllGlobals();
});
async function mount() {
	await act(async () =>
		root.render(
			<I18nProvider>
				<BotLearning bot={{ id: "ada", device: "peer" }} />
			</I18nProvider>,
		),
	);
}
function click(selector: string) {
	const button = document.querySelector<HTMLButtonElement>(selector);
	if (!button) throw new Error(`Missing ${selector}`);
	return act(async () => button.click());
}

it("reads the selected host's statistics, fetches preview on demand and refreshes after toggling", async () => {
	await mount();
	expect(requests).toEqual([{ op: "skills" }, { op: "memory" }]);
	const text = document.body.textContent;
	expect(text).toContain("Generated");
	expect(text).toContain("4 uses · Success 75%");
	expect(text).toContain("Manual");
	expect(text).toContain("0 uses · Success —");
	expect(text).not.toContain("Unverified");
	await click("[data-learning-skill=check] [aria-expanded]");
	expect(document.querySelector("strong")?.textContent).toBe("Verify");
	expect(document.body.textContent).toContain("Add tests");
	expect(requests.at(-1)).toEqual({ op: "preview", name: "check", digest: "sha" });
	const toggle = "[data-learning-skill=check] [role=switch]";
	await click(toggle);
	expect(requests.at(-2)).toEqual({ op: "toggle", name: "check", digest: "sha", enabled: false });
	expect(document.querySelector(toggle)?.getAttribute("aria-checked")).toBe("false");
});
it("pairs verification with the source revision, distinguishing a proposed rollback from a completed one", async () => {
	const skill = {
		name: "review",
		bot: "ada",
		scope: "bot" as const,
		location: "/ada/review",
		digest: "sha",
		tags: "",
		version: 4,
		enabled: true,
		description: null,
		learned: true,
		generated: true,
		successes: 3,
		failures: 1,
		uses: 4,
		successRate: 0.75,
	};
	skills = [
		{
			...skill,
			evidence: "failed",
			rollbackCandidate: 3,
			patches: [
				{ version: 4, fromVersion: 3, evidence: "passed" },
				{ version: 3, fromVersion: 2, evidence: "failed", restoredVersion: 1 },
				{ version: 2 },
			],
		},
		{ ...skill, name: "audit", evidence: "stale" },
		{ ...skill, name: "verify", evidence: "unverified" },
	] satisfies HubSkill[];
	await mount();
	const text = document.body.textContent;
	expect(text).toContain("Checks outdated");
	expect(text).toContain("Unverified");
	expect(text).toContain("Checks failed");
	expect(text).toContain("Suggested rollback to v3");
	expect(text).not.toContain("Restored v1");
	await click("[data-learning-skill=review] [aria-expanded]");
	const expanded = document.querySelector("[data-learning-skill=review]")!.textContent!;
	expect(expanded).toContain("v3Checks passed→v4Check mobile");
	expect(expanded).toContain("v2Checks failed→v3Restored v1Restore checks");
	expect(expanded).toContain("v2Add tests");
	expect(expanded).not.toContain("v4 · Check mobile");
	expect(expanded.match(/Check mobile/g)).toHaveLength(1);
	expect([...document.querySelectorAll("button")].some(button => button.textContent === "Restore")).toBe(true);
	expect(document.querySelector("strong")?.textContent).toBe("Verify");
	expect(requests.at(-1)).toMatchObject({ op: "skillHub", params: { action: "preview", bot: "ada", name: "review" } });
});
it("accepts legacy summaries and rejects invalid verification metadata", () => {
	expect(SkillLearningSchema.safeParse({}).success).toBe(true);
	expect(SkillLearningSchema.safeParse({ patches: [{ version: 2 }] }).success).toBe(true);
	expect(SkillLearningSchema.safeParse({ evidence: "approved" }).success).toBe(false);
	expect(SkillLearningSchema.safeParse({ rollbackCandidate: -1 }).success).toBe(false);
});
it("only deletes on confirmation and rereads the list", async () => {
	await mount();
	await click('[aria-label="Delete check"]');
	expect(requests).toHaveLength(2);
	const confirm = [...document.querySelectorAll<HTMLButtonElement>("[role=dialog] button")].find(
		b => b.textContent === "Delete",
	);
	expect(confirm).toBeDefined();
	await act(async () => confirm?.click());
	expect(requests.at(-2)).toEqual({ op: "delete", name: "check", digest: "sha" });
	expect(document.querySelector("[data-learning-skill=check]")).toBeNull();
});
it("keeps memory available on a failed skill read and shows the host's new capacity after curation", async () => {
	failSkills = true;
	await mount();
	expect(document.querySelector("[role=alert]")).toBeTruthy();
	expect(document.body.textContent).toContain("latest release");
	expect(document.body.textContent).toContain("Check mobile layout");
	const meter = () => document.querySelector("[role=progressbar]")?.getAttribute("aria-valuenow");
	expect(meter()).toBe("0.5");
	await click("[data-learning-memory] button");
	expect(meter()).toBe("0.375");
	expect(document.body.textContent).toContain("2 entries");
	failSkills = false;
	await click("[data-learning-skills] button");
	expect(document.querySelectorAll("[data-learning-skill]")).toHaveLength(2);
});
