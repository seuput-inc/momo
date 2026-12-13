/**
 * The Run sheet's Orchestration section on a touch screen (#549): each role is a block of its own, its name
 * heading it with + at the trailing edge, and every model line holds exactly model, effort, speed and ×, so a
 * finger's 32 px icons never drop onto a second line. A role with no model is one line: its name and its choice.
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { RegisteredAccount } from "../../../../shared/accounts";
import { emptyOrchestrationConfig, type OrchestrationConfig } from "../../../../shared/orchestration";
import type * as ShellMode from "../../../hooks/use-shell-mode";
import { I18nProvider } from "../../../lib/i18n";
import * as accountOps from "../../../stores/account-ops";
import { useAccountsStore } from "../../../stores/accounts";
import { registerOrchestrationOps, useOrchestrationStore } from "../../../stores/orchestration";
import ComposerOrchestrationSection from "./ComposerOrchestrationSection";

vi.mock("../../../hooks/use-shell-mode", async importOriginal => ({
	...(await importOriginal<typeof ShellMode>()),
	useShellMode: () => "phone",
	useShellInput: () => "touch",
}));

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

const account = {
	id: "acct",
	kind: "provider_cli",
	backend: { kind: "provider_cli", provider: "codex" },
	label: "Codex CLI",
	enabled: true,
	identity: null,
	storage: { kind: "managed_cli_home", isolated: true },
	customBaseUrl: null,
	cachedModels: [
		{
			id: "gpt-6.3-astra",
			name: "GPT-6.3-Astra",
			provider: "openai",
			reasoningEfforts: ["low", "high"],
			speedModes: ["fast"],
		},
		{ id: "gpt-mini", name: "GPT mini", provider: "openai", reasoningEfforts: ["low", "high"] },
	],
	status: { state: "ready" },
	createdAtMs: 1,
	updatedAtMs: 1,
	lastVerifiedAtMs: 1,
} as RegisteredAccount;

const cells = (row: Element) => [...row.children].map(child => child.getAttribute("data-role-cell"));

describe("ComposerOrchestrationSection on touch", () => {
	it("stacks each role as a block whose model lines hold no +", async () => {
		const ref = (modelId: string) => ({ accountId: "acct", modelId, subProvider: null });
		let savedConfig: OrchestrationConfig = {
			...emptyOrchestrationConfig(),
			worker: ref("gpt-6.3-astra"),
			design: ref("gpt-6.3-astra"),
			roleAlternates: { design: [ref("gpt-mini")] },
		};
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

		const role = (name: string) => document.querySelector(`[data-orchestration-role="${name}"]`)!;
		for (const name of ["worker", "review", "fastHelper", "design", "image"])
			expect(role(name).hasAttribute("data-role-stacked"), `${name} is a stacked block`).toBe(true);

		// A role with a model: its name and + head the block, then one line per model.
		const worker = role("worker");
		expect(worker.querySelector("[data-role-head]")?.textContent).toContain("Worker");
		expect(
			worker.querySelector('[data-role-head] [data-role-cell="add"] [data-role-model="Worker · Add model"]'),
		).not.toBeNull();
		expect(cells(worker.querySelector('[data-role-model-row="0"]')!)).toEqual(["model", "effort", "speed", "remove"]);

		// Two models: ONE + (in the head), and the line without a faster tier keeps no speed cell.
		const design = role("design");
		expect(design.querySelectorAll("[data-role-model-row]")).toHaveLength(2);
		expect(design.querySelectorAll('[data-role-cell="add"]')).toHaveLength(1);
		expect(cells(design.querySelector('[data-role-model-row="0"]')!)).toEqual(["model", "effort", "speed", "remove"]);
		expect(cells(design.querySelector('[data-role-model-row="1"]')!)).toEqual(["model", "effort", "remove"]);

		// A role with no model is one line: its name, then its one choice; no head, no +.
		const review = role("review");
		expect(review.querySelector("[data-role-head]")).toBeNull();
		expect(review.querySelector('[data-role-cell="add"]')).toBeNull();
		const line = review.querySelector('[data-role-model-row="0"]')!;
		expect(line.firstElementChild?.textContent).toBe("Review");
		expect(line.querySelector('[data-role-cell="model"] [data-role-model="Review"]')).not.toBeNull();

		// × still removes that model.
		await act(async () =>
			design.querySelector<HTMLButtonElement>('[data-role-model-row="1"] [data-role-model-remove]')?.click(),
		);
		expect(savedConfig.design).toEqual(ref("gpt-6.3-astra"));
		expect(savedConfig.roleAlternates?.design).toBeUndefined();
	});
});
