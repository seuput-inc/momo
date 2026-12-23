import { parseHTML } from "linkedom";
import { act, type ReactElement } from "react";
import type { Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { AgentMessage } from "../../../shared/rpc-types";
import { I18nProvider } from "../../lib/i18n";
import { en } from "../../locales/en";
import { ko } from "../../locales/ko";
import { useMessagesStore } from "../../stores/messages";
import { useSubagentsStore } from "../../stores/subagents";
import { type ToolEntry, toolEntriesState, useToolsStore } from "../../stores/tools";
import { readStyles } from "../../styles/stylesheet-test-source";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Element,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
});
Object.assign(window, { requestAnimationFrame: () => 0, cancelAnimationFrame: () => {} });

// React DOM must initialize after linkedom globals; static imports initialize it too early.
const { createRoot } = await import("react-dom/client");
const { ExecutionGroup } = await import("./ExecutionGroup");
const { ToolCard } = await import("../tools/ToolCard");
const { WorkNotes } = await import("./work/WorkNotes");
const { OutputMeter } = await import("./TurnOutputMeter");

const stylesheet = readStyles("components");
const realLocalStorage = (globalThis as Record<string, unknown>).localStorage;
let container: HTMLElement;
let root: Root | undefined;

/** Bodies of every `@container <query> { … }` block, braces balanced. */
function containerBlocks(query: string): string {
	const blocks: string[] = [];
	let from = 0;
	for (;;) {
		const start = stylesheet.indexOf(`@container ${query} {`, from);
		if (start === -1) return blocks.join("\n");
		let depth = 0;
		let index = stylesheet.indexOf("{", start);
		const open = index;
		for (; index < stylesheet.length; index++) {
			if (stylesheet[index] === "{") depth++;
			else if (stylesheet[index] === "}" && --depth === 0) break;
		}
		blocks.push(stylesheet.slice(open + 1, index));
		from = index;
	}
}

function rule(css: string, selector: string): string {
	const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
	return css.match(new RegExp(`(?:^|[\\s}])${escaped} \\{([^}]+)\\}`))?.[1] ?? "";
}

function setLanguage(lang: "en" | "ko"): void {
	(globalThis as Record<string, unknown>).localStorage = {
		getItem: (key: string) => (key === "omp.lang" ? lang : null),
		setItem: () => {},
	};
}

async function mount(element: ReactElement): Promise<void> {
	container = document.createElement("div") as unknown as HTMLElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
	await act(async () => root?.render(<I18nProvider>{element}</I18nProvider>));
}

afterEach(async () => {
	await act(async () => root?.unmount());
	container?.remove();
	root = undefined;
	(globalThis as Record<string, unknown>).localStorage = realLocalStorage;
	useToolsStore.getState().reset();
	useMessagesStore.getState().reset();
	useSubagentsStore.getState().reset();
	vi.useRealTimers();
});

function entry(patch: Partial<ToolEntry>): ToolEntry {
	return {
		toolName: "bash",
		args: {},
		status: "running",
		streamingArgs: "",
		result: null,
		isError: false,
		startTime: 1,
		endTime: null,
		...patch,
	};
}

async function mountGroup(entries: [string, ToolEntry][]): Promise<void> {
	useToolsStore.setState(toolEntriesState(entries));
	await mount(
		<ExecutionGroup
			expanded={false}
			onExpandedChange={() => {}}
			stepCount={entries.length}
			toolCallIds={entries.map(([id]) => id)}
			live
		>
			{entries.map(([id, tool]) => (
				<ToolCard key={id} toolCallId={id} toolName={tool.toolName} args={tool.args} />
			))}
		</ExecutionGroup>,
	);
}

describe("work card on a narrow window (#21)", () => {
	it("uses the whole touch head for disclosure and keeps Copy above it", async () => {
		await mount(
			<ExecutionGroup expanded={false} onExpandedChange={() => {}} stepCount={1} toolCallIds={["run"]}>
				<div />
			</ExecutionGroup>,
		);
		// mobile.css positions other buttons relative, which traps their ::after inside the button.
		expect(container.querySelector(".omp-execution-group-header[data-row-hit]")).not.toBeNull();
		const head = ".omp-execution-group > .omp-live-step > .omp-work-head";
		expect(rule(stylesheet, head)).toContain("position: relative");
		expect(rule(stylesheet, `html[data-input="touch"] ${head}`)).toContain("min-height: var(--sc-touch-target)");
		expect(rule(stylesheet, ".omp-execution-group-header::after")).toContain("inset: 0");
		// The crossfade's raised incoming frame otherwise intercepts taps on the title.
		expect(rule(stylesheet, ".omp-work-head-text")).toContain("isolation: isolate");
		expect(stylesheet).toMatch(/\.omp-work-head-side \.omp-work-copy \{[^}]*z-index: var\(--sc-z-raised\)/);
	});

	it("reserves the live title and preview column beside a long clock and meter", () => {
		const medium = containerBlocks("omp-workspace (max-width: 48rem)");
		const head = rule(medium, '.omp-execution-group[data-state="running"] > .omp-live-step > .omp-work-head');
		expect(head).toContain("minmax(min(10rem, 40%), 1fr)");
	});

	it("folds only the redundant skill chip and its otherwise empty row", () => {
		const card = document.createElement("div");
		card.innerHTML = `<div class="omp-live-step" data-compact>
			<div class="omp-work-facts"><div class="omp-work-metrics"><button data-work-finding="skills"></button></div></div>
			<div class="omp-work-images"></div><div class="omp-work-context"></div><div class="omp-work-notes"></div>
			<div class="omp-children-at-work"></div><div class="omp-work-map"></div>
		</div>`;
		const hidden = [...stylesheet.matchAll(/([^{}]*\[data-compact\][^{}]*)\{[^{}]*display:\s*none;[^{}]*\}/g)]
			.map(match => match[1]?.replace(/\/\*[\s\S]*?\*\//g, "").trim())
			.join(",");
		const folded = () =>
			[...card.querySelectorAll(hidden)].map(node => node.className || node.getAttribute("data-work-finding"));
		expect(folded()).toEqual(["omp-work-facts", "skills"]);
		for (const name of ["pull-request", "preview", "changes", "tests", "intermediate"]) {
			const chip = document.createElement("button");
			chip.setAttribute("data-work-finding", name);
			card.querySelector(".omp-work-metrics")?.append(chip);
			expect(folded()).toEqual(["skills"]);
			chip.remove();
		}
	});

	// The head's columns (whole summary parts, never a cut figure) are pinned on a real layout by the work-card case of
	// e2e/responsive-smoke.e2e.ts.
	it("lets the summary row drop whole parts inside the card", () => {
		expect(rule(stylesheet, ".omp-work-head-side")).toContain("min-width: 0");
		// The summary line drops whole parts instead of ellipsizing each (ExecutionGroup.summary-and-notes.test.tsx).
		const summary = rule(stylesheet, ".omp-summary-line");
		expect(summary).toContain("min-width: 0");
		expect(summary).toContain("overflow: hidden");
		// The row's negative end margin is matched by its max width, or Chromium clamps it short of
		// its content and cuts the counts at normal width (seen as "1 s… · 187 tokens").
		const row = rule(stylesheet, ".omp-execution-group-header--embedded");
		expect(row).toContain("margin-inline-end: calc(var(--sc-space-1-5) * -1)");
		expect(row).toContain("max-width: calc(100% + var(--sc-space-1-5))");
	});
	// A phone's one-line failed head drew its time "51s" as "5": the figure shrank with the sentence beside it.
	it("keeps the run's time whole where the one-line head is too narrow for its sentence", () => {
		expect(rule(stylesheet, ".omp-summary-line .omp-execution-group-duration")).toContain("flex: none");
		// The sentence is the part that gives way, with an ellipsis.
		const part = rule(stylesheet, ".omp-summary-part");
		expect(part).toContain("min-width: 0");
		expect(part).toContain("text-overflow: ellipsis");
	});
	// An opened lane's strip cut its agent's name at 12ch ("WorkspaceSc…") beside a row of blank room.
	it("gives an opened lane's name up to a third of the strip, never less than 12ch", () => {
		const label = rule(stylesheet, ".omp-live-work-strip-label");
		expect(label).toContain("max-width: max(12ch, 33%)");
		expect(label).toContain("flex-shrink: 0");
		expect(label).toContain("text-overflow: ellipsis");
		// The steps take what is left and scroll inside it.
		expect(rule(stylesheet, ".omp-live-work-strip-lane")).toContain("min-width: 0");
	});
});

describe("work card in a short 2×2 pane (#23)", () => {
	const short = containerBlocks("omp-workspace (max-height: 480px)");
	it("stacks lanes as compact rows that scroll inside the card, a third one peeking in", () => {
		const lanes = rule(short, ".omp-work-cards");
		expect(lanes).toContain("grid-template-columns: minmax(0, 1fr)");
		expect(lanes).toContain("max-height: calc(20px * 2.5 + 2px)");
		expect(lanes).not.toContain("repeat(2");
		expect(rule(short, ".omp-work-card-button")).toContain("min-height: 20px");
	});
	it("keeps each lane's count so its separator never orphans, and names keep their base width", () => {
		expect(rule(short, ".omp-work-card-count")).toBe("");
		expect(short).not.toMatch(/\.omp-work-card-count \{[^}]*display: none/);
		expect(rule(short, ".omp-work-card-name")).toBe("");
		expect(rule(short, ".omp-work-card-progress")).toContain("min-width: 0");
		expect(rule(short, ".omp-work-card-elapsed")).toContain("white-space: pre");
	});
	it("shares one notes row between notes, each ending in an ellipsis instead of a cut-off scroller", () => {
		expect(short).not.toContain("overflow-x: auto");
		const item = rule(short, '.omp-work-notes:not(:has([aria-expanded="true"])) .omp-work-notes-item');
		expect(item).toContain("flex: 1 1 0");
		expect(item).toContain("min-width: 0");
		expect(rule(stylesheet, ".omp-work-notes-preview")).toContain("text-overflow: ellipsis");
	});
});

describe("note times (#31)", () => {
	it("reads every note kind as a relative past time with the clock on hover", async () => {
		vi.useFakeTimers({ toFake: ["Date"] });
		vi.setSystemTime(new Date(2026, 9, 13, 10, 0, 0));
		setLanguage("ko");
		const at = new Date(2026, 9, 13, 9, 57, 0).getTime();
		const irc: AgentMessage = {
			role: "custom",
			customType: "irc",
			content: "Done",
			display: true,
			details: { from: "LaneRace", message: "Done" },
			timestamp: at,
		};
		const advisor: AgentMessage = {
			role: "custom",
			customType: "advisor",
			id: "advisor",
			content: "Advisor content",
			details: { notes: [{ note: "Check access", severity: "concern" }] },
			timestamp: at,
		};
		await mount(<WorkNotes messages={[irc, advisor]} />);
		const times = [...container.querySelectorAll(".omp-work-notes-age")];
		expect(times.map(time => time.textContent)).toEqual(["3분 전", "3분 전"]);
		expect(times.map(time => time.tagName.toLowerCase())).toEqual(["time", "time"]);
		expect(times.map(time => time.getAttribute("title"))).toEqual(["09:57", "09:57"]);
	});
});

describe("token rate and count wording (#32)", () => {
	it("names the rate once across card, model picker and stats", () => {
		for (const [locale, unit] of [
			[en, "tok/s"],
			[ko, "tok/s"],
		] as const) {
			expect(locale["chat.meter.rate"]).toBe(`{rate} ${unit}`);
			expect(locale["chat.meter.average"]).toContain(`{rate} ${unit}`);
			expect(locale["modelPicker.speed"]).toBe(`~{value} ${unit}`);
			expect(locale["stats.col.tps"]).toBe(unit);
			expect(locale["stats.models.throughput"]).toContain(`(${unit})`);
			expect(locale["stats.overview.tokensPerSecond"]).toBe(`{rate} ${unit}`);
		}
	});
	it("spaces Korean counts from their unit", async () => {
		expect(ko["chat.work.progress"]).toBe("도구 {tools}개 · {tokens} 토큰");
		setLanguage("ko");
		await mount(<OutputMeter average estimated={false} rate={68} tokens={8000} />);
		expect(container.textContent).toBe("· 8.0k 토큰 · 평균 68 tok/s");
	});
});

describe("more/less wording (#33)", () => {
	it("uses one less wording for every folded list in the card", () => {
		for (const locale of [en, ko]) {
			expect(locale["chat.workNotes.less"]).toBe(locale["chat.work.fewer"]);
		}
		expect(ko["chat.work.fewer"]).toBe("접기");
	});
});

describe("running label (#34)", () => {
	it("labels the live disclosure and its tool in the UI language", async () => {
		setLanguage("ko");
		await mountGroup([["one", entry({ args: { command: "sleep 5" } })]]);
		expect(container.querySelector(".omp-work-steps-toggle")?.getAttribute("aria-label")).toContain("1개 실행 중");
		expect(container.querySelector(".omp-tool-header")?.textContent).toContain("실행 중");
	});
});

describe("one narrative language (#30)", () => {
	it("uses the model's intent as soon as it has streamed, not the localized tool label", async () => {
		setLanguage("ko");
		await mountGroup([
			[
				"one",
				entry({
					toolName: "read",
					status: "pending",
					args: { i: "Reading config", path: "a" },
					streamingArgs: '{"i":"Reading config","path":"a',
				}),
			],
		]);
		expect(container.querySelector(".omp-tool-header")?.textContent).toContain("Reading config");
	});
});
