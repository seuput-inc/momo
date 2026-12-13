/**
 * StepSlider is one slider over named steps: its value is the step's index and its text the step's name; the arrow
 * keys, Home and End pick at once, a press on the track picks the nearest step on release (a drag across several sends
 * one pick), and the higher the held step the more sparks its thumb gives off.
 */

import { parseHTML } from "linkedom";
import { act, type ReactNode, useState } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it, vi } from "vitest";
import { StepSlider, stepSliderLabelled } from "./StepSlider";

const LEVELS = ["auto", "low", "medium", "high", "xhigh"] as const;
type Level = (typeof LEVELS)[number];
const NAMES: Record<Level, string> = { auto: "Auto", low: "Low", medium: "Medium", high: "High", xhigh: "XHigh" };
const options = LEVELS.map(value => ({ value, label: NAMES[value] }));

async function mounted(node: ReactNode, check: (document: Document) => void | Promise<void>): Promise<void> {
	const { document, window, Event } = parseHTML("<html><body></body></html>");
	Object.assign(globalThis, { document, window, Event, IS_REACT_ACT_ENVIRONMENT: true });
	const root = createRoot(document.body as unknown as globalThis.Element);
	try {
		await act(async () => root.render(node));
		await check(document as unknown as Document);
	} finally {
		await act(async () => root.unmount());
	}
}

/** The slider holding its own value, as a caller's store would. */
function Held({ start, onPick, reselect }: { start: Level | null; onPick: (next: Level) => void; reselect?: boolean }) {
	const [value, setValue] = useState<Level | null>(start);
	return (
		<StepSlider
			label="Thinking level"
			onChange={next => {
				onPick(next);
				setValue(next);
			}}
			optionAttr="data-level"
			options={options}
			reselect={reselect}
			value={value}
			valueLabel={value === "auto" ? "Auto · High" : undefined}
		/>
	);
}

const slider = (document: Document) => document.querySelector('[role="slider"]') as HTMLElement;
const held = (document: Document) => document.querySelector("[data-held]")?.getAttribute("data-level");

async function key(document: Document, name: string): Promise<void> {
	const event = new Event("keydown", { bubbles: true, cancelable: true });
	Object.defineProperty(event, "key", { value: name });
	await act(async () => slider(document).dispatchEvent(event));
}

/** A pointer event at `x` of a track laid out from 0 to 100 px. */
async function pointer(document: Document, type: string, x: number): Promise<void> {
	const track = document.querySelector(".omp-step-slider-track") as HTMLElement;
	track.getBoundingClientRect = () => ({ left: 0, width: 100 }) as DOMRect;
	const event = new Event(type, { bubbles: true, cancelable: true });
	Object.defineProperties(event, { clientX: { value: x }, pointerId: { value: 1 }, button: { value: 0 } });
	await act(async () => slider(document).dispatchEvent(event));
}

describe("StepSlider", () => {
	it("is one slider named by its label whose value is the held step's index and name", async () => {
		await mounted(<Held onPick={() => {}} start="high" />, document => {
			const node = slider(document);
			expect(document.getElementById(node.getAttribute("aria-labelledby") ?? "")?.textContent).toBe(
				"Thinking level",
			);
			expect(
				["aria-valuemin", "aria-valuemax", "aria-valuenow", "aria-valuetext"].map(a => node.getAttribute(a)),
			).toEqual(["0", "4", "3", "High"]);
			expect(node.getAttribute("tabindex")).toBe("0");
			// The held step's name is beside the label, and each step has its dot.
			expect(document.querySelector("[data-step-value]")?.textContent).toBe("High");
			expect(Array.from(document.querySelectorAll("[data-level]"), dot => dot.getAttribute("data-level"))).toEqual([
				...LEVELS,
			]);
			expect(held(document)).toBe("high");
		});
	});

	it("moves one step with the arrow keys and to the ends with Home and End, picking at once", async () => {
		const onPick = vi.fn();
		await mounted(<Held onPick={onPick} start="medium" />, async document => {
			await key(document, "ArrowRight");
			expect(onPick).toHaveBeenLastCalledWith("high");
			expect(slider(document).getAttribute("aria-valuetext")).toBe("High");
			await key(document, "ArrowLeft");
			await key(document, "ArrowLeft");
			expect(onPick).toHaveBeenLastCalledWith("low");
			await key(document, "End");
			expect(onPick).toHaveBeenLastCalledWith("xhigh");
			// Past the last step there is nothing to pick.
			await key(document, "ArrowRight");
			expect(onPick).toHaveBeenCalledTimes(4);
			await key(document, "Home");
			expect(onPick).toHaveBeenLastCalledWith("auto");
			expect(held(document)).toBe("auto");
		});
	});

	it("picks the step nearest a press on the track, and a drag across several steps once, on release", async () => {
		const onPick = vi.fn();
		await mounted(<Held onPick={onPick} start="auto" />, async document => {
			expect(document.querySelector("[data-step-value]")?.textContent).toBe("Auto · High");
			await pointer(document, "pointerdown", 52);
			// The step under the pointer shows before it is picked.
			expect(document.querySelector("[data-step-value]")?.textContent).toBe("Medium");
			expect(slider(document).getAttribute("aria-valuetext")).toBe("Medium");
			expect(onPick).not.toHaveBeenCalled();
			await pointer(document, "pointerup", 52);
			expect(onPick).toHaveBeenCalledExactlyOnceWith("medium");

			await pointer(document, "pointerdown", 30);
			await pointer(document, "pointermove", 60);
			await pointer(document, "pointermove", 140);
			expect(slider(document).getAttribute("aria-valuetext")).toBe("XHigh");
			await pointer(document, "pointerup", 140);
			expect(onPick).toHaveBeenCalledTimes(2);
			expect(onPick).toHaveBeenLastCalledWith("xhigh");
			expect(held(document)).toBe("xhigh");
		});
	});

	it("picks a step from a click sent to its dot, and never twice after a press", async () => {
		const onPick = vi.fn();
		await mounted(<Held onPick={onPick} start="auto" />, async document => {
			const dot = (level: Level) => document.querySelector(`[data-level="${level}"]`) as HTMLElement;
			await act(async () => dot("high").click());
			expect(onPick).toHaveBeenCalledExactlyOnceWith("high");
			await pointer(document, "pointerdown", 25);
			await pointer(document, "pointerup", 25);
			await act(async () => dot("low").click());
			expect(onPick.mock.calls.map(([level]) => level)).toEqual(["high", "low"]);
		});
	});

	it("opens every step as a list from its label, and a press on one picks it and closes the list", async () => {
		const onPick = vi.fn();
		await mounted(<Held onPick={onPick} start="low" />, async document => {
			const trigger = document.querySelector("[data-step-list-trigger]") as HTMLElement;
			expect(trigger.textContent).toBe("Thinking level");
			expect(trigger.getAttribute("aria-expanded")).toBe("false");
			expect(document.querySelector("[data-step-list]")).toBeNull();

			await act(async () => trigger.click());
			expect(trigger.getAttribute("aria-expanded")).toBe("true");
			const rows = Array.from(document.querySelectorAll("[data-step-list] [role=option]"));
			// Every step, numbered in ladder order, the held one selected.
			expect(rows.map(row => row.textContent)).toEqual(["1Auto", "2Low", "3Medium", "4High", "5XHigh"]);
			expect(rows.map(row => row.getAttribute("aria-selected"))).toEqual([
				"false",
				"true",
				"false",
				"false",
				"false",
			]);

			await act(async () => (document.querySelector('[data-step-list-option="xhigh"]') as HTMLElement).click());
			expect(onPick).toHaveBeenCalledExactlyOnceWith("xhigh");
			expect(trigger.getAttribute("aria-expanded")).toBe("false");
			expect(slider(document).getAttribute("aria-valuetext")).toBe("XHigh");
			expect(held(document)).toBe("xhigh");
		});
	});

	it("sends the held step again only when it stands in for another (reselect)", async () => {
		const quiet = vi.fn();
		await mounted(<Held onPick={quiet} start="low" />, async document => {
			await act(async () => (document.querySelector('[data-level="low"]') as HTMLElement).click());
			expect(quiet).not.toHaveBeenCalled();
		});
		const again = vi.fn();
		await mounted(<Held onPick={again} reselect start="low" />, async document => {
			await act(async () => (document.querySelector('[data-level="low"]') as HTMLElement).click());
			expect(again).toHaveBeenCalledExactlyOnceWith("low");
		});
	});

	it("gives off more sparks the higher the held step, and none at the first", async () => {
		const sparks = (document: Document) => document.querySelectorAll(".omp-step-slider-sparks > i").length;
		await mounted(<Held onPick={() => {}} start="auto" />, async document => {
			expect(sparks(document)).toBe(0);
			expect(document.querySelector(".omp-step-slider-glow")).toBeNull();
			await key(document, "ArrowRight");
			const low = sparks(document);
			await key(document, "End");
			expect(low).toBeGreaterThan(0);
			expect(sparks(document)).toBeGreaterThan(low);
			expect(document.querySelector(".omp-step-slider-glow")).not.toBeNull();
		});
	});

	it("does nothing while disabled and leaves the tab order", async () => {
		const onPick = vi.fn();
		await mounted(
			<StepSlider
				disabled
				label="Thinking level"
				onChange={onPick}
				optionAttr="data-level"
				options={options}
				value="low"
			/>,
			async document => {
				expect(slider(document).getAttribute("tabindex")).toBe("-1");
				await key(document, "ArrowRight");
				await pointer(document, "pointerdown", 90);
				await pointer(document, "pointerup", 90);
				await act(async () => (document.querySelector('[data-level="high"]') as HTMLElement).click());
				expect(onPick).not.toHaveBeenCalled();
			},
		);
	});

	it("names every step up to six, and the ends with two between on a longer ladder", async () => {
		expect(stepSliderLabelled(2)).toEqual([0, 1]);
		expect(stepSliderLabelled(6)).toEqual([0, 1, 2, 3, 4, 5]);
		expect(stepSliderLabelled(7)).toEqual([0, 2, 4, 6]);
		expect(stepSliderLabelled(8)).toEqual([0, 2, 5, 7]);
		const names = ["Auto", "Low", "Medium", "High", "XHigh", "Max", "Ultra", "Persistent"];
		await mounted(
			<StepSlider
				label="Thinking level"
				onChange={() => {}}
				optionAttr="data-level"
				options={names.map(label => ({ value: label, label }))}
				value="XHigh"
			/>,
			document => {
				// Eight dots, four names; the ends sit on the track's edges and the held step is spelled in the header.
				expect(document.querySelectorAll("[data-level]").length).toBe(8);
				const labels = Array.from(document.querySelectorAll(".omp-step-slider-labels > span"));
				expect(labels.map(label => label.textContent)).toEqual(["Auto", "Medium", "Max", "Persistent"]);
				expect(labels.map(label => label.getAttribute("data-edge"))).toEqual(["start", null, null, "end"]);
				expect(document.querySelector("[data-step-value]")?.textContent).toBe("XHigh");
			},
		);
	});
});
