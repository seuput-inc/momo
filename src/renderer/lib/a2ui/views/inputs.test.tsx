import { act } from "react";
import { describe, expect, it } from "vitest";
import { click, labelled, mounted, sessionOf, type } from "./views-test-kit";

const options = [
	{ label: "Blue", value: "b" },
	{ label: "Green", value: "g" },
];
const bound = { "@path": "/value" };

describe("input checks", () => {
	it.each(["shortText", "longText"])(
		"reports a required %s field left empty on blur, then clears on edit",
		async variant => {
			const session = sessionOf(
				[
					{
						id: "root",
						component: "TextField",
						variant,
						label: "Name",
						value: bound,
						"@checks": [{ condition: { "@call": "required", args: { value: bound } }, message: "Enter a name" }],
					},
				],
				{ value: "" },
			);
			await mounted(session, false, async document => {
				const field = labelled(document, "Name");
				expect(document.querySelector('[role="alert"]')).toBeNull();
				await act(async () => {
					Object.assign(field ?? {}, { attachEvent() {}, detachEvent() {} });
					field?.dispatchEvent(new window.Event("focusin", { bubbles: true }));
				});
				const hint = field?.getAttribute("aria-describedby");
				expect(document.getElementById(hint ?? "")?.textContent).toBe("Enter a name");
				expect(document.querySelector('[role="alert"]')).toBeNull();
				await act(async () => {
					field?.dispatchEvent(new window.Event("focusout", { bubbles: true }));
				});
				const alert = document.querySelector('[role="alert"]');
				expect(alert?.textContent).toBe("Enter a name");
				expect(alert?.id).toBe(hint);
				expect(field?.getAttribute("aria-describedby")).toBe(alert?.id);
				await type(field, "Ann");
				expect(document.querySelector('[role="alert"]')).toBeNull();
			});
		},
	);

	it.each([
		{ component: "CheckBox", props: {}, initial: false, selector: '[type="checkbox"]' },
		{ component: "Slider", props: { max: 10 }, initial: 1, selector: '[type="range"]' },
		{ component: "DateTimeInput", props: { enableDate: true }, initial: "", selector: '[type="date"]' },
		{ component: "ChoicePicker", props: { options }, initial: [], selector: '[type="radio"]' },
	])("$component announces the first failed @check after an edit and clears it when valid", async test => {
		const session = sessionOf(
			[
				{
					id: "root",
					component: test.component,
					label: "Field",
					value: bound,
					...test.props,
					"@checks": [{ condition: { "@path": "/allowed" }, message: "Try again" }],
				},
			],
			{ value: test.initial, allowed: false },
		);
		await mounted(session, false, async document => {
			expect(document.querySelector('[role="alert"]')).toBeNull();
			const control = document.querySelector(test.selector);
			if (test.component === "DateTimeInput") await type(control, "2026-04-01");
			else if (test.component === "Slider") await type(control, "6");
			else await click(control, true);
			const alert = document.querySelector('[role="alert"]');
			expect(alert?.textContent).toBe("Try again");
			expect(document.querySelector('[aria-invalid="true"]')?.getAttribute("aria-describedby")).toBe(alert?.id);
			await act(async () => session.surface("s")?.dataModel.set("/allowed", true));
			expect(document.querySelector('[role="alert"]')).toBeNull();
		});
	});
});

describe("ChoicePicker", () => {
	it.each(["checkbox", "chips"])("filters %s choices without changing the single selection", async displayStyle => {
		const session = sessionOf(
			[
				{
					id: "root",
					component: "ChoicePicker",
					label: "Colours",
					filterable: true,
					displayStyle,
					options,
					value: bound,
				},
			],
			{ value: ["b"] },
		);
		await mounted(session, false, async document => {
			const search = document.querySelector('input[type="search"]');
			await type(search, "absent");
			expect(document.querySelector('[role="status"]')?.textContent).toBe("No matching options");
			await type(search, "ReE");
			const choices = document.querySelectorAll(displayStyle === "chips" ? "[aria-pressed]" : 'input[type="radio"]');
			expect(choices).toHaveLength(1);
			expect(session.surface("s")?.dataModel.get("/value")).toEqual(["b"]);
			await click(choices[0], displayStyle === "chips" ? undefined : true);
			expect(session.surface("s")?.dataModel.get("/value")).toEqual(["g"]);
			await type(search, "");
			expect(
				document.querySelectorAll(displayStyle === "chips" ? "[aria-pressed]" : 'input[type="radio"]'),
			).toHaveLength(2);
		});
	});

	it("retains hidden selections in a filtered multi-select", async () => {
		const session = sessionOf(
			[
				{
					id: "root",
					component: "ChoicePicker",
					variant: "multipleSelection",
					filterable: true,
					options,
					value: bound,
				},
			],
			{ value: ["b"] },
		);
		await mounted(session, false, async document => {
			await type(document.querySelector('input[type="search"]'), "Green");
			await click(document.querySelector('input[type="checkbox"]'), true);
			expect(session.surface("s")?.dataModel.get("/value")).toEqual(["b", "g"]);
		});
	});

	it("filters a long native select while retaining its bound value", async () => {
		const session = sessionOf(
			[
				{
					id: "root",
					component: "ChoicePicker",
					label: "Colours",
					filterable: true,
					options: [...options, ...Array.from({ length: 15 }, (_, i) => ({ value: String(i), label: String(i) }))],
					value: bound,
				},
			],
			{ value: ["b"] },
		);
		await mounted(session, false, async document => {
			await type(document.querySelector('input[type="search"]'), "Green");
			expect(
				[...document.querySelectorAll("select option:not([hidden])")].map(option => option.textContent),
			).toEqual(["Green"]);
			expect(session.surface("s")?.dataModel.get("/value")).toEqual(["b"]);
		});
	});
});

describe("input value contracts", () => {
	it("keeps numeric TextField writes as DynamicString, including an empty edit", async () => {
		const session = sessionOf([
			{ id: "root", component: "TextField", variant: "number", label: "Count", value: bound },
		]);
		await mounted(session, false, async document => {
			const input = labelled(document, "Count");
			for (const value of ["2.50", ""]) {
				await type(input, value);
				expect(session.surface("s")?.dataModel.get("/value")).toBe(value);
			}
		});
	});

	it.each([
		{ flags: { enableDate: true }, type: "date", value: "2026-03-01", min: "2026-02-28", max: "2026-03-02" },
		{ flags: { enableTime: true }, type: "time", value: "00:15:31.125", min: "23:10", max: "06:50" },
		{
			flags: { enableDate: true, enableTime: true },
			type: "datetime-local",
			value: "2026-03-01T00:15:31.125",
			min: "2026-02-28T23:10",
			max: "2026-03-02T06:50",
		},
	])("normalizes ISO values and bounds for a native $type control", async test => {
		const session = sessionOf(
			[
				{
					id: "root",
					component: "DateTimeInput",
					...test.flags,
					value: bound,
					min: { "@path": "/min" },
					max: "2026-03-02T06:50+09:00",
				},
			],
			{ value: "2026-03-01T00:15:31.125Z", min: "2026-02-28T23:10-05:00" },
		);
		await mounted(session, false, document => {
			const input = document.querySelector("input");
			expect([input?.type, input?.value, input?.getAttribute("min"), input?.getAttribute("max")]).toEqual([
				test.type,
				test.value,
				test.min,
				test.max,
			]);
		});
	});

	it("requires an enabled date or time picker", async () => {
		await mounted(sessionOf([{ id: "root", component: "DateTimeInput", value: "" }]), false, document => {
			expect(document.querySelector("input")).toBeNull();
		});
	});
});
