/**
 * The Run chip's Orchestration section edits the same role refs as Settings › Orchestration, effort and speed
 * included: a Worker/Review role on a model with several levels shows its effort beside its model and a pick saves the
 * family row with that `effort`; a role on a model with a faster tier shows a lightning toggle on the same line, and
 * a press saves the role with (or, pressed again, without) that tier.
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { RegisteredAccount } from "../../../../shared/accounts";
import { emptyOrchestrationConfig, type OrchestrationConfig } from "../../../../shared/orchestration";
import { I18nProvider } from "../../../lib/i18n";
import * as accountOps from "../../../stores/account-ops";
import { useAccountsStore } from "../../../stores/accounts";
import { registerOrchestrationOps, useOrchestrationStore } from "../../../stores/orchestration";
import ComposerOrchestrationSection from "./ComposerOrchestrationSection";

const { document, window, Event, HTMLElement, Node, Element } = parseHTML("<html><body></body></html>");
Reflect.set(HTMLElement.prototype, "scrollIntoView", () => {});
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Node,
	Element,
	IS_REACT_ACT_ENVIRONMENT: true,
});

// The saves' module, which the app loads on first use, is here from the start.
registerOrchestrationOps(accountOps);

let container: HTMLElement | null = null;
let root: Root | null = null;

afterEach(async () => {
	if (root) {
		await act(async () => root?.unmount());
		root = null;
	}
	container?.remove();
	container = null;
	document.body.innerHTML = "";
	Reflect.deleteProperty(window, "omp");
	useAccountsStore.getState().reset();
	useOrchestrationStore.getState().reset();
});

const agy = {
	id: "acct_agy",
	kind: "provider_cli",
	backend: { kind: "provider_cli", provider: "antigravity" },
	label: "Antigravity CLI",
	enabled: true,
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
	],
	status: { state: "ready" },
	createdAtMs: 1,
	updatedAtMs: 1,
	lastVerifiedAtMs: 1,
} as RegisteredAccount;

describe("ComposerOrchestrationSection", () => {
	it("reads a role's effort (a legacy effort-row id's level too) and saves a pick on the family row", async () => {
		let savedConfig: OrchestrationConfig = {
			...emptyOrchestrationConfig(),
			worker: { accountId: "acct_agy", modelId: "gemini-4-neon", subProvider: null, effort: "xhigh" },
			fastHelper: { accountId: "removed", modelId: "old" },
			review: { accountId: "acct_agy", modelId: "gemini-4-neon-high", subProvider: null },
			roleAlternates: { worker: [{ accountId: "api", modelId: "gemini-4-neon", subProvider: null }] },
		};
		const update = vi.fn(async ({ config }: { config: OrchestrationConfig }) => {
			savedConfig = config;
			return { ok: true, config, revision: update.mock.calls.length + 1 };
		});
		Reflect.set(window, "omp", {
			accounts: {
				list: vi.fn(async () => ({
					accounts: [
						agy,
						{ ...agy, id: "api", kind: "direct_api", backend: { kind: "direct_api", provider: "google" } },
					],
					revision: 1,
				})),
			},
			orchestration: { get: vi.fn(async () => ({ config: savedConfig, revision: 1 })), update },
		});
		container = document.createElement("div");
		document.body.appendChild(container);
		root = createRoot(container);
		const close = vi.fn();
		await act(async () => {
			root?.render(
				<I18nProvider>
					<ComposerOrchestrationSection onClose={close} />
				</I18nProvider>,
			);
		});
		await act(async () => {});
		expect(container.querySelectorAll('[data-orchestration-role="worker"] [data-role-model-row]')).toHaveLength(1);

		const effort = (label: string) =>
			document.querySelector(`[data-role-effort][aria-label="${label} · Thinking level"]`) as HTMLSelectElement;
		expect(effort("Worker").value).toBe("xhigh");
		expect(effort("Review").value).toBe("high");
		// One line per model: the model, its effort, × and the compact + share the row.
		const row = document.querySelector('[data-orchestration-role="worker"] [data-role-model-row="0"]')!;
		expect(row.querySelector('[data-role-model="Worker"]')).not.toBeNull();
		expect(row.querySelector("[data-role-effort]")).not.toBeNull();
		expect(row.querySelector("[data-role-model-remove]")).not.toBeNull();
		expect(row.querySelector('[data-role-model="Worker · Add model"]')).not.toBeNull();

		const review = effort("Review");
		// linkedom deselects the held option when another is selected.
		const picked = [...review.querySelectorAll("option")].find(option => option.value === "low");
		if (picked) picked.selected = true;
		await act(async () => {
			review.dispatchEvent(new Event("change", { bubbles: true }));
		});
		expect(update).toHaveBeenCalledTimes(1);
		expect(savedConfig.review).toEqual({
			accountId: "acct_agy",
			modelId: "gemini-4-neon",
			subProvider: null,
			effort: "low",
		});
		expect(savedConfig.worker?.effort).toBe("xhigh");
		expect(savedConfig.fastHelper).toBeNull();
		expect(savedConfig.roleAlternates?.worker?.[0].accountId).toBe("api");
		expect(useOrchestrationStore.getState().saveError).toBeNull();

		await act(async () => document.querySelector<HTMLButtonElement>('[data-role-model="Worker"]')!.click());
		const model = document.querySelector<HTMLButtonElement>("[data-model-option]")!;
		await act(async () => {
			model.dispatchEvent(new Event("pointerdown", { bubbles: true }));
			model.click();
		});
		expect(close).not.toHaveBeenCalled();
		expect(update).toHaveBeenCalledTimes(1);
	});
	it.each([false, true])("saves the Worker fast-mode toggle with a missing primary: %s", async stale => {
		const account = {
			...agy,
			cachedModels: [
				{ id: "gpt-6.3-astra", name: "GPT-6.3-Astra", provider: "openai", speedModes: ["fast"] },
				{ id: "gpt-mini", name: "GPT mini", provider: "openai" },
			],
		} as RegisteredAccount;
		let savedConfig: OrchestrationConfig = {
			...emptyOrchestrationConfig(),
			worker: { accountId: "acct_agy", modelId: "gpt-6.3-astra", subProvider: null },
			review: { accountId: "acct_agy", modelId: "gpt-mini", subProvider: null },
		};
		if (stale) {
			const removed = { accountId: "removed", modelId: "old" };
			savedConfig.roleAlternates = { worker: [savedConfig.worker!] };
			savedConfig.worker = removed;
			savedConfig.fallback.roleChains = { review: [removed] };
		}
		const update = vi.fn(async ({ config }: { config: OrchestrationConfig }) => {
			savedConfig = config;
			return { ok: true, config, revision: update.mock.calls.length + 1 };
		});
		Reflect.set(window, "omp", {
			accounts: { list: vi.fn(async () => ({ accounts: [account], revision: 1 })) },
			orchestration: { get: vi.fn(async () => ({ config: savedConfig, revision: 1 })), update },
		});
		container = document.createElement("div");
		document.body.appendChild(container);
		root = createRoot(container);
		await act(async () => {
			root?.render(
				<I18nProvider>
					<ComposerOrchestrationSection onClose={() => {}} />
				</I18nProvider>,
			);
		});
		await act(async () => {});

		const fast = () =>
			document.querySelector<HTMLButtonElement>(
				'[data-orchestration-role="worker"] [data-role-speed-option="fast"]',
			);
		expect(fast()?.getAttribute("aria-label")).toBe(
			stale ? "Worker · gpt-6.3-astra · Fast mode" : "Worker · Fast mode",
		);
		expect(fast()?.getAttribute("aria-pressed")).toBe("false");
		// On the model's own line, each control in its own column: model, effort, fast, ×, +.
		const row = fast()!.closest("[data-role-model-row]")!;
		expect([...row.children].map(child => child.getAttribute("data-role-cell"))).toEqual([
			"model",
			"effort",
			"speed",
			"remove",
			"add",
		]);
		expect(row.querySelector('[data-role-cell="model"] [data-role-model="Worker"]')).not.toBeNull();
		expect(row.querySelector('[data-role-cell="speed"] [data-role-speed-option="fast"]')).not.toBeNull();
		expect(row.querySelector('[data-role-cell="add"] [data-role-model="Worker · Add model"]')).not.toBeNull();
		// The selected model leads with its account's mark.
		expect(row.querySelector('[data-role-model="Worker"] [data-provider-mark]')).not.toBeNull();
		// A model with no effort or faster tier keeps neither cell: its model takes their room.
		const reviewRow = document.querySelector('[data-orchestration-role="review"] [data-role-model-row="0"]')!;
		expect([...reviewRow.children].map(child => child.getAttribute("data-role-cell"))).not.toContain("speed");
		// A model with no faster tier, and a role with no model, get none.
		expect(document.querySelector('[data-orchestration-role="review"] [data-role-speed-option]')).toBeNull();
		expect(document.querySelector('[data-orchestration-role="design"] [data-role-speed-option]')).toBeNull();

		await act(async () => fast()?.click());
		expect(savedConfig.worker).toEqual({
			accountId: "acct_agy",
			modelId: "gpt-6.3-astra",
			subProvider: null,
			speed: "fast",
		});
		expect(savedConfig.roleAlternates).toBeUndefined();
		expect(savedConfig.fallback.roleChains).toEqual({});
		expect(useOrchestrationStore.getState().saveError).toBeNull();
		expect(fast()?.getAttribute("aria-pressed")).toBe("true");
		await act(async () => fast()?.click());
		expect(savedConfig.worker).toEqual({ accountId: "acct_agy", modelId: "gpt-6.3-astra", subProvider: null });
		expect(fast()?.getAttribute("aria-pressed")).toBe("false");
		expect(update).toHaveBeenCalledTimes(2);
	});
});
