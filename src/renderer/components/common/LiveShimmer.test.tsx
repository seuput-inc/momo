import { parseHTML } from "linkedom";
import { act, Profiler, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { I18nProvider } from "../../lib/i18n";
import { LiveText } from "./LiveShimmer";
import { WorkingArc } from "./WorkingArc";

let root: Root;

function fixture(withObserver = true) {
	const dom = parseHTML("<!doctype html><html><body></body></html>");
	const doc = dom.document as unknown as Document;
	const timeline = { currentTime: 1200 };
	Object.assign(doc, { timeline, visibilityState: "visible" });
	vi.stubGlobal("document", doc);
	vi.stubGlobal("window", dom.window);
	vi.stubGlobal("Event", dom.Event);
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	const observed = new Set<HTMLSpanElement>();
	const observe = vi.fn((node: HTMLSpanElement) => observed.add(node));
	const disconnect = vi.fn();
	type Entry = { target: Element; isIntersecting: boolean };
	const callbacks: Array<(entries: Entry[]) => void> = [];
	class Observer {
		constructor(callback: (entries: Entry[]) => void) {
			callbacks.push(callback);
		}
		observe = observe;
		unobserve(node: HTMLSpanElement) {
			observed.delete(node);
		}
		disconnect = disconnect;
	}
	vi.stubGlobal("IntersectionObserver", withObserver ? Observer : undefined);
	const intersect = (inside: boolean, ...nodes: Element[]) =>
		callbacks[0](nodes.map(target => ({ target, isIntersecting: inside })));
	const visibility = (visibilityState: DocumentVisibilityState) => {
		Object.assign(doc, { visibilityState });
		doc.dispatchEvent(new Event("visibilitychange"));
	};
	const commits = vi.fn();
	root = createRoot(doc.body);
	const render = async (children: ReactNode) => {
		await act(async () =>
			root.render(
				<I18nProvider>
					<Profiler id="cues" onRender={commits}>
						{children}
					</Profiler>
				</I18nProvider>,
			),
		);
	};
	return { doc, render, commits, observed, observe, disconnect, callbacks, intersect, visibility, timeline };
}

afterEach(async () => {
	await act(async () => root.unmount());
	vi.unstubAllGlobals();
});

const row = (state: "turn" | "background") => (
	<>
		<LiveText state={state} text="Working" />
		<WorkingArc state={state} />
		<LiveText state="waiting" text="Waiting" />
		<LiveText state={null} text="Idle" />
	</>
);

describe("working title and arc visibility", () => {
	it("shares one observer across both cues and never commits React on scroll or visibility changes", async () => {
		const page = fixture();
		await page.render(row("turn"));
		const [title, arc] = [...page.observed];
		expect(page.callbacks).toHaveLength(1);
		expect(page.observed.size).toBe(2);
		expect(title.textContent).toBe("Working");
		expect(title.querySelector(".omp-live-shine")?.getAttribute("aria-hidden")).toBe("true");
		expect(arc.getAttribute("aria-hidden")).toBe("true");
		const paused = () => [title, arc].map(node => node.hasAttribute("data-paused"));
		expect(paused()).toEqual([true, true]);
		page.intersect(true, title, arc);
		expect(paused()).toEqual([false, false]);
		page.intersect(false, title);
		expect(paused()).toEqual([true, false]);
		page.visibility("hidden");
		page.intersect(false, arc);
		page.intersect(true, title);
		expect(paused()).toEqual([true, true]);
		page.visibility("visible");
		expect(paused()).toEqual([false, true]);
		page.intersect(true, arc);
		expect(paused()).toEqual([false, false]);
		expect(page.commits).toHaveBeenCalledTimes(1);

		await page.render(row("background"));
		expect(page.observe).toHaveBeenCalledTimes(2);
		expect(paused()).toEqual([false, false]);
		await page.render(<LiveText state="waiting" text="Waiting" />);
		expect(page.observed.size).toBe(0);
		expect(page.disconnect).toHaveBeenCalledTimes(1);
		page.intersect(false, title, arc);
		expect(title.hasAttribute("data-paused")).toBe(false);
	});

	it("reads all returning loops before restoring their shared phase, leaving other title content alone", async () => {
		const page = fixture();
		await page.render(row("turn"));
		const [title, arc] = [...page.observed];
		page.intersect(true, title, arc);
		expect(title.style.getPropertyValue("--live-delay")).toBe("-1200ms");
		expect(arc.style.getPropertyValue("--arc-delay")).toBe("-1200ms");
		const operations: string[] = [];
		for (const [node, name] of [
			[title, "omp-live-shine-text"],
			[arc, "omp-working-arc-head"],
		] as const) {
			Object.assign(node, {
				getAnimations() {
					operations.push("read");
					return [name, "swap"].map(animationName => ({
						animationName,
						set currentTime(time: number) {
							operations.push(`${animationName} ${time}`);
						},
					}));
				},
			});
		}
		page.intersect(false, title, arc);
		page.timeline.currentTime += 845;
		page.intersect(true, title, arc);
		expect(operations).toEqual(["read", "read", "omp-live-shine-text 845", "omp-working-arc-head 845"]);
	});

	it("still follows the document without IntersectionObserver", async () => {
		const page = fixture(false);
		await page.render(row("turn"));
		const paused = () => page.doc.querySelectorAll("[data-paused]").length;
		expect(paused()).toBe(0);
		page.visibility("hidden");
		expect(paused()).toBe(2);
		page.visibility("visible");
		expect(paused()).toBe(0);
	});
});
