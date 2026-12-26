/**
 * The A2UI views on the kit: names and roles, two-way binding into the surface's data model, checks gating a Button,
 * an inert card that takes nothing, and a type the catalog does not draw (docs/design/a2ui.md §2, §4).
 */

import { getValue, NodeResolver } from "@a2ui/web_core";
import { act } from "react";
import { describe, expect, it } from "vitest";
import { chartSeries } from "./Chart";
import { click, labelled, mounted, off, sessionOf, type as typeValue } from "./views-test-kit";

const FORM = [
	{ id: "root", component: "Column", children: ["email", "agree", "size", "volume", "send"] },
	{
		id: "email",
		component: "TextField",
		label: "Email",
		value: { "@path": "/email" },
		"@checks": [
			{ condition: { "@call": "email", args: { value: { "@path": "/email" } } }, message: "Enter an email" },
		],
	},
	{ id: "agree", component: "CheckBox", label: "I agree", value: { "@path": "/agree" } },
	{
		id: "size",
		component: "ChoicePicker",
		label: "Size",
		variant: "mutuallyExclusive",
		options: [
			{ label: "Small", value: "s" },
			{ label: "Large", value: "l" },
		],
		value: { "@path": "/size" },
	},
	{ id: "volume", component: "Slider", label: "Volume", min: 0, max: 10, value: { "@path": "/volume" } },
	{
		id: "send",
		component: "Button",
		variant: "primary",
		child: "send_label",
		action: { event: { name: "send", context: { email: { "@path": "/email" } } } },
		"@checks": [
			{ condition: { "@call": "email", args: { value: { "@path": "/email" } } }, message: "Enter an email" },
		],
	},
	{ id: "send_label", component: "Text", text: "Send" },
];

describe("A2UI views", () => {
	it("formats typed numeric strings and updates bound booleans without losing the form", async () => {
		const amount = { "@path": "/amount" };
		const session = sessionOf(
			[
				{ id: "root", component: "Column", children: ["field", "price", "count", "units", "flag", "send"] },
				{ id: "field", component: "TextField", label: "Amount", variant: "number", value: amount },
				{
					id: "price",
					component: "Text",
					text: { "@call": "formatCurrency", args: { value: amount, currency: "USD" } },
				},
				{
					id: "count",
					component: "Text",
					text: { "@call": "formatNumber", args: { value: amount, grouping: false, decimals: 2 } },
				},
				{
					id: "units",
					component: "Text",
					text: { "@call": "pluralize", args: { value: amount, one: "one unit", other: "many units" } },
				},
				{ id: "flag", component: "Text", text: { "@path": "/ready" } },
				{
					id: "send",
					component: "Button",
					child: "label",
					action: { event: { name: "send" } },
					"@checks": [
						{
							condition: { "@call": "numeric", args: { value: amount, min: 1 } },
							message: "Enter a positive amount",
						},
					],
				},
				{ id: "label", component: "Text", text: "Send" },
			],
			{ amount: "0", ready: false },
		);
		await mounted(session, false, async document => {
			const field = labelled(document, "Amount");
			const send = () => document.querySelector("[data-a2ui-action]") ?? undefined;
			expect(document.body.textContent).toContain("false");
			expect(off(send())).toBe(true);
			await typeValue(field, "1");
			expect(document.body.textContent).toContain("one unit");
			await typeValue(field, "1234.5");
			expect(document.body.textContent).toContain("$1,234.50");
			expect(document.body.textContent).toContain("1234.50");
			expect(document.body.textContent).toContain("many units");
			expect(off(send())).toBe(false);
			await act(async () => {
				session.surface("s")?.dataModel.set("/ready", true);
			});
			expect(document.body.textContent).toContain("true");
			expect(labelled(document, "Amount")).toBe(field);
			await typeValue(field, "");
			expect(off(send())).toBe(true);
		});
	});

	it("checks literal and bound array lengths and requires a boolean validation result", async () => {
		const session = sessionOf(
			[
				{ id: "root", component: "Column", children: ["send"] },
				{
					id: "send",
					component: "Button",
					child: "label",
					action: { event: { name: "send" } },
					"@checks": [
						{
							condition: { "@call": "length", args: { value: { "@path": "/selected" }, min: 2 } },
							message: "Choose two",
						},
						{ condition: { "@call": "length", args: { value: ["a", "b"], max: 2 } }, message: "Only two" },
						{ condition: { "@path": "/status" }, message: "Wait for validation" },
					],
				},
				{ id: "label", component: "Text", text: "Send" },
			],
			{ selected: ["long label"], status: { valid: true } },
		);
		expect(session.call("c")?.errors).toEqual([]);
		await mounted(session, false, async document => {
			const send = () => document.querySelector("[data-a2ui-action]") ?? undefined;
			expect(off(send())).toBe(true);
			await act(async () => {
				session.surface("s")?.dataModel.set("/selected", ["a", "b"]);
			});
			expect(off(send())).toBe(false);
			await act(async () => {
				session.surface("s")?.dataModel.set("/status", { valid: "false" });
			});
			expect(off(send())).toBe(true);
		});
	});

	it("binds each input to the data model and gates the Button on its checks", async () => {
		const session = sessionOf(FORM, { email: "", size: [], volume: 2 });
		const actions: unknown[] = [];
		session.onAction(action => void actions.push(action));
		const model = () => session.surface("s")?.dataModel.get("/");
		await mounted(session, false, async document => {
			const send = () => [...document.querySelectorAll("button")].find(b => b.textContent === "Send");
			expect(off(send())).toBe(true);
			await typeValue(labelled(document, "Email"), "ann@example.com");
			await click(labelled(document, "I agree") ?? document.querySelector('input[type="checkbox"]'), true);
			const radios = document.querySelectorAll('[role="radiogroup"] input[type="radio"]');
			await click(radios[1] ?? null, true);
			await typeValue(labelled(document, "Volume"), "7");
			expect(model()).toEqual({ email: "ann@example.com", agree: true, size: ["l"], volume: 7 });
			// The disabled Button was a Tooltip's anchor; enabled, it is a plain button again.
			expect(off(send())).toBe(false);
			await click(send() ?? null);
			expect(actions).toMatchObject([
				{ name: "send", sourceComponentId: "send", context: { email: "ann@example.com" } },
			]);
		});
	});

	it("names the radio group by its label", async () => {
		await mounted(sessionOf(FORM), false, document => {
			const group = document.querySelector('[role="radiogroup"]');
			const name = document.getElementById(group?.getAttribute("aria-labelledby") ?? "");
			expect(name?.textContent).toBe("Size");
			expect(group?.querySelectorAll("label[data-check-label]")).toHaveLength(2);
		});
	});

	it("takes nothing while inert: every input and the Button are disabled", async () => {
		await mounted(sessionOf(FORM, { email: "ann@example.com" }), true, document => {
			const controls = [...document.querySelectorAll("input, button")];
			expect(controls.length).toBeGreaterThan(4);
			for (const control of controls) expect(off(control), control.outerHTML).toBe(true);
		});
	});

	it("draws tabs, a list and a described chart with the kit's roles", async () => {
		const session = sessionOf(
			[
				{ id: "root", component: "Column", children: ["tabs", "list", "chart", "odd"] },
				{
					id: "tabs",
					component: "Tabs",
					tabs: [
						{ title: "Week", child: "week" },
						{ title: "Month", child: "month" },
					],
				},
				{ id: "week", component: "Text", text: "Seven days" },
				{ id: "month", component: "Text", text: "Thirty days" },
				{ id: "list", component: "List", children: { path: "/rows", componentId: "row" } },
				{ id: "row", component: "Text", text: { "@path": "name" } },
				{
					id: "chart",
					component: "Chart",
					kind: "bar",
					labels: ["Mon", "Tue"],
					series: [{ label: "Runs", values: { "@path": "/runs" } }],
					description: "Runs on Monday and Tuesday",
				},
				{ id: "odd", component: "Marquee", text: "?" },
			],
			{ rows: [{ name: "one" }, { name: "two" }], runs: [3, 4] },
		);
		await mounted(session, false, async document => {
			const tabs = [...document.querySelectorAll('[role="tab"]')].map(tab => tab.textContent);
			expect(tabs).toEqual(["Week", "Month"]);
			const panel = document.querySelector('[role="tabpanel"]');
			expect([panel?.getAttribute("aria-label"), panel?.textContent]).toEqual(["Week", "Seven days"]);
			expect(document.querySelectorAll('[role="list"] > [role="listitem"]')).toHaveLength(2);
			const chart = document.querySelector('[data-a2ui-chart="bar"] [role="img"]');
			expect(chart?.getAttribute("aria-label")).toBe("Runs on Monday and Tuesday");
			expect(document.querySelector("[data-a2ui-unsupported]")?.textContent).toContain("Marquee");
			expect(document.querySelector("marquee")).toBeNull();
		});
	});
});

describe("Momo's display components", () => {
	it("keeps signed changes independent of tone and gives each callout its own contrast pair and glyph", async () => {
		const tones = ["info", "tip", "warning", "danger"];
		await mounted(
			sessionOf([
				{ id: "root", component: "Column", children: ["metric", ...tones] },
				{ id: "metric", component: "Stat", label: "Latency", value: "3.8초", delta: "−0.4초", tone: "success" },
				...tones.map(tone => ({ id: tone, component: "Callout", tone, body: "Message" })),
			]),
			false,
			document => {
				const delta = document.querySelector("[data-a2ui-delta]");
				expect(delta?.querySelector(".lucide-arrow-down")).not.toBeNull();
				expect(delta?.className).toContain("--sc-success-on-soft");
				expect(document.querySelector("[data-a2ui-stat]")?.textContent).toBe("Latency3.8초−0.4초");
				const notes = Array.from(document.querySelectorAll<HTMLElement>("[role=note]"));
				expect(new Set(notes.map(note => note.querySelector("svg")?.innerHTML)).size).toBe(4);
				expect(notes.map(note => note.style.color)).toEqual(
					["info", "success", "warning", "danger"].map(color => `var(--sc-${color}-on-soft)`),
				);
			},
		);
	});
	it("draws Badge, Progress, Stat, Table, Code and Callout on the kit, a bound table following its rows", async () => {
		const session = sessionOf(
			[
				{ id: "root", component: "Column", children: ["badge", "bar", "stat", "table", "code", "note", "plain"] },
				{ id: "badge", component: "Badge", label: "Shipped", tone: "success" },
				{ id: "bar", component: "Progress", value: { "@path": "/done" }, max: 8, label: "Tests", tone: "warning" },
				{ id: "stat", component: "Stat", label: "Builds", value: "1,204", delta: "+12%", tone: "success" },
				{
					id: "table",
					component: "Table",
					columns: [
						{ key: "name", label: "Step" },
						{ key: "ms", label: "ms", align: "end" },
					],
					rows: { "@path": "/rows" },
					compact: true,
				},
				{ id: "code", component: "Code", code: "bun run build", language: "bash", copyable: false },
				{ id: "note", component: "Callout", tone: "warning", title: "Heads up", body: "Rebuild **first**." },
				{ id: "plain", component: "Callout", body: "No title here." },
			],
			{ done: 2, rows: [{ name: "boot", ms: 412 }, { name: "paint" }] },
		);
		await mounted(session, false, async document => {
			expect(document.body.textContent).toContain("Shipped");
			const bar = document.querySelector('[role="progressbar"]');
			expect(bar?.getAttribute("aria-valuenow")).toBe("0.25");
			expect(bar?.getAttribute("aria-label")).toBe("Tests");
			expect(bar?.getAttribute("aria-valuetext")).toBe("2 / 8 · 25%");
			const progress = document.querySelector("[data-a2ui-progress]");
			expect(progress?.querySelector("strong")?.textContent).toBe("25%");
			expect(progress?.textContent).toContain("2 / 8");
			expect(document.querySelector("[data-a2ui-stat]")?.textContent).toBe("Builds1,204+12%");
			const cells = () =>
				[...document.querySelectorAll("[data-a2ui-table] tr")].map(row =>
					[...row.querySelectorAll("th, td")].map(cell => cell.textContent),
				);
			expect(cells()).toEqual([
				["Step", "ms"],
				["boot", "412"],
				["paint", ""],
			]);
			expect(document.querySelector("[data-a2ui-table] th")?.getAttribute("scope")).toBe("col");
			await act(async () => session.surface("s")?.dataModel.set("/rows", [{ name: "ship", ms: 9 }]));
			expect(cells()).toEqual([
				["Step", "ms"],
				["ship", "9"],
			]);
			expect(document.querySelector("code.language-bash")?.textContent).toBe("bun run build");
			const notes = [...document.querySelectorAll('[role="note"]')];
			expect(notes.map(note => [note.getAttribute("data-a2ui-callout"), note.getAttribute("aria-label")])).toEqual([
				["warning", "Heads up"],
				["info", "Note"],
			]);
			expect(notes[0]?.querySelector("strong")?.textContent).toBe("first");
		});
	});
});

describe("Chart series", () => {
	it("reads a bound series from the data model and follows it", () => {
		const session = sessionOf(
			[
				{
					id: "root",
					component: "Chart",
					kind: "bar",
					labels: ["Mon", "Tue"],
					series: [
						{ label: "Runs", values: { "@path": "/runs" } },
						{ label: "Goal", values: [4, 4] },
					],
					description: "Runs against the goal",
				},
			],
			{ runs: [3, 5] },
		);
		const surface = session.surface("s");
		const node = surface && getValue(new NodeResolver(surface).rootNode);
		if (!surface || !node) throw new Error("no chart");
		const shown = () => chartSeries(getValue(node.props).series);
		expect(shown()).toEqual([
			{ label: "Runs", values: [3, 5] },
			{ label: "Goal", values: [4, 4] },
		]);
		surface.dataModel.set("/runs", [6, 7]);
		expect(shown()[0]).toEqual({ label: "Runs", values: [6, 7] });
	});
});

it("keeps chip targets grouped, captions muted and a long action label wrappable", async () => {
	const text = "선택한 프로젝트의 모든 변경 사항을 검토한 다음 설정을 저장하고 작업을 계속합니다";
	await mounted(
		sessionOf(
			[
				{ id: "root", component: "Column", children: ["caption", "picker", "button"] },
				{ id: "caption", component: "Text", text: "도움말", variant: "caption" },
				{
					id: "picker",
					component: "ChoicePicker",
					displayStyle: "chips",
					options: [{ label: "서울", value: "seoul" }],
					value: { "@path": "/city" },
				},
				{ id: "button", component: "Button", action: { event: { name: "send" } }, child: "label" },
				{ id: "label", component: "Text", text },
			],
			{ city: [] },
		),
		false,
		doc => {
			expect(doc.querySelector('[data-a2ui-choices="chips"] button')?.textContent).toBe("서울");
			const caption = doc.querySelector(".markdown-body")?.parentElement;
			expect(caption?.className).toContain("font:inherit");
			expect(caption?.className).toContain("text-inherit");
			const button = doc.querySelector("button:not([aria-pressed])");
			expect(button?.textContent).toBe(text);
			for (const token of ["max-w-full", "whitespace-normal", "min-h-(--sc-button-md)"])
				expect(button?.classList.contains(token)).toBe(true);
		},
	);
});
