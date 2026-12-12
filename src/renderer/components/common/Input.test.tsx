/**
 * Field labeling: a field's label names the control alone, and its hint or
 * error describes it. Wrapping the control in a <label> folded the hint and a
 * trailing button ("Show API key") into the control's accessible name.
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, expect, it } from "vitest";
import { I18nProvider } from "../../lib/i18n";
import { FieldShell, Input, SearchField, TextArea } from "./Input";
import { Select } from "./Select";

const { document, window, Event, HTMLElement, Node } = parseHTML("<html><body></body></html>");

const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.Event = Event;
globals.HTMLElement = HTMLElement;
globals.Node = Node;
globals.IS_REACT_ACT_ENVIRONMENT = true;

let root: Root | undefined;

afterEach(async () => {
	await act(async () => root?.unmount());
	document.body.innerHTML = "";
});

async function render(node: React.ReactNode): Promise<void> {
	const container = document.createElement("div");
	document.body.appendChild(container);
	root = createRoot(container as unknown as Element);
	await act(async () => {
		root?.render(node);
	});
}

/** The text a screen reader names `control` by, through label[for]. */
function labelText(control: Element): string {
	const label = document.body.querySelector(`label[for="${control.getAttribute("id")}"]`);
	return label?.textContent ?? "";
}

function description(control: Element): string {
	return (control.getAttribute("aria-describedby") ?? "")
		.split(" ")
		.map(id => document.getElementById(id)?.textContent ?? "")
		.join(" ")
		.trim();
}

it("names an input by its label alone, with the hint as its description", async () => {
	await render(
		<Input
			hint="Optional — stored in models.yml."
			label="API key"
			trailing={
				<button aria-label="Show API key" type="button">
					eye
				</button>
			}
		/>,
	);
	const input = document.body.querySelector("input") as unknown as Element;
	expect(input.closest("label")).toBeNull();
	expect(labelText(input)).toBe("API key");
	expect(description(input)).toBe("Optional — stored in models.yml.");
});

it("describes a field by its error once there is one, and keeps a caller's own description", async () => {
	await render(
		<>
			<span id="extra">Also see the docs.</span>
			<TextArea aria-describedby="extra" error="Base URL is required" hint="Ignored" label="Base URL" />
			<Select
				hint="The API shape the endpoint speaks."
				id="api"
				label="Protocol"
				options={[{ value: "a", label: "A" }]}
			/>
		</>,
	);
	const textarea = document.body.querySelector("textarea") as unknown as Element;
	expect(labelText(textarea)).toBe("Base URL");
	expect(description(textarea)).toBe("Also see the docs. Base URL is required");
	const select = document.body.querySelector("select") as unknown as Element;
	expect(select.getAttribute("id")).toBe("api");
	expect(labelText(select)).toBe("Protocol");
	expect(description(select)).toBe("The API shape the endpoint speaks.");
});

it("announces an error, and names a group a label cannot point at through its labelled-by id", async () => {
	await render(
		<FieldShell error="Choose a folder" label="Models" labelId="models-label" noteId="models-note">
			<div aria-describedby="models-note" aria-labelledby="models-label" role="group">
				<button type="button">Sonnet</button>
			</div>
		</FieldShell>,
	);
	const group = document.body.querySelector("[role=group]") as unknown as Element;
	expect(document.body.querySelector("label")).toBeNull();
	expect(document.getElementById(group.getAttribute("aria-labelledby") ?? "")?.textContent).toBe("Models");
	expect(description(group)).toBe("Choose a folder");
	expect(document.body.querySelector("[role=alert]")?.textContent).toBe("Choose a folder");
});

it("grows an auto-grow field to its content plus its border, so an empty field has nothing to scroll", async () => {
	// A layout stand-in: 18px of padding and 2px of border around one 18px line, border-box sizing.
	const PADDING = 16;
	const BORDER = 2;
	const LINE = 18;
	const height = (element: Element) => Number.parseFloat((element as HTMLElement).style.height) || 0;
	const prototype = HTMLElement.prototype;
	Object.defineProperties(prototype, {
		scrollHeight: { configurable: true, get: () => PADDING + LINE },
		offsetHeight: {
			configurable: true,
			get(this: Element) {
				return Math.max(height(this), PADDING + BORDER);
			},
		},
		clientHeight: {
			configurable: true,
			get(this: Element) {
				return Math.max(height(this) - BORDER, PADDING);
			},
		},
	});
	try {
		await render(<TextArea autoGrow label="Message" />);
		const textarea = document.body.querySelector("textarea") as unknown as HTMLElement;
		expect(textarea.style.height).toBe(`${PADDING + LINE + BORDER}px`);
		// Box 36px + border 2px: the content (34px) fits the client box exactly.
		expect(textarea.scrollHeight).toBeLessThanOrEqual(textarea.clientHeight);
	} finally {
		for (const key of ["scrollHeight", "offsetHeight", "clientHeight"]) Reflect.deleteProperty(prototype, key);
	}
});

it("grows an auto-grow field to a value set by code, as a sheet's prefill sets it after the field mounted", async () => {
	const PADDING = 16;
	const BORDER = 2;
	const LINE = 18;
	const height = (element: Element) => Number.parseFloat((element as HTMLElement).style.height) || 0;
	const prototype = HTMLElement.prototype;
	Object.defineProperties(prototype, {
		scrollHeight: {
			configurable: true,
			get: function (this: Element) {
				return PADDING + LINE * ("value" in this ? String(this.value) : "").split("\n").length;
			},
		},
		offsetHeight: {
			configurable: true,
			get: function (this: Element) {
				return Math.max(height(this), PADDING + BORDER);
			},
		},
		clientHeight: {
			configurable: true,
			get: function (this: Element) {
				return Math.max(height(this) - BORDER, PADDING);
			},
		},
	});
	try {
		await render(<TextArea autoGrow label="First message" onChange={() => {}} value="" />);
		await act(async () =>
			root?.render(
				<TextArea autoGrow label="First message" onChange={() => {}} value={"Work on #12.\n\nTitle\nBody"} />,
			),
		);
		const textarea = document.body.querySelector("textarea") as unknown as HTMLElement;
		expect(textarea.style.height).toBe(`${PADDING + LINE * 4 + BORDER}px`);
	} finally {
		for (const key of ["scrollHeight", "offsetHeight", "clientHeight"]) Reflect.deleteProperty(prototype, key);
	}
});

it("makes a search field the combobox of the list it drives, naming the list and its highlighted row", async () => {
	await render(
		<I18nProvider>
			<SearchField
				label="Search commands"
				listbox={{ id: "list", activeId: "list-2" }}
				onValueChange={() => {}}
				value=""
			/>
			<SearchField label="Filter" onValueChange={() => {}} value="" />
		</I18nProvider>,
	);
	const [picker, filter] = Array.from(document.body.querySelectorAll("input"));
	expect(picker?.getAttribute("role")).toBe("combobox");
	expect(picker?.getAttribute("aria-controls")).toBe("list");
	expect(picker?.getAttribute("aria-activedescendant")).toBe("list-2");
	expect(picker?.getAttribute("aria-expanded")).toBe("true");
	expect(picker?.getAttribute("aria-autocomplete")).toBe("list");
	// A plain filter stays a search box.
	expect(filter?.getAttribute("role")).toBeNull();
	expect(filter?.getAttribute("type")).toBe("search");
});

it("keeps Clear disabled with its search field", async () => {
	let value = "42";
	await render(
		<I18nProvider>
			<SearchField
				disabled
				label="Filter"
				value={value}
				onValueChange={next => {
					value = next;
				}}
			/>
		</I18nProvider>,
	);
	const clear = document.querySelector("button")!;
	expect(clear.disabled).toBe(true);
	await act(async () => clear.click());
	expect(value).toBe("42");
});

it("replaces only the search icon while the query is busy", async () => {
	await render(
		<I18nProvider>
			<SearchField aria-busy label="Filter" value="42" onValueChange={() => {}} />
		</I18nProvider>,
	);
	expect(document.querySelector("[role=status]")).not.toBeNull();
	expect(document.querySelector(".lucide-search")).toBeNull();
	expect(document.querySelector("input")?.value).toBe("42");
	expect(document.querySelector("button")?.disabled).toBe(false);
});
