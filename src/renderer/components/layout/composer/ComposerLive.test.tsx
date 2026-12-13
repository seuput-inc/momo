import { readFileSync } from "node:fs";
import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Bot, BotWorker } from "../../../../shared/bots";
import type { RpcAsyncJobItem, RpcJobRow, SubagentSnapshot } from "../../../../shared/rpc-types";
import { I18nProvider } from "../../../lib/i18n";
import { EMPTY_TURN_METER } from "../../../lib/turn-meter";
import { useBotsStore } from "../../../stores/bots";
import { useExtensionUiStore } from "../../../stores/extension-ui";
import { useHostedSessionsStore } from "../../../stores/hosted-sessions";
import { useMessagesStore } from "../../../stores/messages";
import { useSessionStore } from "../../../stores/session";
import { useSubagentsStore } from "../../../stores/subagents";
import { useTabsStore } from "../../../stores/tabs";
import { liveWorkState, workingAgentCount } from "../live-work";
import { composerParticleField, easeIntensity, WORKLOAD_STEP_MS, workloadIntensity } from "./composer-workload";

const { document, window, Event, HTMLElement, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
});

let rows: RpcJobRow[] = [];
const getJobs = vi.fn(async () => ({ type: "response", command: "get_jobs", success: true, data: { rows } }));
Reflect.set(window, "omp", { rpc: { getJobs } });

const { createRoot } = await import("react-dom/client");
const { ComposerParticles, ComposerSend } = await import("./ComposerLive");

let container: HTMLElement;
let root: Root;

const agent = (id: string, status: string): SubagentSnapshot => ({
	id,
	index: 0,
	agent: "task",
	status,
	lastUpdate: 0,
});
const job = (id: string, type: RpcAsyncJobItem["type"], status: RpcAsyncJobItem["status"], depth = 0): RpcJobRow => ({
	kind: "job",
	depth,
	cancellable: depth === 0,
	job: { id, type, status, label: id, startTime: 0 },
});

async function mount(): Promise<void> {
	useTabsStore.setState({
		tabs: [{ id: "t1", cwd: "/w", status: "ready", kind: "agent", unreadDone: false }],
		activeTabId: "t1",
		bundles: new Map(),
	});
	container = document.createElement("div") as unknown as HTMLElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
	await act(async () => {
		root.render(
			<I18nProvider>
				<ComposerParticles />
				<ComposerSend label="Send">
					<button type="button">send</button>
				</ComposerSend>
			</I18nProvider>,
		);
	});
	await act(async () => {});
}

const edge = () => container.querySelector(".omp-composer-particles");
const field = () => edge()?.querySelector("[data-particles]");
const dots = () => edge()?.querySelectorAll("[data-particle]").length ?? 0;
const intensity = () => Number(edge()?.getAttribute("data-composer-intensity"));
/** Let the shown intensity reach its reading, and a fade-out its end (fake timers): each step renders before the next. */
async function settle(): Promise<void> {
	for (let step = 0; step < 100; step += 1)
		await act(async () => void (await vi.advanceTimersByTimeAsync(WORKLOAD_STEP_MS)));
}
const sendWrap = () => container.querySelector(".omp-composer-send-live");

afterEach(async () => {
	await act(async () => root?.unmount());
	container?.remove();
	rows = [];
	getJobs.mockClear();
	useSubagentsStore.getState().reset();
	useExtensionUiStore.getState().clearAll();
	useTabsStore.getState().reset();
	useBotsStore.getState().reset();
	useHostedSessionsStore.setState({ summaries: {} });
	useSessionStore.setState({ isStreaming: false, contextUsage: null });
	useMessagesStore.setState({ turnMeter: EMPTY_TURN_METER });
	Reflect.set(document, "visibilityState", "visible");
	vi.useRealTimers();
});

describe("liveWorkState", () => {
	it("maps the run state, background work and a waiting question to one cue", () => {
		const idle = { streaming: false, waiting: 0, background: 0 };
		expect(liveWorkState(idle)).toBeNull();
		expect(liveWorkState({ ...idle, streaming: true })).toBe("turn");
		expect(liveWorkState({ ...idle, background: 2 })).toBe("background");
		// A running turn outranks background work.
		expect(liveWorkState({ streaming: true, waiting: 0, background: 2 })).toBe("turn");
		// A question or approval waiting on the user wins over both: the edge holds a still warning tint.
		expect(liveWorkState({ streaming: true, waiting: 1, background: 0 })).toBe("waiting");
		expect(liveWorkState({ streaming: false, waiting: 1, background: 3 })).toBe("waiting");
	});

	it("counts working subagents, not waiting or finished ones", () => {
		const agents = [
			agent("a", "running"),
			agent("b", "parked"),
			agent("c", "idle"),
			agent("d", "completed"),
			agent("e", "pending"),
		];
		expect(workingAgentCount(agents)).toBe(2);
	});
});

describe("the composer's workload", () => {
	it("is nothing for a turn that only waits, and rises with each of the rate, the workers and the tokens", () => {
		const waiting = { tokensPerSecond: null, activity: 0, tokens: 0 };
		expect(workloadIntensity(waiting)).toBe(0);
		expect(workloadIntensity({ tokensPerSecond: Number.NaN, activity: -2, tokens: undefined })).toBe(0);
		for (const more of [{ tokensPerSecond: 20 }, { activity: 1 }, { tokens: 200_000 }])
			expect(workloadIntensity({ ...waiting, ...more })).toBeGreaterThan(0);
		const rates = [0, 5, 20, 80].map(tokensPerSecond => workloadIntensity({ ...waiting, tokensPerSecond }));
		const workers = [0, 1, 3, 6].map(activity => workloadIntensity({ ...waiting, activity }));
		const totals = [10_000, 50_000, 300_000, 1_000_000].map(tokens => workloadIntensity({ ...waiting, tokens }));
		for (const steps of [rates, workers, totals])
			for (let index = 1; index < steps.length; index += 1)
				expect(steps[index]).toBeGreaterThan(steps[index - 1] ?? 1);
		// Each reading alone tops out at its weight; past its full mark it reads the same.
		expect([rates[3], workers[3], totals[3]]).toEqual([0.5, 0.3, 0.2]);
		expect(workloadIntensity({ tokensPerSecond: 900, activity: 40, tokens: 1e12 })).toBe(1);
	});

	it("places light, moderate and heavy work apart on the one scale", () => {
		const light = workloadIntensity({ tokensPerSecond: 0, activity: 1, tokens: 8_000 });
		const moderate = workloadIntensity({ tokensPerSecond: 12, activity: 1, tokens: 40_000 });
		const heavy = workloadIntensity({ tokensPerSecond: 70, activity: 6, tokens: 600_000 });
		expect(light).toBeLessThan(0.2);
		expect(moderate).toBeGreaterThan(0.25);
		expect(moderate).toBeLessThan(0.5);
		expect(heavy).toBeGreaterThan(0.9);
	});

	it("draws more dots, more depths, a faster drift and a stronger glow and rim as the intensity rises", () => {
		const fields = [0, 0.25, 0.5, 0.75, 1].map(composerParticleField);
		for (let index = 1; index < fields.length; index += 1) {
			const lower = fields[index - 1];
			const higher = fields[index];
			expect(higher?.count).toBeGreaterThan(lower?.count ?? 99);
			expect(higher?.periodMs).toBeLessThan(lower?.periodMs ?? 0);
			expect(higher?.glow).toBeGreaterThan(lower?.glow ?? 1);
			expect(higher?.opacity).toBeGreaterThan(lower?.opacity ?? 1);
			expect(higher?.rim).toBeGreaterThan(lower?.rim ?? 1);
			expect(higher?.layers).toBeGreaterThanOrEqual(lower?.layers ?? 4);
		}
		expect(fields.map(shape => shape.count)).toEqual([3, 7, 11, 14, 18]);
		expect(fields.map(shape => shape.layers)).toEqual([1, 2, 3, 3, 3]);
		expect([fields[0]?.periodMs, fields[4]?.periodMs]).toEqual([90_000, 10_000]);
		// Out of range reads as the nearest end.
		expect(composerParticleField(7)).toEqual(fields[4]);
		expect(composerParticleField(Number.NaN)).toEqual(fields[0]);
	});

	it("stays quiet enough to read a draft over at its strongest, and visible at its lightest", () => {
		const full = composerParticleField(1);
		expect(full.opacity).toBeLessThanOrEqual(0.4);
		expect(full.glow).toBeLessThanOrEqual(1);
		expect(full.rim).toBeLessThanOrEqual(1);
		const rest = composerParticleField(0);
		expect(rest.opacity).toBeGreaterThan(0.1);
		expect(rest.rim).toBeGreaterThan(0.2);
	});

	it("eases the shown intensity toward a reading without a jump: quick to rise, slower to settle, then exact", () => {
		let shown = 0;
		const rise: number[] = [];
		for (let step = 0; step < 60 && shown !== 1; step += 1) {
			const next = easeIntensity(shown, 1, WORKLOAD_STEP_MS);
			rise.push(next - shown);
			shown = next;
		}
		expect(shown).toBe(1);
		expect(Math.max(...rise)).toBeLessThan(0.25);
		expect(rise.every(step => step > 0)).toBe(true);
		let falling = 1;
		let fall = 0;
		while (falling !== 0 && fall < 200) {
			const next = easeIntensity(falling, 0, WORKLOAD_STEP_MS);
			expect(next).toBeLessThan(falling);
			falling = next;
			fall += 1;
		}
		expect(falling).toBe(0);
		expect(fall).toBeGreaterThan(rise.length);
		expect(easeIntensity(0.4, 0.4, WORKLOAD_STEP_MS)).toBe(0.4);
	});
});

describe("ComposerParticles", () => {
	it("keeps the idle parent's rim, field and Send ring through queue, run and a running grandchild, then clears all three", async () => {
		vi.useFakeTimers();
		await mount();
		const [parent] = useTabsStore.getState().tabs;
		const child = { ...parent, id: "child", openedBy: parent.id };
		const grandchild = { ...parent, id: "grandchild", openedBy: child.id, status: "running" as const };
		for (const tabs of [
			[parent, { ...child, status: "starting" as const, queued: true as const }],
			[parent, { ...child, status: "running" as const }],
			[parent, child, grandchild],
		]) {
			await act(async () => useTabsStore.setState({ tabs }));
			expect(edge()?.getAttribute("data-working")).toBe("background");
			expect(edge()?.querySelector(".omp-composer-particles-rim")).toBeTruthy();
			expect(dots()).toBeGreaterThan(0);
			expect(sendWrap()?.getAttribute("data-composer-live")).toBe("background");
		}
		await act(async () => useTabsStore.setState({ tabs: [parent, child] }));
		expect(sendWrap()?.hasAttribute("data-composer-live")).toBe(false);
		await settle();
		expect(edge()).toBeNull();
	});

	it.each([undefined, "mini"])(
		"follows a Home worker without a viewer tab on host %s through idle, restart and removal",
		async device => {
			vi.useFakeTimers();
			await mount();
			const [tab] = useTabsStore.getState().tabs;
			const worker: BotWorker = {
				session: "/worker",
				origin: "handed",
				title: "",
				cwd: "/code",
				branch: null,
				since: "",
				state: "working",
			};
			const bot = { id: "m", device, home: "/home", sessions: ["/home"], workers: [worker] } as Bot;
			await act(async () => {
				useTabsStore.setState({ tabs: [{ ...tab, device, sessionPath: "/home" }] });
				useBotsStore.setState({ state: { bots: [bot], items: [] } });
			});
			expect(edge()?.getAttribute("data-working")).toBe("background");
			const push = (status: "ready" | "running") =>
				useHostedSessionsStore.setState({
					summaries: {
						[device ?? ""]: {
							version: "test.1",
							sessions: [
								{
									tabId: "host-worker",
									sessionPath: "/worker",
									cwd: "/code",
									status,
									kind: "agent",
									agents: [],
								},
							],
						},
					},
				});
			await act(async () => push("ready"));
			expect(sendWrap()?.hasAttribute("data-composer-live")).toBe(false);
			await act(async () => push("running"));
			expect(sendWrap()?.getAttribute("data-composer-live")).toBe("background");
			await act(async () => {
				useHostedSessionsStore.setState({ summaries: {} });
				useBotsStore.setState({ state: { bots: [{ ...bot, workers: [] }], items: [] } });
			});
			await settle();
			expect(edge()).toBeNull();
		},
	);

	it("shows an agent reported by the host before the local roster arrives and stops on the host's next snapshot", async () => {
		vi.useFakeTimers();
		await mount();
		const push = (status: string) =>
			useHostedSessionsStore.setState({
				summaries: {
					"": {
						version: "test.1",
						sessions: [
							{
								tabId: "t1",
								sessionPath: "tab:t1",
								cwd: "/w",
								status: "ready",
								kind: "agent",
								agents: [{ id: "a", agent: "task", index: 0, startedAt: 1, status }],
							},
						],
					},
				},
			});
		await act(async () => push("running"));
		expect(edge()?.getAttribute("data-working")).toBe("background");
		await act(async () => push("idle"));
		await settle();
		expect(edge()).toBeNull();
	});

	it("is absent while idle and shows `turn` while the turn runs, with no border light", async () => {
		await mount();
		expect(edge()).toBeNull();
		await act(async () => useSessionStore.setState({ isStreaming: true }));
		expect(edge()?.getAttribute("data-working")).toBe("turn");
		expect(edge()?.getAttribute("aria-hidden")).toBe("true");
		expect(container.querySelector(".omp-live-edge, .omp-live-pill, .omp-live-sweep")).toBeNull();
		expect(sendWrap()?.hasAttribute("data-composer-live")).toBe(false);
		// A rim and a particle field, each a picture only.
		expect(edge()?.querySelector(".omp-composer-particles-rim")).not.toBeNull();
		expect(field()?.getAttribute("aria-hidden")).toBe("true");
	});

	it("draws a light field for a turn that only waits and a full one for heavy work, easing between them", async () => {
		vi.useFakeTimers();
		await mount();
		await act(async () => useSessionStore.setState({ isStreaming: true }));
		const quiet = composerParticleField(0);
		expect(intensity()).toBe(0);
		expect(dots()).toBe(quiet.count);
		expect(Number(field()?.getAttribute("data-particles-period"))).toBe(quiet.periodMs);
		expect(field()?.getAttribute("data-particles-layers")).toBe("1");

		// Fast output, two agents at work, a long session.
		const heavy = workloadIntensity({ tokensPerSecond: 70, activity: 2, tokens: 600_000 });
		await act(async () => {
			useMessagesStore.setState({ turnMeter: { ...EMPTY_TURN_METER, startedAt: 1, rate: 70 } });
			useSessionStore.setState({ contextUsage: { tokens: 600_000, contextWindow: 1_000_000, percent: 60 } });
			useSubagentsStore.getState().setSnapshots([agent("a1", "running"), agent("a2", "running")]);
		});
		// Nothing jumps: the reading changed, the field has not yet.
		expect(intensity()).toBe(0);
		await act(async () => void (await vi.advanceTimersByTimeAsync(WORKLOAD_STEP_MS)));
		expect(intensity()).toBeGreaterThan(0);
		expect(intensity()).toBeLessThan(heavy / 2);
		await settle();
		expect(intensity()).toBe(heavy);
		const full = composerParticleField(heavy);
		expect(dots()).toBe(full.count);
		expect(dots()).toBeGreaterThan(quiet.count * 3);
		expect(field()?.getAttribute("data-particles-layers")).toBe("3");
		expect(Number(field()?.getAttribute("data-particles-period"))).toBeLessThan(quiet.periodMs / 4);
		expect(Number((edge() as HTMLElement).style.getPropertyValue("--composer-rim"))).toBe(full.rim);

		// The output stops: the dots that leave fade in place, none is removed.
		await act(async () => useMessagesStore.setState({ turnMeter: { ...EMPTY_TURN_METER, startedAt: 1, rate: 0 } }));
		await settle();
		expect(intensity()).toBeLessThan(heavy);
		expect(dots()).toBeLessThan(full.count);
		expect(edge()?.querySelectorAll("[data-particle-off]").length).toBeGreaterThan(0);
	});

	it("fades out when the work ends, then leaves nothing behind", async () => {
		vi.useFakeTimers();
		await mount();
		await act(async () => useSessionStore.setState({ isStreaming: true }));
		expect(edge()?.classList.contains("omp-fade-in")).toBe(true);
		await act(async () => useSessionStore.setState({ isStreaming: false }));
		expect(edge()?.classList.contains("omp-fade-out")).toBe(true);
		expect(edge()?.getAttribute("data-working")).toBe("turn");
		await settle();
		expect(edge()).toBeNull();
	});
	it("shows `background` between turns for a working subagent, and rings Send", async () => {
		useSubagentsStore.getState().setSnapshots([agent("a1", "running"), agent("a2", "running")]);
		await mount();
		expect(edge()?.getAttribute("data-working")).toBe("background");
		expect(sendWrap()?.getAttribute("data-composer-live")).toBe("background");
	});

	it("ignores a finished shell, a task job and a parked agent", async () => {
		rows = [job("j1", "bash", "completed"), job("j2", "task", "running")];
		useSubagentsStore.getState().setSnapshots([agent("p", "parked")]);
		await mount();
		expect(edge()).toBeNull();
		expect(sendWrap()?.hasAttribute("data-composer-live")).toBe(false);
	});

	it("shows `background` while a shell runs", async () => {
		rows = [job("j3", "bash", "running")];
		await mount();
		expect(edge()?.getAttribute("data-working")).toBe("background");
	});

	it("shows `background` while only a subagent's own shell runs", async () => {
		rows = [job("j1", "task", "completed"), job("j4", "bash", "running", 1)];
		await mount();
		expect(edge()?.getAttribute("data-working")).toBe("background");
	});

	it("shows `background` while main reports the tab unsettled after its turn, with nothing in its own lists", async () => {
		await mount();
		expect(edge()).toBeNull();
		await act(async () =>
			useTabsStore.setState(state => ({
				tabs: state.tabs.map(tab => ({ ...tab, status: "running", settling: true as const })),
			})),
		);
		expect(edge()?.getAttribute("data-working")).toBe("background");
	});

	it("stops the sweep while a question waits on the user, whatever else runs, and holds a still tint", async () => {
		useSubagentsStore.getState().setSnapshots([agent("a1", "running")]);
		await mount();
		expect(edge()?.getAttribute("data-working")).toBe("background");
		await act(async () =>
			useExtensionUiStore.getState().pushRequest({
				type: "extension_ui_request",
				id: "q",
				method: "select",
				title: "Allow tool: bash\nls",
				options: ["Approve", "Deny"],
			}),
		);
		expect(edge()?.getAttribute("data-working")).toBe("waiting");
		expect(field()).toBeNull();
		await act(async () => useSessionStore.setState({ isStreaming: true }));
		expect(edge()?.getAttribute("data-working")).toBe("waiting");
		expect(edge()?.children.length).toBe(0);
		expect(sendWrap()?.hasAttribute("data-composer-live")).toBe(false);
	});

	it("pauses the particles overnight and resumes easing one step at a time", async () => {
		vi.useFakeTimers();
		await mount();
		await act(async () => {
			useSessionStore.setState({ isStreaming: true });
			useMessagesStore.setState({ turnMeter: { ...EMPTY_TURN_METER, startedAt: 1, rate: 80 } });
		});
		const before = field();
		expect(edge()?.hasAttribute("data-paused")).toBe(false);
		Reflect.set(document, "visibilityState", "hidden");
		await act(async () => document.dispatchEvent(new Event("visibilitychange")));
		expect(edge()?.hasAttribute("data-paused")).toBe(true);
		expect(field()?.hasAttribute("data-paused")).toBe(true);
		vi.setSystemTime(Date.now() + 8 * 60 * 60 * 1000);
		await act(async () => void (await vi.advanceTimersByTimeAsync(WORKLOAD_STEP_MS)));
		expect(intensity()).toBe(0);

		Reflect.set(document, "visibilityState", "visible");
		await act(async () => document.dispatchEvent(new Event("visibilitychange")));
		expect(field()).toBe(before);
		expect(edge()?.hasAttribute("data-paused")).toBe(false);
		expect(field()?.hasAttribute("data-paused")).toBe(false);
		await act(async () => void (await vi.advanceTimersByTimeAsync(WORKLOAD_STEP_MS)));
		const target = workloadIntensity({ tokensPerSecond: 80, activity: 0, tokens: 0 });
		expect(intensity()).toBe(easeIntensity(0, target, WORKLOAD_STEP_MS));
	});
});

describe("the composer's particles in the stylesheet", () => {
	const css = readFileSync(new URL("../../../styles/components.css", import.meta.url), "utf8");
	/** Declarations of the top-level rule whose selector is exactly `selector`. */
	const rule = (selector: string) => {
		const start = css.indexOf(`\n${selector} {`);
		return start < 0 ? "" : css.slice(start, css.indexOf("}", start));
	};

	const particles = readFileSync(new URL("../../../styles/particle-field.css", import.meta.url), "utf8");

	it("has no border light or sweep left from the earlier cues", () => {
		expect(css).not.toContain("omp-live-edge");
		expect(css).not.toContain("omp-live-pill");
		expect(css).not.toContain("omp-live-sweep");
		expect(css).not.toContain("omp-live-shine-sweep");
	});

	it("sits under the box's content, takes no pointer and is cut to the box", () => {
		const layer = rule(".omp-composer-particles");
		expect(layer).toContain("z-index: -1");
		expect(layer).toContain("pointer-events: none");
		expect(layer).toContain("overflow: hidden");
		expect(rule(".omp-composer-box")).toContain("isolation: isolate");
	});

	it("breathes the rim by opacity alone, and the waiting tint holds still with nothing in it", () => {
		expect(rule(".omp-composer-particles-rim::before")).toMatch(/animation: omp-composer-rim-breathe /);
		// The strength fades on the element, so the breath on its picture never restarts.
		expect(rule(".omp-composer-particles-rim")).toMatch(/transition: opacity /);
		expect(rule('.omp-composer-particles[data-working="waiting"]')).toContain("var(--sc-attention)");
	});

	// A looping cue that animates anything else repaints its element every frame (the title shimmer's background
	// position cost +9 % of a GPU core with four panes streaming); transform and opacity stay on the compositor.
	it("animates only transform and opacity in every working cue", () => {
		const blocks = [
			...`${css}\n${particles}`.matchAll(
				/@keyframes (omp-live-[\w-]+|omp-working-arc-[\w-]+|omp-composer-rim-[\w-]+|omp-particles-[\w-]+) \{([\s\S]*?)\n\}/g,
			),
		];
		expect(blocks.map(([, name]) => name)).toEqual(
			expect.arrayContaining([
				"omp-composer-rim-breathe",
				"omp-particles-drift",
				"omp-particles-bob",
				"omp-particles-breathe",
				"omp-live-shine-text",
				"omp-working-arc-head",
				"omp-working-arc-tail",
			]),
		);
		for (const [, name, body] of blocks) {
			const properties = new Set([...(body ?? "").matchAll(/^\s*([a-z-]+):/gm)].map(([, property]) => property));
			expect(
				// `translate` is the transform's own longhand: the drift and the bob each move one, on one layer.
				[...properties].filter(property => !["transform", "translate", "opacity"].includes(property)),
				name,
			).toEqual([]);
		}
	});

	it("holds the working arc still, as a 270° arc, under reduced motion only: software compositing keeps it looping", () => {
		const reduced = css.slice(css.indexOf("@media (prefers-reduced-motion: reduce) {\n\t.omp-working-arc"));
		const block = reduced.slice(0, reduced.indexOf("\n}\n"));
		expect(block).toMatch(/\.omp-working-arc \.omp-working-arc-part\s*\{\s*animation: none/);
		expect(block).toMatch(/\[data-arc="head"\]\s*\{\s*transform: rotate\(130deg\)/);
		expect(css).not.toContain('html[data-gpu="software"] .omp-working-arc');
		expect(rule(".omp-working-arc[data-paused] .omp-working-arc-part")).toContain("animation-play-state: paused");
	});

	it("steps the Send ring out of the way beside a draft", () => {
		const ring = rule(".omp-composer-box[data-composer-draft] .omp-composer-send-live[data-composer-live]::after");
		expect(ring).toContain("opacity: 0");
	});

	it("keeps a still rim and draws no particle under reduced motion, and rests while the window is hidden", () => {
		const opener = "@media (prefers-reduced-motion: reduce) {\n\t.omp-composer-particles-rim::before";
		const reduced = css.slice(css.indexOf(opener));
		const block = reduced.slice(0, reduced.indexOf("\n}\n"));
		expect(css.indexOf(opener)).toBeGreaterThan(0);
		expect(block).toMatch(/\.omp-composer-particles-rim::before,[^{]*\{\s*animation: none/);
		expect(block).toMatch(/\.omp-composer-particles \.omp-particles \{\s*display: none/);
		// The rim itself stays, as strong as the work.
		expect(block).not.toMatch(/\.omp-composer-particles-rim[^:{]*\{\s*display: none/);
		expect(css).toMatch(
			/\.omp-composer-particles\[data-paused\] \.omp-composer-particles-rim::before \{\s*animation-play-state: paused/,
		);
		expect(particles).toMatch(
			/\.omp-particles\[data-paused\] :is\(\.omp-particles-field, \.omp-particles-layer\) \{\s*animation-play-state: paused/,
		);
		expect(css).not.toContain('html[data-gpu="software"] .omp-composer-particles');
	});

	it("holds every working cue still under reduced motion only: software compositing keeps the shine", () => {
		const opener = "@media (prefers-reduced-motion: reduce) {\n\t.omp-composer-particles-rim::before";
		expect(css.indexOf(opener)).toBeGreaterThan(0);
		const reduced = css.slice(css.indexOf(opener));
		const block = reduced.slice(0, reduced.indexOf("\n}\n"));
		expect(block).toMatch(
			/\.omp-live-text\[data-working\] :is\(\.omp-live-shine-window, \.omp-live-shine-words\)\s*\{\s*animation: none/,
		);
		expect(block).toMatch(/\.omp-live-shine \{\s*display: none/);
		// The loops run there, held to ten frames a second by lib/cue-clock.ts (the owner, 4 Nov 2026: a still cue on
		// the Windows PC's software fallback read as the app having stopped).
		expect(css).not.toContain('html[data-gpu="software"] .omp-live-');
	});
});
