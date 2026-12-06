/**
 * The composer's Orchestration popover edits the same role refs as Settings › Orchestration, effort included: a
 * Worker/Review role on a model with several levels shows its effort beside its model and a pick saves the family row
 * with that `effort`.
 */

import { parseHTML } from "linkedom";
import { act, createRef } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { RegisteredAccount } from "../../../../shared/accounts";
import { emptyOrchestrationConfig, type OrchestrationConfig } from "../../../../shared/orchestration";
import { I18nProvider } from "../../../lib/i18n";
import * as accountOps from "../../../stores/account-ops";
import { useAccountsStore } from "../../../stores/accounts";
import { registerOrchestrationOps, useOrchestrationStore } from "../../../stores/orchestration";
import ComposerOrchestrationPopover from "./ComposerOrchestrationPopover";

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

describe("ComposerOrchestrationPopover", () => {
	it("reads a role's effort (a legacy effort-row id's level too) and saves a pick on the family row", async () => {
		let savedConfig: OrchestrationConfig = {
			...emptyOrchestrationConfig(),
			worker: { accountId: "acct_agy", modelId: "gemini-4-neon", subProvider: null, effort: "xhigh" },
			review: { accountId: "acct_agy", modelId: "gemini-4-neon-high", subProvider: null },
		};
		const update = vi.fn(async ({ config }: { config: OrchestrationConfig }) => {
			savedConfig = config;
			return { ok: true, config, revision: update.mock.calls.length + 1 };
		});
		Reflect.set(window, "omp", {
			accounts: { list: vi.fn(async () => ({ accounts: [agy], revision: 1 })) },
			orchestration: { get: vi.fn(async () => ({ config: savedConfig, revision: 1 })), update },
		});
		container = document.createElement("div");
		document.body.appendChild(container);
		root = createRoot(container);
		const close = vi.fn();
		const anchorRef = createRef<HTMLButtonElement>();
		await act(async () => {
			root?.render(
				<I18nProvider>
					<button ref={anchorRef} type="button" />
					<ComposerOrchestrationPopover anchorRef={anchorRef} onClose={close} />
				</I18nProvider>,
			);
		});
		await act(async () => {});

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

		await act(async () => document.querySelector<HTMLButtonElement>('[data-role-model="Worker"]')!.click());
		const model = document.querySelector<HTMLButtonElement>("[data-model-option]")!;
		await act(async () => {
			model.dispatchEvent(new Event("pointerdown", { bubbles: true }));
			model.click();
		});
		expect(close).not.toHaveBeenCalled();
		expect(update).toHaveBeenCalledTimes(1);
	});
});
