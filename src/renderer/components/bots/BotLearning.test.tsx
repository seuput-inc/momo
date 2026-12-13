import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { BOTS_COMMAND, type BotLearningRequest, type BotSkill } from "../../../shared/bots";
import { createOmpApi } from "../../../shared/omp-api";
import { I18nProvider } from "../../lib/i18n";
import { useToastStore } from "../../stores/toast";
import { BotLearning } from "./BotLearning";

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
				expect(payload).toMatchObject({ action: "learning", id: "ada", device: "peer" });
				return handle((payload as { request: BotLearningRequest }).request) as T;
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
	await click("[data-learning-skill=check] [aria-expanded]");
	expect(document.querySelector("strong")?.textContent).toBe("Verify");
	expect(document.body.textContent).toContain("Add tests");
	expect(requests.at(-1)).toEqual({ op: "preview", name: "check", digest: "sha" });
	const toggle = "[data-learning-skill=check] [role=switch]";
	await click(toggle);
	expect(requests.at(-2)).toEqual({ op: "toggle", name: "check", digest: "sha", enabled: false });
	expect(document.querySelector(toggle)?.getAttribute("aria-checked")).toBe("false");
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
