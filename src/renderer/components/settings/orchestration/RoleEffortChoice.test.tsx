/**
 * A role's effort select: Auto plus the levels its model reports, shown only for a model with a choice. A role saved on an Antigravity effort row (`gemini-4-neon-high`) shows that level, and every pick
 * saves the family row with the chosen `effort` (including Auto), so the legacy suffix never implies a level again.
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { RegisteredAccount } from "../../../../shared/accounts";
import { I18nProvider } from "../../../lib/i18n";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Element,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
});
Object.assign(window as unknown as Record<string, unknown>, {
	omp: { prefs: { get: vi.fn(async () => undefined), set: vi.fn(async () => {}) } },
});

const { createRoot } = await import("react-dom/client");
const { roleEffortOptions } = await import("../../../lib/role-effort");
const { RoleEffortChoice } = await import("./RoleEffortChoice");

const agy = {
	id: "acct_agy",
	kind: "provider_cli",
	backend: { kind: "provider_cli", provider: "antigravity" },
	label: "Antigravity CLI",
	enabled: true,
	cachedModels: [
		{
			id: "gemini-4-neon",
			name: "Gemini 4 Neon",
			provider: "google",
			reasoningEfforts: ["low", "medium", "high", "xhigh"],
		},
		{ id: "gemini-4-flash", name: "Gemini 4 Flash", provider: "google", reasoningEfforts: ["low"] },
	],
} as unknown as RegisteredAccount;
const omp = {
	id: "acct_omp",
	kind: "omp",
	backend: { kind: "omp" },
	label: "OMP",
	enabled: true,
	cachedModels: [
		{ id: "claude-opus-5", name: "Claude Opus 5", provider: "anthropic", reasoningEfforts: ["low", "high"] },
	],
} as unknown as RegisteredAccount;

let root: Root | undefined;
let host: HTMLElement | undefined;

afterEach(async () => {
	await act(async () => root?.unmount());
	host?.remove();
});

async function mount(node: React.ReactNode): Promise<HTMLElement> {
	host = document.createElement("div") as unknown as HTMLElement;
	document.body.appendChild(host as never);
	root = createRoot(host as unknown as Element);
	await act(async () => root?.render(<I18nProvider>{node}</I18nProvider>));
	return host;
}

async function pick(select: HTMLSelectElement, value: string): Promise<void> {
	await act(async () => {
		// linkedom has no select.value setter; selecting the option is what a user's pick amounts to.
		// linkedom deselects the held option when another is selected.
		const picked = [...select.querySelectorAll("option")].find(option => option.value === value);
		if (picked) picked.selected = true;
		select.dispatchEvent(new Event("change", { bubbles: true }));
	});
}

describe("RoleEffortChoice", () => {
	it("offers the composer ladder for native and OMP models, including a fixed level", () => {
		expect(roleEffortOptions([agy], { accountId: "acct_agy", modelId: "gemini-4-neon" })).toEqual([
			"auto",
			"low",
			"medium",
			"high",
			"xhigh",
		]);
		expect(roleEffortOptions([agy], { accountId: "acct_agy", modelId: "gemini-4-flash" })).toEqual(["low"]);
		expect(roleEffortOptions([omp], { accountId: "acct_omp", modelId: "claude-opus-5" })).toEqual([
			"auto",
			"low",
			"high",
		]);
		const fixedOmp = { ...omp, cachedModels: [{ ...omp.cachedModels[0], reasoningEfforts: ["high"] }] };
		expect(roleEffortOptions([fixedOmp], { accountId: omp.id, modelId: fixedOmp.cachedModels[0].id })).toEqual([
			"high",
		]);
		expect(roleEffortOptions([agy], null)).toEqual([]);
	});

	it("uses the selected sub-provider's reported ladder even when the host knows a newer level", () => {
		const model = omp.cachedModels[0];
		const account = {
			...omp,
			cachedModels: [
				{ ...model, subProvider: "first", reasoningEfforts: ["off", "low"] },
				{ ...model, subProvider: "second", reasoningEfforts: ["new-level", "max", "xhigh", "max"] },
			],
		};
		const options = (subProvider: string) =>
			roleEffortOptions([account], { accountId: account.id, modelId: model.id, subProvider });
		expect(options("first")).toEqual(["low"]);
		expect(options("second")).toEqual(["auto", "xhigh", "max", "new-level"]);
		expect(options("missing")).toEqual([]);
	});

	it("reads a role's effort, or the level a legacy effort-row id named, and Auto when it has none", async () => {
		const read = async (value: { modelId: string; effort?: string }) => {
			const node = await mount(
				<RoleEffortChoice
					accounts={[agy]}
					label="Worker"
					onChange={vi.fn()}
					value={{ accountId: "acct_agy", ...value }}
				/>,
			);
			const select = node.querySelector("[data-role-effort]") as HTMLSelectElement;
			const result = { attr: select.getAttribute("data-role-effort"), value: select.value };
			await act(async () => root?.unmount());
			return result;
		};
		expect(await read({ modelId: "gemini-4-neon", effort: "xhigh" })).toEqual({ attr: "xhigh", value: "xhigh" });
		expect(await read({ modelId: "gemini-4-neon-high" })).toEqual({ attr: "high", value: "high" });
		expect(await read({ modelId: "gemini-4-neon" })).toEqual({ attr: "auto", value: "auto" });
	});

	it("saves the family row with the picked effort, and stores Auto explicitly", async () => {
		const onChange = vi.fn();
		const node = await mount(
			<RoleEffortChoice
				accounts={[agy]}
				label="Review"
				onChange={onChange}
				value={{ accountId: "acct_agy", modelId: "gemini-4-neon-high", subProvider: null, speed: "standard" }}
			/>,
		);
		const select = node.querySelector("[data-role-effort]") as HTMLSelectElement;
		expect(select.getAttribute("aria-label")).toBe("Review · Thinking level");
		expect([...select.querySelectorAll("option")].map(option => option.textContent)).toEqual([
			"Auto",
			"Low",
			"Medium",
			"High",
			"XHigh",
		]);
		await pick(select, "xhigh");
		expect(onChange).toHaveBeenLastCalledWith({
			accountId: "acct_agy",
			modelId: "gemini-4-neon",
			subProvider: null,
			speed: "standard",
			effort: "xhigh",
		});
		await pick(select, "auto");
		expect(onChange).toHaveBeenLastCalledWith({
			accountId: "acct_agy",
			modelId: "gemini-4-neon",
			subProvider: null,
			speed: "standard",
			effort: "auto",
		});
	});
});
