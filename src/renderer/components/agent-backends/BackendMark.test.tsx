/**
 * The OMP backend draws omp's own symbol (upstream's block π), never Momo's mark or a generic chip glyph: the owner
 * asked for the real symbol (#295) and it regressed where `BackendMark` and the add-account dialog drew their own.
 */

import { readFileSync } from "node:fs";
import { join } from "node:path";
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it } from "vitest";
import { BackendMark } from "./BackendMark";
import { OmpMark } from "./OmpMark";

const OMP_PATH = "M10 14h45v9h-9v33h-9V23h-9v22h-9V23h-9z";

async function html(node: React.ReactNode): Promise<Element> {
	const { document, window } = parseHTML("<html><body></body></html>");
	Object.assign(globalThis, { document, window, IS_REACT_ACT_ENVIRONMENT: true });
	const root = createRoot(document.body as unknown as globalThis.Element);
	await act(async () => root.render(node));
	const copy = document.body.cloneNode(true) as unknown as Element;
	await act(async () => root.unmount());
	return copy;
}

describe("the OMP symbol", () => {
	it("is what BackendMark draws for the omp backend, at the size it is given", async () => {
		const body = await html(<BackendMark backend={{ kind: "omp" }} className="size-4" />);
		const mark = body.querySelector("[data-backend-mark='omp']");
		expect(mark?.hasAttribute("data-omp-mark")).toBe(true);
		expect(mark?.className).toContain("size-4");
		expect(mark?.className).not.toContain("size-5");
		expect(mark?.querySelector("path")?.getAttribute("d")).toBe(OMP_PATH);
		// Not Momo's own mark.
		expect(body.querySelector("[data-brand-mark]")).toBeNull();
		expect(body.querySelectorAll("svg").length).toBe(1);
	});

	it("is the same drawing as OmpMark alone", async () => {
		const backend = await html(<BackendMark backend={{ kind: "omp" }} />);
		const alone = await html(<OmpMark />);
		expect(backend.innerHTML).toBe(alone.innerHTML);
	});

	it("is what the add-account dialog's OMP row and the model chip draw: no Cpu glyph, no Momo mark", () => {
		const read = (path: string) => readFileSync(join(import.meta.dirname, "..", path), "utf8");
		const dialog = read("settings/accounts/AddAccountModal.tsx");
		expect(dialog).not.toMatch(/\bCpu\b/);
		expect(dialog).toMatch(/"data-wizard-category": "omp"[\s\S]{0,120}<BackendMark backend=\{\{ kind: "omp" \}\}/);
		const chip = read("layout/composer/ComposerToolbar.tsx");
		expect(chip).not.toContain("BrandMark");
		expect(chip).toMatch(/data-omp-badge[\s\S]{0,80}<OmpMark/);
	});
});
