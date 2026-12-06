import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { readStyles } from "./stylesheet-test-source";

// The drawer's session list sits beside the update card, the Get started guide and the usage limits footer, which
// are outside its scroller (Sidebar.tsx). On a 390 × 844 phone with the guide open they left the list 8 px (live QA,
// Dec 2026): the list now keeps a floor and the drawer scrolls what no longer fits.
const css = readStyles("mobile", "work-board", "sidebar", "composer", "work-card");
const sidebar = readFileSync(new URL("../components/layout/sidebar/Sidebar.tsx", import.meta.url), "utf8");
/** Every block `selector` heads from `from` on (outside a media query too), joined. */
const rule = (selector: string, from = 0, to = css.length): string => {
	const bodies: string[] = [];
	for (let start = css.indexOf(`${selector} {`, from); start >= 0 && start < to; ) {
		bodies.push(css.slice(start, css.indexOf("}", start)));
		start = css.indexOf(`${selector} {`, start + 1);
	}
	return bodies.join("\n");
};

describe("the drawer's session list", () => {
	it("is the sidebar's flexible scroller, with the guide and footer beside it", () => {
		const list = sidebar.indexOf('data-tour="sessions"');
		expect(list).toBeGreaterThan(0);
		const guide = sidebar.indexOf("<StarterGuide", list);
		const footer = sidebar.indexOf("<SidebarFooter", list);
		expect(guide).toBeGreaterThan(list);
		expect(footer).toBeGreaterThan(guide);
	});

	it("keeps a floor of rows and lets the drawer scroll the rest", () => {
		expect(rule('.omp-drawer .omp-session-sidebar > [data-tour="sessions"]')).toMatch(
			/min-height:\s*min\(40dvh,\s*280px\)/,
		);
		expect(rule(".omp-drawer .omp-session-sidebar")).toMatch(/overflow-y:\s*auto/);
	});

	it("gives the session menu its own touch column across both text lines", () => {
		const slot = "var(--sc-row-action, 36px)";
		expect(rule(".omp-drawer .omp-sidebar-session-row:has([data-sidebar-row-menu])")).toContain(
			`padding-inline-end: ${slot}`,
		);
		expect(rule(".omp-drawer .omp-session-row-end:has(> [data-sidebar-row-menu])")).toContain("position: static");
		const menu = rule("html[data-shell] .omp-drawer .omp-sidebar-session-row [data-sidebar-row-menu]");
		expect(menu).toContain("position: absolute");
		expect(menu).toContain(`width: ${slot}`);
		expect(menu).toContain(`height: ${slot}`);
	});

	it("drops the floor where a sideways phone lets the list take its rows' height", () => {
		const landscape = css.indexOf("@media (max-height: 499px)");
		expect(landscape).toBeGreaterThan(0);
		const body = rule('html[data-shell="phone"] .omp-session-sidebar > [data-tour="sessions"]', landscape);
		expect(body).toMatch(/flex:\s*none/);
		expect(body).toMatch(/min-height:\s*0/);
	});
});
