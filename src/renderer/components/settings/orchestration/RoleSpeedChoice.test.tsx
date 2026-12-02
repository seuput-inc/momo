/**
 * A role's speed row: shown only for a model whose account reports faster tiers (`speedModes`, from Rust), a pick
 * saves the role with that tier, and Standard saves it without one.
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { RegisteredAccount } from "../../../../shared/accounts";
import { I18nProvider, loadLocale, setLanguageOverride } from "../../../lib/i18n";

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
const { RoleSpeedChoice, roleSpeedOptions } = await import("./RoleSpeedChoice");

const account: RegisteredAccount = {
	id: "acc_codex",
	kind: "provider_cli",
	backend: { kind: "provider_cli", provider: "codex" },
	label: "Codex",
	enabled: true,
	identity: null,
	storage: { kind: "managed_cli_home", isolated: true },
	customBaseUrl: null,
	cachedModels: [
		{ id: "gpt-5.5", name: "GPT-5.5", provider: "openai", speedModes: ["fast", "ultrafast"] },
		{ id: "gpt-5.4-mini", name: "GPT-5.4 mini", provider: "openai" },
	],
} as unknown as RegisteredAccount;

let root: Root | undefined;
let host: HTMLElement | undefined;

async function mount(node: React.ReactNode): Promise<HTMLElement> {
	host = document.createElement("div") as unknown as HTMLElement;
	document.body.appendChild(host as never);
	root = createRoot(host as unknown as Element);
	await act(async () => root?.render(<I18nProvider>{node}</I18nProvider>));
	return host;
}

afterEach(async () => {
	await act(async () => root?.unmount());
	host?.remove();
	setLanguageOverride(null);
});

describe("RoleSpeedChoice", () => {
	it("offers tiers only for a model that reports them", () => {
		expect(roleSpeedOptions([account], { accountId: "acc_codex", modelId: "gpt-5.5" })).toEqual([
			"standard",
			"fast",
			"ultrafast",
		]);
		expect(roleSpeedOptions([account], { accountId: "acc_codex", modelId: "gpt-5.4-mini" })).toEqual([]);
		expect(roleSpeedOptions([account], null)).toEqual([]);
	});

	it("renders nothing for a model without a faster tier", async () => {
		const onChange = vi.fn();
		const node = await mount(
			<RoleSpeedChoice
				accounts={[account]}
				label="Worker"
				onChange={onChange}
				value={{ accountId: "acc_codex", modelId: "gpt-5.4-mini" }}
			/>,
		);
		expect(node.querySelector("[data-role-speed-option]")).toBeNull();
	});

	it.each(["en", "ko"] as const)("saves the picked tier with the role in %s", async lang => {
		await loadLocale(lang);
		setLanguageOverride(lang);
		const onChange = vi.fn();
		const node = await mount(
			<RoleSpeedChoice
				accounts={[account]}
				label="Worker"
				onChange={onChange}
				value={{ accountId: "acc_codex", modelId: "gpt-5.5", speed: "fast" }}
			/>,
		);
		const options = Array.from(node.querySelectorAll("[data-role-speed-option]"));
		expect(options.map(option => option.textContent?.trim())).toEqual(
			{ en: ["Standard", "Fast", "Ultrafast"], ko: ["표준", "빠름", "초고속"] }[lang],
		);
		expect(options[1]?.getAttribute("aria-checked")).toBe("true");

		await act(async () => (node.querySelector('[data-role-speed-option="ultrafast"]') as HTMLElement).click());
		expect(onChange).toHaveBeenLastCalledWith({ accountId: "acc_codex", modelId: "gpt-5.5", speed: "ultrafast" });
		await act(async () => (node.querySelector('[data-role-speed-option="standard"]') as HTMLElement).click());
		expect(onChange).toHaveBeenLastCalledWith({ accountId: "acc_codex", modelId: "gpt-5.5" });
	});
});
