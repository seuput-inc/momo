import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import records from "../../../../native/momo/crates/agentctl/src/agentctl/trace/records.json";
import { BOTS_COMMAND } from "../../../shared/bots";
import { createOmpApi } from "../../../shared/omp-api";
import { I18nProvider, loadLocale, setLanguageOverride } from "../../lib/i18n";
import { BotDecisionTrace } from "./BotDecisionTrace";

let root: Root;
const request = vi.fn();
beforeEach(() => {
	const { window, document, HTMLElement, Event, Node } = parseHTML("<html><body><div id='app'></div></body></html>");
	for (const [key, value] of Object.entries({
		window,
		document,
		HTMLElement,
		Event,
		Node,
		IS_REACT_ACT_ENVIRONMENT: true,
	}))
		vi.stubGlobal(key, value);
	request.mockReset();
	Reflect.set(
		window,
		"omp",
		createOmpApi({
			async invoke<T>(channel: string, payload: unknown) {
				if (channel !== BOTS_COMMAND) return undefined as T;
				return request(payload);
			},
			on: () => () => {},
			send: vi.fn(),
		}),
	);
	root = createRoot(document.getElementById("app")!);
});
afterEach(async () => {
	await act(async () => root.unmount());
	setLanguageOverride(null);
	vi.unstubAllGlobals();
});

async function mount(lang: "ko" | "en" = "en") {
	await loadLocale(lang);
	setLanguageOverride(lang);
	await act(async () =>
		root.render(
			<I18nProvider>
				<BotDecisionTrace />
			</I18nProvider>,
		),
	);
}
async function click(selector: string) {
	const button = document.querySelector<HTMLButtonElement>(selector);
	if (!button) throw new Error(`Missing ${selector}`);
	await act(async () => button.click());
}

const toggle = "[aria-expanded]";
const refresh = '[aria-label="Refresh"]';
it.each(["ko", "en"] as const)("reads on expansion, newest first, and refreshes in %s", async lang => {
	request.mockResolvedValueOnce({ enabled: true, records }).mockResolvedValueOnce({ enabled: true, records: [] });
	await mount(lang);
	expect(request).not.toHaveBeenCalled();
	await click(toggle);
	expect(request).toHaveBeenCalledWith({ action: "decisionTrace", after: 0 });
	const rows = Array.from(document.querySelectorAll("li"), item => item.textContent);
	expect(rows).toHaveLength(records.length);
	expect(rows[0]).toContain(records.at(-1)?.hash);
	expect(rows.at(-1)).toContain("#1");
	expect(rows.join(" ")).not.toContain("bots.trace.");
	expect(rows.join(" ")).toContain(lang === "ko" ? "재계획" : "Replan");
	await click(lang === "ko" ? '[aria-label="새로고침"]' : refresh);
	expect(document.querySelector("li")).toBeNull();
	expect(document.body.textContent).toContain(lang === "ko" ? "아직 기록된 결정이 없어요" : "No decisions yet");
	await click(toggle);
	expect(document.querySelector(refresh)).toBeNull();
});
it("starts only on an explicit click, then reads without starting again", async () => {
	request
		.mockResolvedValueOnce({ enabled: false, records: [] })
		.mockResolvedValueOnce({ enabled: true, records: [] })
		.mockResolvedValueOnce({ enabled: true, records });
	await mount();
	await click(toggle);
	const start = Array.from(document.querySelectorAll("button")).find(b => b.textContent === "Start recording");
	expect(start).toBeTruthy();
	expect(request.mock.calls).toEqual([[{ action: "decisionTrace", after: 0 }]]);
	await act(async () => start?.click());
	expect(document.body.textContent).toContain("No decisions yet");
	expect(document.body.textContent).not.toContain("Start recording");
	await click(refresh);
	expect(request.mock.calls).toEqual([
		[{ action: "decisionTrace", after: 0 }],
		[{ action: "startDecisionTrace" }],
		[{ action: "decisionTrace", after: 0 }],
	]);
	expect(document.querySelectorAll("li")).toHaveLength(records.length);
});
it("does not enable recording or confuse an unavailable host with an empty trace", async () => {
	request
		.mockResolvedValueOnce({ enabled: false, records: [] })
		.mockRejectedValueOnce(new Error("private-error-marker"));
	await mount();
	await click(toggle);
	expect(document.body.textContent).toContain("Recording is off");
	await click(refresh);
	expect(document.querySelector("[role=alert]")).toBeTruthy();
	expect(document.body.innerHTML).not.toContain("private-error-marker");
});
it.each([
	{ event: "finishCheck", accepted: true, prompt: "private-marker" },
	{ event: "cachePrefix", hash: "private-marker" },
	{ event: "cachePrefix", hash: "A".repeat(64) },
	{ event: "cachePrefix", hash: "a".repeat(63) },
	{ event: "cachePrefix", hash: "a".repeat(65) },
	{ event: "cachePrefix", hash: "g".repeat(64) },
	{ event: "schedule", outcome: "private-marker" },
	{ event: "memory", distilled: "private-marker" },
	{ event: "continuation", phase: "private-marker" },
	{ event: "private-marker" },
])("never renders unexpected wire data for $event", async row => {
	request.mockResolvedValueOnce({ enabled: true, records: [{ sequence: 1, ...row }] });
	await mount();
	await click(toggle);
	expect(document.querySelector("[role=alert]")).toBeTruthy();
	expect(document.querySelector("li")).toBeNull();
	expect(document.body.innerHTML).not.toContain("private-marker");
});

it("keeps the newest read after a quick close and reopen", async () => {
	const pending = Promise.withResolvers<unknown>();
	request.mockReturnValueOnce(pending.promise).mockResolvedValueOnce({ enabled: true, records });
	await mount();
	await click(toggle);
	await click(toggle);
	await click(toggle);
	await act(async () => pending.resolve({ enabled: true, records: [] }));
	expect(document.querySelectorAll("li")).toHaveLength(records.length);
});

it("keeps the last valid rows when a refresh returns unexpected fields", async () => {
	request
		.mockResolvedValueOnce({ enabled: true, records })
		.mockResolvedValueOnce({ enabled: true, records: [], error: "private-error-marker" });
	await mount();
	await click(toggle);
	await click(refresh);
	expect(document.querySelectorAll("li")).toHaveLength(records.length);
	expect(document.body.innerHTML).not.toContain("private-error-marker");
});
