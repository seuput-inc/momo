/** The composer must never give its height to the transcript during a measurement (DI-2). */
import { parseHTML } from "linkedom";
import { describe, expect, it } from "vitest";
import { fieldCeiling, fitFieldHeight } from "./field-height";

const PANE = 800;
const BOX_PADDING = 16;
const LINE = 24;

/** linkedom lays nothing out: a pane, the composer field in its box, and the transcript that shares the pane. */
function composer(lines: number, boxStyle = "") {
	const { document } = parseHTML(
		`<div class="omp-session-pane"><div style="${boxStyle}"><textarea></textarea></div></div>`,
	);
	const pane = document.querySelector("div") as HTMLElement;
	const field = document.querySelector("textarea") as HTMLTextAreaElement;
	const box = field.parentElement as HTMLElement;
	field.value = Array.from({ length: lines }, (_, line) => `line ${line + 1}`).join("\n");
	field.style.height = `${LINE}px`;
	const px = (value: string) => Number.parseFloat(value) || 0;
	const boxHeight = () => Math.max(px(field.style.height) + BOX_PADDING, px(box.style.minHeight));
	const transcript = { scrollHeight: 5_000, scrollTop: 0, viewport: 0 };
	// One layout: the transcript gets what the composer leaves, and a viewport that grew clamps its offset.
	const layout = () => {
		transcript.viewport = PANE - boxHeight();
		transcript.scrollTop = Math.min(transcript.scrollTop, transcript.scrollHeight - transcript.viewport);
	};
	layout();
	transcript.scrollTop = transcript.scrollHeight - transcript.viewport;
	const reads: string[] = [];
	const read = (what: string, value: () => number) => () => {
		layout();
		reads.push(`${what} at ${field.style.height}`);
		return value();
	};
	const contentHeight = () => field.value.split("\n").length * LINE;
	Object.defineProperty(field, "clientHeight", { get: () => px(field.style.height) });
	Object.defineProperty(field, "scrollHeight", {
		get: read("field", () => Math.max(contentHeight(), field.clientHeight)),
	});
	const append = box.append.bind(box);
	box.append = (...nodes) => {
		append(...nodes);
		const probe = box.lastElementChild as HTMLTextAreaElement;
		Object.defineProperty(probe, "scrollHeight", {
			get: read("probe", () => {
				expect(probe.value).toBe(field.value);
				expect(probe.style.position).toBe("fixed");
				expect(probe.style.visibility).toBe("hidden");
				return contentHeight();
			}),
		});
	};
	Object.defineProperty(pane, "clientHeight", { get: read("pane.clientHeight", () => PANE) });
	box.getBoundingClientRect = () => {
		layout();
		return { height: boxHeight() } as DOMRect;
	};
	return { field, box, transcript, reads, layout };
}

describe("fitFieldHeight", () => {
	it("grows the field to its text without moving a transcript that rides its live edge", () => {
		const { field, transcript, layout } = composer(4);
		const atEdge = transcript.scrollTop;
		fitFieldHeight(field, false);
		layout();
		expect(field.style.height).toBe(`${4 * LINE}px`);
		// The viewport shrank by three lines and the offset stayed: the transcript's resize observer closes
		// that distance. A clamp during the measure would have taken a line off the offset first.
		expect(transcript.scrollTop).toBe(atEdge);
		expect(transcript.scrollHeight - transcript.scrollTop - transcript.viewport).toBe(3 * LINE);
	});

	it("uses the live height without collapsing the field or holding its box on one-line edits and growth", () => {
		const { box, field, reads } = composer(1, "min-height: 10px");
		for (const text of ["ㅎ", "하", "한", "한글", "가\n나\n다"]) {
			field.value = text;
			fitFieldHeight(field, false);
		}
		expect(reads).toEqual(Array(5).fill(["pane.clientHeight at 24px", "field at 24px"]).flat());
		expect(field.style.height).toBe("72px");
		expect(box.style.minHeight).toBe("10px");
	});

	it("caps a large paste, measures a deletion offscreen and resets an empty field without a read", () => {
		const { field, box, reads } = composer(100);
		fitFieldHeight(field, false);
		expect(field.style.height).toBe("320px");
		field.value = "가\n나\n";
		fitFieldHeight(field, false);
		expect(field.style.height).toBe("72px");
		expect(reads.at(-1)).toBe("probe at 320px");
		expect(box.children).toHaveLength(1);
		field.value = "가";
		fitFieldHeight(field, false);
		expect(field.style.height).toBe("24px");
		expect(reads.at(-1)).toBe("probe at 72px");
		reads.length = 0;
		field.value = "";
		fitFieldHeight(field, false);
		expect(field.style.height).toBe("24px");
		expect(reads).toEqual([]);
	});

	it("leaves the expanded field's height to CSS", () => {
		const { field, box, reads } = composer(3);
		fitFieldHeight(field, true);
		expect(field.style.height).toBe("");
		expect(box.style.minHeight).toBe("");
		expect(reads).toEqual([]);
	});
});

describe("fieldCeiling", () => {
	it("is 40 % of the pane while the screen has room", () => {
		expect(fieldCeiling(800, 844)).toBe(320);
		expect(fieldCeiling(1000, 1200)).toBe(400);
	});

	it("never leaves less than 120 px of the visible screen (a phone with its keyboard up)", () => {
		// 508 px visible, a 500 px pane: 40 % would be 200, the visible room allows 388.
		expect(fieldCeiling(500, 508)).toBe(200);
		// 240 px visible (landscape with a keyboard): the field may take 120 of it.
		expect(fieldCeiling(300, 240)).toBe(120);
		expect(fieldCeiling(300, 100)).toBe(0);
	});
});
