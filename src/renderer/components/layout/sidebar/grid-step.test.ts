import { parseHTML } from "linkedom";
import { describe, expect, it } from "vitest";
import { gridStep } from "./grid-step";

/** A header, `members` in lines of `columns`, and a row under them, 30 px a line. */
function list(members: number, columns: number, after = true) {
	const cells = Array.from({ length: members }, (_, n) => `<p class="omp-list-row"><button id="m${n}"></button></p>`);
	const { document } = parseHTML(
		`<body><button id="head"></button><div data-roving-grid>${cells.join("")}</div>${after ? '<button id="next"></button>' : ""}</body>`,
	);
	const items = [...document.querySelectorAll<HTMLElement>("button")];
	for (const [n, row] of [...document.querySelectorAll<HTMLElement>(".omp-list-row")].entries())
		row.getBoundingClientRect = () =>
			({ top: 30 * (1 + Math.floor(n / columns)), left: 100 * (n % columns) }) as DOMRect;
	return (from: string, key: string) => gridStep(items, document.getElementById(from), key)?.id;
}

describe("gridStep", () => {
	it("steps by the lines as drawn and leaves the grid at its ends", () => {
		const step = list(5, 2);
		expect(step("m0", "ArrowRight")).toBe("m1");
		expect(step("m1", "ArrowLeft")).toBe("m0");
		expect(step("m0", "ArrowDown")).toBe("m2");
		expect(step("m3", "ArrowUp")).toBe("m1");
		// The last line has one row: the nearest there is.
		expect(step("m3", "ArrowDown")).toBe("m4");
		expect(step("m1", "ArrowUp")).toBe("head");
		expect(step("m4", "ArrowDown")).toBe("next");
		expect(list(4, 2)("m2", "ArrowDown")).toBe("next");
		expect(list(4, 2, false)("m2", "ArrowDown")).toBe("m2");
	});

	it("leaves every other key and row to the list", () => {
		const step = list(4, 2);
		expect(step("m1", "ArrowRight")).toBeUndefined();
		expect(step("m2", "ArrowLeft")).toBeUndefined();
		expect(step("m0", "End")).toBeUndefined();
		expect(step("head", "ArrowDown")).toBeUndefined();
	});

	it("steps through one column as through any other list", () => {
		const step = list(3, 1);
		expect(step("m0", "ArrowDown")).toBe("m1");
		expect(step("m0", "ArrowRight")).toBeUndefined();
	});
});
