/**
 * Contract tests for the usage row segments: TTFT rides the message object (sibling of duration) and shows only when
 * it differs from the duration; the message time stays out of the row (the reply's actions show it) and only the
 * tooltip names it.
 */
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { AgentMessage } from "../../../shared/rpc-types";
import { I18nProvider } from "../../lib/i18n";
import { useSettingsStore } from "../../stores/settings";
import { UsageRow } from "./UsageRow";

function render(message: AgentMessage): string {
	return renderToStaticMarkup(
		<I18nProvider>
			<UsageRow message={message} />
		</I18nProvider>,
	);
}

const baseMessage: AgentMessage = {
	role: "assistant",
	content: [{ type: "text", text: "answer" }],
	model: "kimi-k3",
	duration: 2400,
	usage: { input: 1200, output: 300, cacheRead: 0, cacheWrite: 0, cost: { total: 0.002 } },
};

// zustand SSR note: useSyncExternalStore's server snapshot is the store's
// INITIAL state, so setState is invisible to renderToStaticMarkup. The tests
// drive the store gate by temporarily mutating the initial-state object
// (restored after each test) — no module mocks.
const initial = useSettingsStore.getInitialState();

beforeEach(() => {
	initial.showTokenUsage = true;
});

afterEach(() => {
	initial.showTokenUsage = false;
});

describe("UsageRow TTFT and time segments", () => {
	it("keeps token counts without a legacy role selector in the row or tooltip", () => {
		const html = render({ ...baseMessage, model: "@default", provider: "google" });
		expect(html).not.toContain("@default");
		expect(html).toContain("1,200 input tokens");
	});

	it("renders TTFT when the message carries it", () => {
		const html = render({ ...baseMessage, ttft: 350 });
		expect(html).toContain("TTFT");
	});

	it("omits the TTFT segment when absent", () => {
		const html = render(baseMessage);
		expect(html).not.toContain("TTFT");
	});

	it("omits TTFT when it reads the same as the duration", () => {
		const html = render({ ...baseMessage, ttft: 2400 });
		expect(html).not.toMatch(/>TTFT /);
		expect(html).toContain("Time to first token: 2.4s");
	});

	it("keeps the message time out of the row", () => {
		const html = render({ ...baseMessage, timestamp: "2026-08-05T14:30:00.000Z" });
		expect(html).not.toMatch(/>\d{2}:\d{2}</);
	});

	it("names every value in the row's tooltip, also those a narrow row leaves out", () => {
		const html = render({ ...baseMessage, ttft: 350, timestamp: "2026-08-05T14:30:00.000Z" });
		const title = /<div class="omp-usage-row[^"]*" title="([^"]*)"/.exec(html)?.[1] ?? "";
		expect(title.split("\n")).toEqual([
			"kimi-k3",
			"1,200 input tokens",
			"300 output tokens",
			"Request cost: $0.0020",
			"Request duration: 2.4s",
			"Time to first token: 350ms",
			"Output throughput: 125.0 tok/s",
			expect.stringMatching(/^Message time: \d{2}:\d{2}$/),
		]);
	});

	it("stays hidden when showTokenUsage is off (schema default)", () => {
		initial.showTokenUsage = false;
		const html = render({ ...baseMessage, ttft: 350, timestamp: "2026-08-05T14:30:00.000Z" });
		expect(html).toBe("");
	});
});
