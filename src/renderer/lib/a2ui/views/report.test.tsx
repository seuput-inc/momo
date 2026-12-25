/** The dense report components: Gallery, Accordion, KeyValue, Steps, FileTree and a Stat's trend. */
import { act } from "react";
import { describe, expect, it } from "vitest";
import { fileTree } from "./outline";
import { click, mounted, sessionOf } from "./views-test-kit";

const PICTURE = "data:image/png;base64,iVBORw0KGgo=";
const surface = (root: Record<string, unknown>, ...rest: Record<string, unknown>[]) =>
	sessionOf([{ id: "root", ...root }, ...rest]);

describe("Gallery", () => {
	const images = ["One", "Two", "Three"].map(caption => ({ url: PICTURE, caption }));

	it("lays the pictures out as a grid with their captions", async () => {
		await mounted(surface({ component: "Gallery", images, fit: "cover" }), false, document => {
			const items = [...document.querySelectorAll('[data-a2ui-gallery="grid"] > li')];
			expect(items.map(item => item.querySelector("p")?.textContent)).toEqual(["One", "Two", "Three"]);
			expect(document.querySelectorAll("img.object-cover")).toHaveLength(3);
		});
	});

	it("steps through a carousel by its buttons and by a swipe", async () => {
		await mounted(surface({ component: "Gallery", images, layout: "carousel" }), false, async document => {
			const strip = document.querySelector('[data-a2ui-gallery="carousel"]');
			const list = strip?.querySelector("ul");
			if (!strip || !list) throw new Error("no carousel");
			const wentTo: number[] = [];
			Object.assign(list, { scrollTo: ({ left }: { left: number }) => wentTo.push(left) });
			Object.defineProperty(list, "clientWidth", { value: 300 });
			const [previous, next] = ["Previous image", "Next image"].map(name =>
				strip.querySelector(`button[aria-label="${name}"]`),
			);
			const caption = () => strip.querySelector("p")?.textContent;
			expect(strip.textContent).toContain("1 / 3");
			await click(previous);
			expect(wentTo).toEqual([]);
			await click(next);
			await click(next);
			expect(wentTo).toEqual([300, 600]);
			expect(caption()).toBe("Three");
			await click(next);
			expect(wentTo).toHaveLength(2);
			await act(async () => {
				Object.defineProperty(list, "scrollLeft", { value: 290 });
				list.dispatchEvent(new window.Event("scroll"));
			});
			expect(caption()).toBe("Two");
			expect(strip.textContent).toContain("2 / 3");
		});
	});
});

it("Accordion folds each section on its own and starts one open where the agent says", async () => {
	const session = surface(
		{
			component: "Accordion",
			items: [
				{ title: "Log", child: "log", badge: "2 warnings", tone: "warning", open: true },
				{ title: "Why", child: "why" },
			],
		},
		{ id: "log", component: "Text", text: "Compiled" },
		{ id: "why", component: "Text", text: "Because" },
	);
	await mounted(session, false, async document => {
		const [log, why] = document.querySelectorAll("[data-a2ui-accordion] button");
		const open = () => [log, why].map(button => button?.getAttribute("aria-expanded"));
		expect(open()).toEqual(["true", "false"]);
		expect(log?.textContent).toContain("2 warnings");
		await click(why ?? null);
		expect(open()).toEqual(["true", "true"]);
		expect(document.body.textContent).toContain("Because");
		await click(log ?? null);
		expect(open()).toEqual(["false", "true"]);
	});
});

it("KeyValue pairs each label with its value, as code or as a toned badge", async () => {
	const items = [
		{ label: "Branch", value: { "@path": "/branch" }, code: true },
		{ label: "Checks", value: "Passed", tone: "success" },
		{ label: "Rows", value: "14" },
	];
	const session = sessionOf([{ id: "root", component: "KeyValue", items }], { branch: "feat/rows" });
	await mounted(session, false, document => {
		const text = (tag: string) =>
			[...document.querySelectorAll(`[data-a2ui-keyvalue] ${tag}`)].map(node => node.textContent);
		expect(text("dt")).toEqual(["Branch", "Checks", "Rows"]);
		expect(text("dd")).toEqual(["feat/rows", "Passed", "14"]);
		expect(text("dd code")).toEqual(["feat/rows"]);
	});
});

it("Steps say each state in words and mark the one under way", async () => {
	const items = [
		{ title: "Build", status: "done", time: "2 min" },
		{ title: "Test", status: "active", detail: "214 of 260" },
		{ title: "Ship" },
	];
	await mounted(surface({ component: "Steps", items }), false, document => {
		const steps = [...document.querySelectorAll("[data-a2ui-step]")];
		expect(steps.map(step => step.getAttribute("data-a2ui-step"))).toEqual(["done", "active", "pending"]);
		expect(steps.map(step => step.getAttribute("aria-current"))).toEqual([null, "step", null]);
		expect(steps.map(step => step.querySelector(".sr-only")?.textContent)).toEqual([
			" · Done",
			" · In progress",
			" · Not started",
		]);
		expect(steps[0]?.textContent).toContain("2 min");
		expect(steps[1]?.textContent).toContain("214 of 260");
	});
});

describe("FileTree", () => {
	const files = [
		{ path: "src/renderer/lib/a.ts", status: "added", note: "+3" },
		{ path: "src\\renderer\\lib\\b.ts", status: "deleted" },
		{ path: "README.md" },
	];
	const rows = (document: Document) =>
		[...document.querySelectorAll('[role="treeitem"]')].map(row => row.textContent ?? "");

	it("joins folders that hold one folder and drops empty and dot parts", () => {
		const paths = ["./a/b/x.ts", "a/b/c/y.ts", "/z.ts", "a//b/x2.ts", ""];
		const tree = fileTree(paths.map(path => ({ path, note: "" })));
		expect([...tree.folders.keys()]).toEqual(["a/b"]);
		expect(tree.files.map(file => file.name)).toEqual(["z.ts"]);
		const inner = tree.folders.get("a/b");
		expect(inner?.files.map(file => file.name)).toEqual(["x.ts", "x2.ts"]);
		expect([...(inner?.folders.keys() ?? [])]).toEqual(["c"]);
	});

	it("shows files under their folder with status and note, and folds it", async () => {
		await mounted(surface({ component: "FileTree", files }), false, async document => {
			expect(rows(document)).toHaveLength(4);
			expect(rows(document)[0]).toContain("src/renderer/lib");
			expect(rows(document)[1]).toMatch(/a\.ts\+3.*A/);
			await click(document.querySelector('[role="treeitem"]'));
			expect(rows(document)).toHaveLength(2);
			await click(document.querySelector('[role="treeitem"]'));
			expect(rows(document)).toHaveLength(4);
		});
	});

	it("starts folded when asked", async () => {
		await mounted(surface({ component: "FileTree", files, collapsed: true }), false, async document => {
			expect(rows(document)).toHaveLength(2);
			await click(document.querySelector('[role="treeitem"]'));
			expect(rows(document)).toHaveLength(4);
		});
	});
});

it("Stat draws its trend from two points on, bound or literal, and a flat one in the middle", async () => {
	const stat = (trend: unknown) =>
		sessionOf([{ id: "root", component: "Stat", label: "Tests", value: "12", trend }], { runs: [1, 3, 2] });
	const points = async (trend: unknown) => {
		let found: string | null | undefined;
		await mounted(stat(trend), false, document => {
			found = document.querySelector("[data-a2ui-trend] polyline")?.getAttribute("points");
		});
		return found;
	};
	expect(await points({ "@path": "/runs" })).toBe("0.0,18.5 32.0,1.5 64.0,10.0");
	expect(await points([5, 5])).toBe("0.0,10.0 64.0,10.0");
	expect(await points({ "@path": "/none" })).toBeUndefined();
});
