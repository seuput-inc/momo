/**
 * The role and fallback model select lists an Antigravity model once (Rust collapses its effort rows into the family),
 * and a role saved on an effort row before that (`gemini-4-neon-high`) shows as its family instead of an empty select.
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { accountModelKey, type RegisteredAccount } from "../../../../shared/accounts";
import { I18nProvider } from "../../../lib/i18n";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Reflect.set(HTMLElement.prototype, "scrollIntoView", () => {});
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
const { AccountModelSelect } = await import("./AccountModelSelect");

const agy = {
	id: "acct_agy",
	kind: "provider_cli",
	backend: { kind: "provider_cli", provider: "antigravity" },
	label: "Antigravity CLI",
	enabled: true,
	status: { state: "ready" },
	identity: null,
	storage: { kind: "managed_cli_home", isolated: true },
	customBaseUrl: null,
	cachedModels: [
		{
			id: "gemini-4-neon",
			name: "Gemini 4 Neon",
			provider: "google",
			reasoningEfforts: ["low", "medium", "high", "xhigh"],
		},
		{
			id: "gemini-4-carbon",
			name: "Gemini 4 Carbon",
			provider: "google",
			reasoningEfforts: ["low", "medium", "high"],
		},
	],
} as unknown as RegisteredAccount;

let root: Root | undefined;
let host: HTMLElement | undefined;

afterEach(async () => {
	await act(async () => root?.unmount());
	host?.remove();
});

describe("AccountModelSelect", () => {
	it("filters the catalog only when the role picker opens", async () => {
		host = document.createElement("div");
		document.body.appendChild(host);
		root = createRoot(host);
		const exclusions = new Set([accountModelKey(agy, agy.cachedModels[0])]);
		const checked = vi.spyOn(exclusions, "has");
		await act(async () =>
			root?.render(
				<I18nProvider>
					<AccountModelSelect
						accounts={[agy]}
						ariaLabel="Worker"
						excludeKeys={exclusions}
						onChange={vi.fn()}
						placeholder="Choose"
						value={null}
					/>
				</I18nProvider>,
			),
		);
		expect(checked).not.toHaveBeenCalled();
		await act(async () => host?.querySelector<HTMLButtonElement>("[data-role-model]")?.click());
		expect(
			[...document.querySelectorAll("[data-model-option]")].map(row => row.getAttribute("data-model-id")),
		).toEqual(["gemini-4-carbon"]);
	});

	it("shows a role saved on an Antigravity effort row as its family's option", async () => {
		host = document.createElement("div") as unknown as HTMLElement;
		document.body.appendChild(host as never);
		root = createRoot(host as unknown as Element);
		const onChange = vi.fn();
		await act(async () =>
			root?.render(
				<I18nProvider>
					<AccountModelSelect
						accounts={[
							{ ...agy, identity: { email: "first@example.test" } },
							{ ...agy, id: "second", identity: { email: "second@example.test" } },
							{
								...agy,
								id: "api",
								kind: "direct_api",
								backend: { kind: "direct_api", provider: "google" },
								storage: { kind: "encrypted_secret" },
								cachedModels: [agy.cachedModels[0]],
							},
							{ ...agy, id: "single", backend: { kind: "provider_cli", provider: "codex" } },
						]}
						ariaLabel="Worker"
						inheritLabel="Inherit"
						onChange={onChange}
						placeholder="Choose"
						value={{ accountId: "acct_agy", modelId: "gemini-4-neon-high", subProvider: null }}
					/>
				</I18nProvider>,
			),
		);
		const trigger = host.querySelector<HTMLButtonElement>("[data-role-model]")!;
		expect(trigger.textContent).toContain("Gemini 4 Neon");
		expect(trigger.querySelector('[data-provider-mark="antigravity"]')).not.toBeNull();
		await act(async () => trigger.click());
		expect([...document.querySelectorAll("[data-model-provider-tab]")].map(tab => tab.textContent)).toEqual([
			"Google",
			"OpenAI",
		]);
		const rows = [...document.querySelectorAll("[data-model-option]")];
		expect(
			rows.map(row => [row.getAttribute("data-model-id"), row.querySelector("[data-model-route]")?.textContent]),
		).toEqual([
			["gemini-4-neon", "Antigravity+2"],
			["gemini-4-carbon", "Antigravity+1"],
		]);
		expect(onChange).not.toHaveBeenCalled();
		expect(document.querySelector("[data-model-picker-account]")).toBeNull();
		await act(async () => document.querySelector<HTMLButtonElement>('[data-model-id="gemini-4-carbon"]')!.click());
		expect(onChange).toHaveBeenCalledWith({
			accountId: "acct_agy",
			modelId: "gemini-4-carbon",
			subProvider: null,
			effort: "auto",
		});
	});
});
