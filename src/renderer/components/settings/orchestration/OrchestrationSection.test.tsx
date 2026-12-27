import { parseHTML } from "linkedom";
import { act, Profiler } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { RegisteredAccount } from "../../../../shared/accounts";
import {
	emptyOrchestrationConfig,
	type OrchestrationConfig,
	type OrchestrationUpdateResponse,
} from "../../../../shared/orchestration";
import { resetShellModeForTests } from "../../../hooks/use-shell-mode";
import { I18nProvider } from "../../../lib/i18n";
import { useAccountsStore } from "../../../stores/accounts";
import { useOrchestrationStore } from "../../../stores/orchestration";
import { setFocusedSessionRuntime } from "../../../stores/session-runtime-context";
import { useTabsStore } from "../../../stores/tabs";
import { useToastStore } from "../../../stores/toast";
import { measureFirstCommit } from "../../../test-support/interaction-latency";
import ComposerOrchestrationSection from "../../layout/composer/ComposerOrchestrationSection";
import { type SettingsData, SettingsDataProvider } from "../settings-data";
import { SettingsNavigationProvider } from "../settings-navigation";
import { ASSIGNABLE_ROLES } from "./OrchestrationRolesCard";
import { OrchestrationSection } from "./OrchestrationSection";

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

let container: HTMLElement | null = null;
let root: Root | null = null;
const initialTabs = useTabsStore.getState();

afterEach(async () => {
	if (root) {
		await act(async () => root?.unmount());
		root = null;
	}
	container?.remove();
	container = null;
	document.body.innerHTML = "";
	Reflect.deleteProperty(window, "omp");
	Reflect.deleteProperty(window, "location");
	resetShellModeForTests();
	setFocusedSessionRuntime(null);
	useTabsStore.setState(initialTabs);
	useToastStore.setState({ toasts: [] });
	useAccountsStore.getState().reset();
	useOrchestrationStore.getState().reset();
});

function mount(node: React.ReactNode, onNavigate = vi.fn()) {
	container = document.createElement("div");
	document.body.appendChild(container);
	root = createRoot(container);
	return act(async () => {
		root?.render(
			<I18nProvider>
				<SettingsNavigationProvider value={onNavigate}>{node}</SettingsNavigationProvider>
			</I18nProvider>,
		);
	});
}

const SAMPLE_ACCOUNTS: RegisteredAccount[] = [
	{
		id: "acct_claude",
		kind: "provider_cli",
		backend: { kind: "provider_cli", provider: "claude_code" },
		label: "Claude Personal",
		enabled: true,
		identity: null,
		storage: { kind: "managed_cli_home", isolated: true },
		customBaseUrl: null,
		cachedModels: [{ id: "claude-sonnet-4-6", name: "Claude Sonnet 4.6", provider: "anthropic" }],
		status: { state: "ready" },
		createdAtMs: 1,
		updatedAtMs: 1,
		lastVerifiedAtMs: 1,
	},
	{
		id: "acct_codex",
		kind: "provider_cli",
		backend: { kind: "provider_cli", provider: "codex" },
		label: "Codex CLI",
		enabled: true,
		identity: null,
		storage: { kind: "managed_cli_home", isolated: true },
		customBaseUrl: null,
		cachedModels: [{ id: "gpt-5.4", name: "GPT-5.4", provider: "openai" }],
		status: { state: "ready" },
		createdAtMs: 2,
		updatedAtMs: 2,
		lastVerifiedAtMs: 2,
	},
];

describe("OrchestrationSection", () => {
	it.runIf(process.env.MOMO_INTERACTION_PERF === "1").each(["Run", "Settings"])(
		"measures cached %s orchestration mount",
		async view => {
			const account = {
				...SAMPLE_ACCOUNTS[1],
				cachedModels: Array.from({ length: 1000 }, (_, i) => ({
					id: `gpt-${i}`,
					name: `GPT ${i}`,
					provider: "openai",
				})),
			};
			const config = emptyOrchestrationConfig();
			const models = account.cachedModels.slice(0, 3).map(model => ({ accountId: account.id, modelId: model.id }));
			config.roleAlternates = {};
			const pools = [...ASSIGNABLE_ROLES, "curator"] as const;
			const rowCount = (view === "Settings" ? pools.length : ASSIGNABLE_ROLES.length) * 3;
			for (const role of pools) {
				config[role] = models[0];
				config.roleAlternates[role] = models.slice(1);
			}
			const snapshot = { accounts: [account], revision: 1 };
			const roles = { config, revision: 1 };
			let refresh: PromiseWithResolvers<void>;
			Reflect.set(window, "omp", {
				accounts: { list: () => refresh.promise.then(() => snapshot) },
				orchestration: { get: () => refresh.promise.then(() => roles) },
			});
			useAccountsStore.getState().applySnapshot(snapshot);
			useOrchestrationStore.getState().applySnapshot(roles);
			const section =
				view === "Settings" ? <OrchestrationSection /> : <ComposerOrchestrationSection onClose={() => {}} />;
			const timings = measureFirstCommit();
			for (let i = -5; i < 100; i++) {
				refresh = Promise.withResolvers();
				if (i >= 0) timings.start();
				await mount(
					<Profiler id={view} onRender={timings.onRender}>
						{section}
					</Profiler>,
				);
				if (i >= 0) timings.stop();
				expect(container?.querySelectorAll("[data-role-model-row]")).toHaveLength(rowCount);
				await act(async () => {
					root?.unmount();
					refresh.resolve();
				});
				root = null;
				container?.remove();
			}
			timings.report(`${view} orchestration, ${rowCount} role rows, 1000 models`);
		},
		60_000,
	);

	it("offers OMP setup and roles only for the paired computer running the focused tab", async () => {
		const account: RegisteredAccount = {
			...SAMPLE_ACCOUNTS[0],
			id: "host-omp",
			kind: "omp",
			backend: { kind: "omp" },
			storage: { kind: "omp_profile", isolated: false },
		};
		const target = {
			accounts: { list: async () => ({ accounts: [account], revision: 1 }) },
			orchestration: { get: async () => ({ config: emptyOrchestrationConfig(), revision: 1 }) },
		};
		Reflect.set(window, "omp", {
			accounts: target.accounts,
			accountTarget: () => target,
			events: { onConfigUpdate: vi.fn() },
		});
		setFocusedSessionRuntime("focused");
		const focus = (device: string) =>
			useTabsStore.setState({
				tabs: [
					{
						id: "focused",
						device,
						accountId: account.id,
						kind: "agent",
						status: "ready",
						cwd: "/",
						unreadDone: false,
					},
				],
				activeTabId: "focused",
			});
		focus("other");
		await mount(
			<SettingsDataProvider value={{ schema: null, values: {}, sidecarReady: false } as unknown as SettingsData}>
				<OrchestrationSection device="studio" />
			</SettingsDataProvider>,
		);
		const advanced = () => container?.querySelector("[data-settings-advanced]");
		expect(advanced()).toBeNull();
		await act(async () => focus("studio"));
		expect(advanced()?.querySelector("[data-model-setup-open]")).toBeTruthy();
		expect(advanced()?.querySelector("#settings-models-roles")).toBeTruthy();
		// Model comparison reads the focused tab's omp, so the host's page has it as this computer's does.
		expect(advanced()?.querySelector("#settings-orchestration-compare")).toBeTruthy();
	});

	it.each(["local", "paired", "phone"])("shows saved roles before a live catalog refresh on %s", async view => {
		const device = view === "paired" ? "windows" : undefined;
		if (view === "phone") {
			Reflect.set(window, "location", { search: "?shell=phone&input=touch" });
			resetShellModeForTests();
		}
		const config = emptyOrchestrationConfig();
		config.worker = { accountId: "old_codex", modelId: "codex-cli/gpt-6.3-astra" };
		config.review = { accountId: "acct_claude", modelId: "claude-fable-5-2", subProvider: "claude-code" };
		const accounts: RegisteredAccount[] = [
			{ ...SAMPLE_ACCOUNTS[1], modelsSource: "fallback", cachedModels: [] },
			{
				...SAMPLE_ACCOUNTS[0],
				cachedModels: [
					{
						id: "claude-fable-5-2",
						name: "claude-fable-5-2",
						provider: "anthropic",
						reasoningEfforts: [],
						speedModes: [],
					},
				],
			},
		];
		const update = vi.fn(async ({ config }: { config: OrchestrationConfig }) => ({ ok: true, config, revision: 2 }));
		// The role's account is missing from the initial cache but still registered on the host.
		const list = vi
			.fn(async () => ({ accounts: [...accounts, { ...accounts[0], id: "old_codex" }], revision: 2 }))
			.mockResolvedValueOnce({ accounts, revision: 1 });
		const target = {
			accounts: { list },
			orchestration: { get: async () => ({ config, revision: 1 }), update },
		};
		Reflect.set(window, "omp", device ? { accounts: target.accounts, accountTarget: () => target } : target);
		await mount(<OrchestrationSection device={device} />);
		for (const [role, name] of [
			["worker", "GPT-6.3-Astra"],
			["review", "Fable 5.2"],
		]) {
			const row = container?.querySelector(`[data-orchestration-role="${role}"]`);
			expect(row?.querySelector("[data-role-model-name]")?.textContent).toBe(name);
			expect(row?.querySelector("select")?.value).toBe("auto");
			expect(
				[...row!.querySelectorAll("[data-role-speed-option]")].map(button => [
					button.getAttribute("data-role-speed-option"),
					button.getAttribute("aria-pressed"),
				]),
			).toEqual([["fast", "false"]]);
		}
		expect(update).not.toHaveBeenCalled();
		expect(accounts[0].cachedModels).toEqual([]);
		await act(async () => container?.querySelector<HTMLButtonElement>('[data-role-speed-option="fast"]')?.click());
		expect(update.mock.calls[0][0].config.worker).toEqual({ ...config.worker, speed: "fast" });
	});

	it.each(["local", "paired", "phone"])("prunes only missing accounts from an older %s host on save", async view => {
		const device = view === "paired" ? "windows" : undefined;
		if (view === "phone") {
			Reflect.set(window, "location", { search: "?shell=phone&input=touch" });
			resetShellModeForTests();
		}
		const config = emptyOrchestrationConfig();
		const removed = { accountId: "acct_claude", modelId: "claude-sonnet-4-6" };
		const valid = { accountId: "acct_codex", modelId: "gpt-5.4" };
		config.worker = removed;
		config.roleAlternates = { worker: [removed, valid], review: [removed] };
		config.fastHelper = removed;
		config.image = removed;
		config.curator = removed;
		config.fallback.enabled = true;
		config.fallback.defaultChain = [removed, valid];
		config.fallback.roleChains = { custom: [valid, removed] };
		const update = vi.fn(async ({ config }: { config: OrchestrationConfig }) => ({ ok: true, config, revision: 2 }));
		const target = {
			accounts: { list: async () => ({ accounts: [SAMPLE_ACCOUNTS[1]], revision: 1 }) },
			orchestration: { get: async () => ({ config, revision: 1 }), update },
		};
		const local = { list: vi.fn(async () => ({ accounts: SAMPLE_ACCOUNTS, revision: 1 })) };
		Reflect.set(window, "omp", device ? { accounts: local, accountTarget: () => target } : target);
		await mount(<OrchestrationSection device={device} />);
		await act(async () =>
			container?.querySelector<HTMLButtonElement>('[data-fallback-trigger="overloaded"]')?.click(),
		);
		expect(update).toHaveBeenCalledTimes(1);
		const saved = update.mock.calls[0][0].config;
		expect(saved.worker).toEqual(valid);
		expect(saved.roleAlternates).toBeUndefined();
		expect(saved.fastHelper).toBeNull();
		expect(saved.image).toBeNull();
		expect(saved.curator).toBeNull();
		expect(saved.fallback.defaultChain).toEqual([valid]);
		expect(saved.fallback.roleChains).toEqual({ custom: [valid] });
		expect(saved.fallback.triggers).toEqual(["rate_limit", "quota_exhausted"]);
		expect(config.worker).toEqual(removed);
		expect(local.list).not.toHaveBeenCalled();
	});

	it("fills individual gaps from enabled matching providers and defers to a refreshed role model", async () => {
		const config = emptyOrchestrationConfig();
		config.worker = { accountId: "removed", modelId: "new-model", subProvider: "codex-cli", effort: "high" };
		config.review = { accountId: "acct_codex", modelId: "gpt-6.3-astra" };
		config.design = { accountId: "peer", modelId: "gpt-6.3-astra" };
		const live = {
			id: "new-model",
			provider: "openai-codex",
			name: "New Model",
			reasoningEfforts: ["low", "high"],
		};
		const accounts: RegisteredAccount[] = [
			{
				...SAMPLE_ACCOUNTS[0],
				cachedModels: [{ ...live, name: "Other vendor", provider: "anthropic", speedModes: [] }],
			},
			{
				...SAMPLE_ACCOUNTS[1],
				id: "off",
				enabled: false,
				cachedModels: [{ ...live, name: "Inactive", speedModes: [] }],
			},
			{
				...SAMPLE_ACCOUNTS[1],
				cachedModels: [
					{ ...live, speedModes: ["fast"] },
					{
						id: "gpt-6.3-astra",
						name: "",
						provider: "openai",
						reasoningEfforts: ["medium"],
						speedModes: ["ultrafast"],
					},
				],
			},
			{
				...SAMPLE_ACCOUNTS[1],
				id: "peer",
				cachedModels: [
					{
						id: "gpt-6.3-astra",
						name: "Updated Astra",
						serviceTiers: ["flex"],
						provider: "openai-codex",
						reasoningEfforts: ["low", "high"],
					},
				],
			},
		];
		Reflect.set(window, "omp", {
			accounts: { list: async () => ({ accounts, revision: 1 }) },
			orchestration: { get: async () => ({ config, revision: 1 }) },
		});
		await mount(<OrchestrationSection />);
		const worker = container?.querySelector('[data-orchestration-role="worker"]');
		expect(worker?.querySelector("[data-role-model-name]")?.textContent).toBe("New Model");
		expect(worker?.querySelector("select")?.value).toBe("high");
		expect(worker?.querySelector('[data-role-speed-option="fast"]')).toBeTruthy();
		const review = container?.querySelector('[data-orchestration-role="review"]');
		expect(review?.querySelector("[data-role-model-name]")?.textContent).toBe("Updated Astra");
		expect(review?.querySelector("select")?.value).toBe("medium");
		expect(review?.querySelector('[data-role-speed-option="ultrafast"]')).toBeTruthy();
		expect(review?.querySelector('[data-role-speed-option="fast"]')).toBeNull();
		expect(container?.querySelector('[data-orchestration-role="design"] [data-role-speed-option]')).toBeNull();
	});

	it("R13: a mounted save answered by a retired Core leaves the current save active, with no toast", async () => {
		const config = emptyOrchestrationConfig();
		config.fallback.enabled = true;
		const pending: Array<(res: OrchestrationUpdateResponse) => void> = [];
		Reflect.set(window, "omp", {
			accounts: { list: async () => ({ accounts: SAMPLE_ACCOUNTS, revision: 1 }) },
			orchestration: {
				get: async () => ({ config, revision: 1, coreInstanceId: "old" }),
				update: () => new Promise<OrchestrationUpdateResponse>(resolve => pending.push(resolve)),
			},
		});
		await mount(<OrchestrationSection />);
		const button = container?.querySelector<HTMLButtonElement>('[data-fallback-trigger="overloaded"]');
		await act(async () => button?.click());
		expect(pending).toHaveLength(1);
		await act(async () => {
			useOrchestrationStore.getState().applySnapshot({ config, revision: 0, coreInstanceId: "new" });
			void useOrchestrationStore.getState().save(config);
		});
		expect(pending).toHaveLength(2);
		await act(async () =>
			pending[0]?.({ ok: false, error: "revision_conflict", config, revision: 9, coreInstanceId: "old" }),
		);
		expect(useOrchestrationStore.getState().saving).toBe(true);
		expect(useToastStore.getState().toasts).toHaveLength(0);
		await act(async () => pending[1]?.({ ok: true, config, revision: 1, coreInstanceId: "new" }));
	});
	it.each(["local", "paired", "phone"])("keeps roles editable after a refused save on %s", async view => {
		const device = view === "paired" ? "studio" : undefined;
		if (view === "phone") {
			Reflect.set(window, "location", { search: "?shell=phone&input=touch" });
			resetShellModeForTests();
		}
		const config = emptyOrchestrationConfig();
		config.worker = { accountId: "acct_codex", modelId: "gpt-5.4", effort: "auto" };
		config.fallback.enabled = true;
		config.fallback.defaultChain = [{ ...config.worker, modelId: "retired" }];
		const codex = SAMPLE_ACCOUNTS[1];
		const accounts = [
			{ ...codex, cachedModels: [{ ...codex.cachedModels[0], reasoningEfforts: ["off", "max", "max"] }] },
		];
		const update = vi
			.fn(
				async ({ config }: { config: OrchestrationConfig }) =>
					({ ok: true, config, revision: 2 }) as OrchestrationUpdateResponse,
			)
			.mockResolvedValueOnce({ ok: false, error: "unsupported_level" });
		const target = {
			accounts: { list: async () => ({ accounts, revision: 1 }) },
			orchestration: { get: async () => ({ config, revision: 1 }), update },
		};
		const local = { list: vi.fn(async () => ({ accounts: SAMPLE_ACCOUNTS, revision: 1 })) };
		Reflect.set(window, "omp", device ? { accounts: local, accountTarget: () => target } : target);
		await mount(<OrchestrationSection device={device} />);
		const trigger = () => container?.querySelector<HTMLButtonElement>('[data-fallback-trigger="overloaded"]');
		await act(async () => trigger()?.click());
		expect(useToastStore.getState().toasts.at(-1)?.detail).toBe("unsupported_level");
		expect(trigger()?.disabled).toBe(false);
		expect(container?.textContent).not.toContain("unsupported_level");
		const effort = container?.querySelector<HTMLSelectElement>("[data-role-effort]");
		expect(effort?.value).toBe("max");
		expect(effort?.options.length).toBe(1);
		if (device) expect(local.list).not.toHaveBeenCalled();
		expect(update.mock.calls[0][0].config.worker?.effort).toBeUndefined();
		expect(update.mock.calls[0][0].config.fallback.defaultChain[0].effort).toBeUndefined();
		expect(config.worker.effort).toBe("auto");
		await act(async () => container?.querySelector<HTMLButtonElement>("[data-role-model-remove]")?.click());
		expect(update).toHaveBeenCalledTimes(2);
		expect(update.mock.calls[1][0].config.worker).toBeNull();
	});

	it("shows Connect account banner when 0 accounts exist and navigates to accounts", async () => {
		const navigate = vi.fn();
		Reflect.set(window, "omp", {
			accounts: { list: vi.fn(async () => ({ accounts: [], revision: 1 })) },
			orchestration: {
				get: vi.fn(async () => ({ config: emptyOrchestrationConfig(), revision: 1 })),
				update: vi.fn(async ({ config }: { config: OrchestrationConfig }) => ({ ok: true, config, revision: 2 })),
			},
		});

		await mount(<OrchestrationSection />, navigate);
		await act(async () => {});

		expect(container?.textContent).toContain("Connect an account first");
		expect(container?.querySelector("#settings-orchestration-curator [data-orchestration-connect-cta]")).toBeTruthy();
		const cta = container?.querySelector("[data-orchestration-connect-cta]") as HTMLButtonElement | null;
		expect(cta).not.toBeNull();
		await act(async () => {
			cta?.click();
		});
		expect(navigate).toHaveBeenCalledWith("accounts");
	});

	it("reserves the full touch reach between model actions and adjacent fallback buttons", async () => {
		Reflect.set(window, "location", { search: "?shell=phone&input=touch" });
		resetShellModeForTests();
		const config = emptyOrchestrationConfig();
		config.worker = { accountId: "acct_codex", modelId: "gpt-5.4", subProvider: null };
		config.fallback.defaultChain = [config.worker];
		Reflect.set(window, "omp", {
			accounts: { list: async () => ({ accounts: SAMPLE_ACCOUNTS, revision: 1 }) },
			orchestration: { get: async () => ({ config, revision: 1 }) },
		});
		await mount(<OrchestrationSection />);
		// A phone's role is a stacked block: its line takes the card grid's columns, 12 px apart, and holds no +.
		const curator = container?.querySelector("#settings-orchestration-curator");
		expect(curator?.hasAttribute("data-role-stacked")).toBe(true);
		expect(curator?.querySelector("[data-role-model-name]")?.textContent).toBe("Rule-based");
		const line = container?.querySelector("[data-role-model-remove]")?.closest("[data-role-model-row]");
		expect(line?.classList.contains("grid-cols-subgrid")).toBe(true);
		expect(line?.closest("[data-orchestration-roles]")?.classList.contains("gap-x-3")).toBe(true);
		expect(line?.querySelector('[data-role-cell="add"]')).toBeNull();
		expect(
			container?.querySelector('[data-orchestration-role="worker"] [data-role-head] [data-role-cell="add"]'),
		).not.toBeNull();
		const buttons = container?.querySelectorAll("[data-fallback-step] button");
		expect(buttons).toHaveLength(3);
		expect(buttons?.[0].parentElement?.classList.contains("gap-3")).toBe(true);
	});

	it("edits inherited roles without overwriting the composer model, and persists failover triggers", async () => {
		let savedConfig: OrchestrationConfig = {
			defaultCoordinator: { accountId: "acct_claude", modelId: "claude-sonnet-4-6", subProvider: null },
			worker: { accountId: "acct_codex", modelId: "gpt-5.4", subProvider: null },
			review: null,
			fastHelper: null,
			fallback: {
				enabled: true,
				triggers: ["rate_limit", "quota_exhausted"],
				defaultChain: ["acct_codex", "codex_work", "acct_claude"].map(accountId => ({
					accountId,
					modelId: accountId === "acct_claude" ? "claude-sonnet-4-6" : "gpt-5.4",
					subProvider: null,
				})),
				roleChains: {},
			},
		};
		const update = vi.fn(async ({ config }: { config: OrchestrationConfig }) => {
			savedConfig = config;
			return { ok: true, config, revision: 2 };
		});

		Reflect.set(window, "omp", {
			accounts: {
				list: vi.fn(async () => ({
					accounts: [
						{ ...SAMPLE_ACCOUNTS[1], identity: { email: "home@example.test" } },
						{ ...SAMPLE_ACCOUNTS[1], id: "codex_work", identity: { orgName: "Work Studio" } },
						SAMPLE_ACCOUNTS[0],
					],
					revision: 1,
				})),
			},
			orchestration: {
				get: vi.fn(async () => ({ config: savedConfig, revision: 1 })),
				update,
			},
		});

		await mount(<OrchestrationSection />);
		await act(async () => {});

		expect(container?.querySelector('[data-orchestration-role="defaultCoordinator"]')).toBeNull();
		expect(container?.querySelector('[data-orchestration-role="worker"]')).not.toBeNull();
		expect(container?.querySelector('[data-orchestration-role="review"]')).not.toBeNull();
		const steps = [...(container?.querySelectorAll("[data-fallback-step]") ?? [])].map(step => step.textContent);
		expect(steps).toHaveLength(2);
		for (const [i, identity] of ["home@example.test", "Claude Code"].entries()) expect(steps[i]).toContain(identity);

		const coordinator = savedConfig.defaultCoordinator;
		expect(container?.querySelector("[data-orchestration-optional-roles-toggle]")).toBeNull();
		expect(container?.querySelector("#settings-orchestration-curator")?.textContent).toContain("Home repo curator");
		for (const role of ["worker", "review", "fastHelper", "design", "image", "curator"] as const) {
			const trigger = document.querySelector<HTMLButtonElement>(
				`[data-orchestration-role="${role}"] [data-role-model]`,
			)!;
			await act(async () => trigger.click());
			// Image generation has only ChatGPT here, so its picker draws no provider tabs.
			if (role !== "image") {
				const tabs = document.querySelectorAll<HTMLElement>("[data-model-provider-tab]");
				expect([...tabs].map(tab => tab.dataset.modelProviderTab)).toEqual(["anthropic", "openai"]);
				await act(async () =>
					document.querySelector<HTMLButtonElement>('[data-model-provider-tab="openai"]')!.click(),
				);
			} else expect(document.querySelector("[data-model-provider-tab]")).toBeNull();
			const models = document.querySelectorAll<HTMLButtonElement>('[data-model-id="gpt-5.4"]');
			expect(models).toHaveLength(1);
			await act(async () => models[0]!.click());
			expect(savedConfig[role]?.modelId).toBe("gpt-5.4");
			// Image generation lists no Claude Code model: its own test below.
			if (role === "design" || role === "curator") {
				const add = document.querySelectorAll<HTMLButtonElement>(
					`[data-orchestration-role="${role}"] [data-role-model]`,
				)[1]!;
				await act(async () => add.click());
				expect(document.querySelector('[data-model-id="gpt-5.4"]')).toBeNull();
				await act(async () =>
					document.querySelector<HTMLButtonElement>('[data-model-id="claude-sonnet-4-6"]')!.click(),
				);
				expect(savedConfig.roleAlternates?.[role]).toMatchObject([
					{ accountId: "acct_claude", modelId: "claude-sonnet-4-6" },
				]);
				await act(async () => trigger.click());
				await act(async () => document.querySelector<HTMLButtonElement>("[data-model-inherit]")!.click());
				expect(savedConfig[role]?.modelId).toBe("claude-sonnet-4-6");
				expect(savedConfig.roleAlternates?.[role]).toBeUndefined();
			}
			await act(async () => trigger.click());
			await act(async () => document.querySelector<HTMLButtonElement>("[data-model-inherit]")!.click());
			expect(savedConfig[role]).toBeNull();
			if (role === "image") expect(trigger.getAttribute("aria-label")).toBe("Image generation · Automatic");
			if (role === "curator") expect(trigger.getAttribute("aria-label")).toBe("Home repo curator · Rule-based");
			expect(savedConfig.defaultCoordinator).toEqual(coordinator);
		}

		await act(async () =>
			container?.querySelector<HTMLButtonElement>("[data-orchestration-role-overrides-toggle]")?.click(),
		);
		expect(container?.querySelector('[data-role-fallback-chain="worker"]')).toBeTruthy();
		expect(container?.querySelector('[data-role-fallback-chain="curator"]')).toBeNull();

		const overloadedBtn = container?.querySelector(
			'[data-fallback-trigger="overloaded"]',
		) as HTMLButtonElement | null;
		expect(overloadedBtn).not.toBeNull();
		await act(async () => {
			overloadedBtn?.click();
		});
		expect(update).toHaveBeenCalled();
		expect(savedConfig.fallback.triggers).toContain("overloaded");
	});

	it("lists only what momo_generate_image can make an image with in the Image generation picker (#648)", async () => {
		const agy = {
			...SAMPLE_ACCOUNTS[0],
			id: "acct_agy",
			backend: { kind: "provider_cli", provider: "antigravity" },
			label: "Antigravity CLI",
			cachedModels: [{ id: "gemini-4-neon", name: "Gemini 4 Neon", provider: "google" }],
		} as RegisteredAccount;
		const ultra = { provider: "google-ai-ultra", subProvider: "google-ai-ultra" };
		const omp = {
			...SAMPLE_ACCOUNTS[0],
			id: "acct_omp",
			kind: "omp",
			backend: { kind: "omp" },
			label: "OMP",
			storage: { kind: "omp_profile", isolated: true },
			ompProviders: ["google-ai-ultra", "google"],
			cachedModels: [
				{ id: "gemini-4-neon", name: "Gemini 4 Neon", ...ultra },
				{ id: "gemini-4-carbon", name: "Gemini 4 Carbon", ...ultra },
				{ id: "gemini-nano-banana-3", name: "Gemini Nano Banana 3", provider: "google", subProvider: "google" },
			],
		} as RegisteredAccount;
		// The owner's pool: Gemini 4 Neon on Google AI Ultra, a chat model there.
		let savedConfig: OrchestrationConfig = {
			...emptyOrchestrationConfig(),
			image: { accountId: "acct_omp", modelId: "gemini-4-neon", subProvider: "google-ai-ultra", effort: "auto" },
		};
		const update = vi.fn(async ({ config }: { config: OrchestrationConfig }) => {
			savedConfig = config;
			return { ok: true, config, revision: update.mock.calls.length + 1 };
		});
		Reflect.set(window, "omp", {
			accounts: {
				list: vi.fn(async () => ({ accounts: [SAMPLE_ACCOUNTS[0], SAMPLE_ACCOUNTS[1], agy, omp], revision: 1 })),
			},
			orchestration: { get: vi.fn(async () => ({ config: savedConfig, revision: 1 })), update },
		});
		// Run's orchestration (Settings draws the same RoleModelPool, plus the profile's own sections).
		await mount(<ComposerOrchestrationSection onClose={() => {}} />);
		await act(async () => {});

		const trigger = document.querySelector<HTMLButtonElement>('[data-orchestration-role="image"] [data-role-model]')!;
		// The saved entry still reads as what it is.
		expect(trigger.querySelector("[data-role-model-name]")?.textContent).toBe("Gemini 4 Neon");
		await act(async () => trigger.click());
		const tabs = () =>
			[...document.querySelectorAll("[data-model-provider-tab]")].map(tab =>
				tab.getAttribute("data-model-provider-tab"),
			);
		const models = () =>
			[...document.querySelectorAll("[data-model-id]")].map(option => option.getAttribute("data-model-id"));
		// No Claude Code tab, and no Google AI Ultra chat model (Gemini 4 Carbon is served only there).
		expect(tabs()).toEqual(["google", "openai"]);
		await act(async () => document.querySelector<HTMLButtonElement>('[data-model-provider-tab="google"]')!.click());
		expect(models().sort()).toEqual(["gemini-4-neon", "gemini-nano-banana-3"]);
		// Gemini 4 Neon is Antigravity's here: its only route that makes an image.
		await act(async () => document.querySelector<HTMLButtonElement>('[data-model-id="gemini-4-neon"]')!.click());
		expect(savedConfig.image).toMatchObject({ accountId: "acct_agy", modelId: "gemini-4-neon" });
	});

	it("reads and writes a Worker/Review role's effort, and a legacy effort-row step blocks its family in the chain", async () => {
		const agy = {
			...SAMPLE_ACCOUNTS[0],
			id: "acct_agy",
			backend: { kind: "provider_cli", provider: "antigravity" },
			label: "Antigravity CLI",
			cachedModels: [
				{
					id: "gemini-4-neon",
					name: "Gemini 4 Neon",
					provider: "google",
					reasoningEfforts: ["low", "medium", "high", "xhigh"],
				},
				{ id: "gemini-4-carbon", name: "Gemini 4 Carbon", provider: "google", reasoningEfforts: ["low", "high"] },
			],
		} as RegisteredAccount;
		let savedConfig: OrchestrationConfig = {
			...emptyOrchestrationConfig(),
			worker: { accountId: "acct_agy", modelId: "gemini-4-neon-high", subProvider: null },
			review: { accountId: "acct_agy", modelId: "gemini-4-neon", subProvider: null, effort: "xhigh" },
		};
		savedConfig.fallback.defaultChain = [{ accountId: "acct_agy", modelId: "gemini-4-neon-high", subProvider: null }];
		const update = vi.fn(async ({ config }: { config: OrchestrationConfig }) => {
			savedConfig = config;
			return { ok: true, config, revision: update.mock.calls.length + 1 };
		});
		Reflect.set(window, "omp", {
			accounts: { list: vi.fn(async () => ({ accounts: [agy], revision: 1 })) },
			orchestration: { get: vi.fn(async () => ({ config: savedConfig, revision: 1 })), update },
		});
		await mount(<OrchestrationSection />);
		await act(async () => {});

		const effort = (role: string) =>
			container?.querySelector(`[data-orchestration-role="${role}"] [data-role-effort]`) as HTMLSelectElement;
		expect(effort("worker").value).toBe("high");
		expect(effort("review").value).toBe("xhigh");
		expect(effort("fastHelper")).toBeNull();

		const pick = async (select: HTMLSelectElement, value: string) => {
			// linkedom deselects the held option when another is selected.
			const picked = [...select.querySelectorAll("option")].find(option => option.value === value);
			if (picked) picked.selected = true;
			await act(async () => {
				select.dispatchEvent(new Event("change", { bubbles: true }));
			});
		};
		await pick(effort("worker"), "xhigh");
		expect(savedConfig.worker).toEqual({
			accountId: "acct_agy",
			modelId: "gemini-4-neon",
			subProvider: null,
			effort: "xhigh",
		});
		await pick(effort("review"), "auto");
		expect(savedConfig.review).toEqual({
			accountId: "acct_agy",
			modelId: "gemini-4-neon",
			subProvider: null,
			effort: "auto",
		});
		expect(effort("review").value).toBe("auto");

		// The legacy step shows its level and keeps the family out of the add-step select.
		expect(container?.querySelector("[data-fallback-step] [data-fallback-effort]")?.textContent).toBe("High");
		await act(async () =>
			container?.querySelector<HTMLButtonElement>('[data-role-model="Default fallback order"]')?.click(),
		);
		const offered = [...document.querySelectorAll("[data-model-id]")].map(option =>
			option.getAttribute("data-model-id"),
		);
		expect(offered).not.toContain("gemini-4-neon");
		expect(offered).toContain("gemini-4-carbon");
	});
});
