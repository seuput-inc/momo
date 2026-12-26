import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { AccountsListResponse, RegisteredAccount } from "../../../../shared/accounts";
import type { OrchestrationConfig } from "../../../../shared/orchestration";
import { I18nProvider, loadLocale, setLanguageOverride, translate } from "../../../lib/i18n";
import { useAccountsStore } from "../../../stores/accounts";
import { useModelStore } from "../../../stores/model";
import { useOrchestrationStore } from "../../../stores/orchestration";
import { setFocusedSessionRuntime } from "../../../stores/session-runtime-context";
import { useTabsStore } from "../../../stores/tabs";
import { useToastStore } from "../../../stores/toast";
import { useUsageOverviewStore } from "../../../stores/usage-overview";
import { advance } from "../../../test-support/clock";
import { cliEntry, ompEntry, overviewOf, usageWindow } from "../../../test-support/usage-overview";
import { SettingsNavigationProvider } from "../settings-navigation";
import { AccountsSection } from "./AccountsSection";

// omp's providers block owns the `settings-models-accounts` anchor (deep links and its own scroll find it by id).
vi.mock("../providers/ProvidersSection", () => ({
	ProvidersSection: ({
		accountList,
	}: React.ComponentProps<typeof import("../providers/ProvidersSection").ProvidersSection>) => (
		<section id="settings-models-accounts">
			{accountList?.actions(async () => {})}
			{accountList?.render([
				{
					providerId: "anthropic",
					row: (
						<li key="key" data-test-key>
							API key 1
						</li>
					),
				},
			])}
		</section>
	),
}));

const { document, window, Event, HTMLElement, Node, Element } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Node,
	Element,
	IS_REACT_ACT_ENVIRONMENT: true,
});

const initialTabs = useTabsStore.getState();
let container: HTMLElement | null = null;
let root: Root | null = null;

function focusTab(device?: string, accountId?: string) {
	useTabsStore.setState({
		tabs: [{ id: "focused", device, kind: "agent", status: "ready", cwd: "/", unreadDone: false, accountId }],
		activeTabId: "focused",
	});
	setFocusedSessionRuntime("focused");
}

afterEach(async () => {
	vi.useRealTimers();
	if (root) {
		await act(async () => root?.unmount());
		root = null;
	}
	container?.remove();
	container = null;
	document.body.innerHTML = "";
	Reflect.deleteProperty(window, "omp");
	setLanguageOverride(null);
	useAccountsStore.getState().reset();
	useOrchestrationStore.getState().reset();
	useUsageOverviewStore.getState().reset();
	useModelStore.getState().reset();
	setFocusedSessionRuntime(null);
	useTabsStore.setState(initialTabs);
	useToastStore.setState({ toasts: [] });
});

function mount(node: React.ReactNode) {
	container = document.createElement("div");
	document.body.appendChild(container);
	root = createRoot(container);
	return act(async () => {
		root?.render(
			<I18nProvider>
				<SettingsNavigationProvider value={() => {}}>{node}</SettingsNavigationProvider>
			</I18nProvider>,
		);
	});
}

describe("AccountsSection", () => {
	it("shares a pending model revalidation between surfaces but reads afresh after a mutation", async () => {
		const slow = Promise.withResolvers<AccountsListResponse>();
		const list = vi.fn(async (): Promise<AccountsListResponse> => ({ accounts: [], revision: 2 }));
		list.mockReturnValueOnce(slow.promise);
		Reflect.set(window, "omp", { accounts: { list } });
		const { load } = useAccountsStore.getState();
		const picker = load(true, true);
		const settings = load(true, true);
		expect(list).toHaveBeenCalledTimes(1);
		expect(list).toHaveBeenCalledWith(true);
		await load(true);
		expect(list).toHaveBeenCalledTimes(2);
		slow.resolve({ accounts: [], revision: 1 });
		await Promise.all([picker, settings]);
		expect(useAccountsStore.getState().revision).toBe(2);
		await load(true, true);
		expect(list).toHaveBeenCalledTimes(3);
	});

	it.each(["accounts", "orchestration"])(
		"locks rotation on a failed %s read and retries the failed source",
		async source => {
			const config = { ...useOrchestrationStore.getState().config, rotationStrategy: "drain" };
			const list = vi.fn(async () => ({ accounts: [], revision: 1 }));
			const get = vi.fn(async () => ({ config, revision: 2 }));
			const update = vi.fn();
			const failed = source === "accounts" ? list : get;
			failed.mockRejectedValueOnce(new Error("read failed"));
			Reflect.set(window, "omp", { accounts: { list }, orchestration: { get, update } });
			await mount(<AccountsSection />);
			expect(container?.textContent).toContain("read failed");
			const drain = () => container!.querySelector<HTMLButtonElement>('[data-account-rotation-strategy="drain"]')!;
			expect(drain().disabled).toBe(true);
			if (source === "accounts") {
				expect(useAccountsStore.getState().loaded).toBe(false);
				expect(container?.textContent).not.toContain("No accounts connected");
				expect(container?.querySelector("[data-add-account-empty-cta]")).toBeNull();
			} else {
				expect(useOrchestrationStore.getState().loaded).toBe(false);
				expect(container?.querySelector('#settings-account-rotation [aria-checked="true"]')).toBeNull();
			}
			await act(async () => drain().click());
			expect(update).not.toHaveBeenCalled();
			const retry = [...container!.querySelectorAll("button")].find(
				button => button.textContent === translate("common.retry"),
			);
			await act(async () => retry!.click());
			expect(failed).toHaveBeenCalledTimes(2);
			expect(container?.textContent).not.toContain("read failed");
			expect(drain().disabled).toBe(false);
			expect(drain().getAttribute("aria-checked")).toBe("true");
			expect(container?.textContent).toContain("No accounts connected");
		},
	);

	it("refuses changes on an older host without falling back to local accounts", async () => {
		const list = vi.fn();
		Reflect.set(window, "omp", {
			accounts: { list },
			accountTarget: () => ({
				accounts: {
					list: async () => {
						throw new Error("[unsupported] Unknown method host.accounts");
					},
				},
				orchestration: {},
			}),
		});
		await mount(<AccountsSection device="mini" deviceName="Mac mini" sub="add" />);
		expect(container?.textContent).toContain("Update Momo on Mac mini");
		expect(container?.querySelector("[data-add-account-button]")).toBeNull();
		expect(document.querySelector("[data-add-account-step]")).toBeNull();
		expect(list).not.toHaveBeenCalled();
	});

	it("opens a paired account wizard against only the selected host", async () => {
		const list = vi.fn(async () => ({ accounts: [], revision: 0 }));
		const remoteList = vi.fn(async () => ({ accounts: [], revision: 0 }));
		const probe = vi.fn(async () => ({ clis: [], ompInstalled: false }));
		const accountTarget = vi.fn(() => ({ accounts: { list: remoteList, probeHost: probe }, orchestration: {} }));
		Reflect.set(window, "omp", { accounts: { list }, accountTarget });
		await mount(<AccountsSection device="mini" deviceName="Mac mini" sub="add" />);
		expect(accountTarget).toHaveBeenCalledWith("mini");
		expect(remoteList).toHaveBeenCalled();
		expect(probe).toHaveBeenCalled();
		expect(list).not.toHaveBeenCalled();
		expect(document.body.textContent).toContain("Mac mini");
	});

	it.each(["ko", "en"] as const)("opens the Codex URL locally and shows its code in %s", async lang => {
		await loadLocale(lang);
		setLanguageOverride(lang);
		const url = "https://auth.openai.com/codex/device";
		const openExternal = vi.fn(async () => {});
		const remote = {
			list: async () => ({ accounts: [], revision: 0 }),
			probeHost: async () => ({ clis: [] }),
			addCliStart: vi.fn(async () => ({ status: "pending", loginId: "l", authUrl: url })),
			addCliCancel: vi.fn(async () => ({ ok: true })),
			cliLoginStatus: async () => ({ status: "pending", loginId: "l", authUrl: url, deviceCode: "DEMO-CODE" }),
		};
		const local = vi.fn();
		Reflect.set(window, "omp", {
			accounts: { list: local },
			system: { openExternal },
			accountTarget: () => ({ accounts: remote, orchestration: {} }),
		});
		try {
			vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
			await mount(<AccountsSection device="mini" deviceName="맥미니" sub="add" />);
			const click = (selector: string) =>
				act(async () => {
					document.querySelector<HTMLButtonElement>(selector)!.click();
				});
			expect(document.body.textContent).toContain(lang === "ko" ? "맥미니에 계정 추가" : "Add an account on 맥미니");
			await click('[data-wizard-backend="codex"]');
			await click("[data-wizard-open-auth-url]");
			expect(openExternal).toHaveBeenCalledWith(url);
			await advance(1350);
			expect(document.querySelector("[data-device-code]")?.textContent).toBe("DEMO-CODE");
			expect(local).not.toHaveBeenCalled();
		} finally {
			await act(async () => setLanguageOverride(null));
		}
	});

	it("never has a paired computer read an account whose usage was turned off here", async () => {
		const usageRefresh = vi.fn(async (_request?: { exclude?: string[] }) => overviewOf([]));
		const usageOverview = vi.fn(async () => overviewOf([]));
		const localRefresh = vi.fn();
		Reflect.set(window, "omp", {
			usage: { refresh: localRefresh },
			accounts: { list: vi.fn() },
			accountTarget: (device: string) =>
				device === "mini"
					? {
							accounts: { list: async () => ({ accounts: [], revision: 0 }) },
							orchestration: {},
							usageOverview,
							usageRefresh,
						}
					: undefined,
		});
		// Turned off on this computer while a tab of the paired computer was focused; the paired computer has it on.
		useUsageOverviewStore.setState({ hidden: ["acct_claude_mini"] });
		await mount(<AccountsSection device="mini" deviceName="Mac mini" />);
		await act(async () => {});
		expect(usageRefresh).toHaveBeenCalledTimes(1);
		expect(usageRefresh).toHaveBeenCalledWith({ exclude: ["acct_claude_mini"] });
		expect(localRefresh).not.toHaveBeenCalled();
	});

	it.each([undefined, "mini"])("shows the selected device's OMP providers under one anchor (%s)", async device => {
		focusTab(device);
		const omp: RegisteredAccount = {
			id: "acct_omp",
			kind: "omp",
			backend: { kind: "omp" },
			label: "OMP",
			enabled: true,
			identity: {},
			storage: { kind: "omp_profile", isolated: false },
			customBaseUrl: null,
			cachedModels: [],
			status: { state: "ready" },
			createdAtMs: 1,
			updatedAtMs: 1,
			lastVerifiedAtMs: 1,
		};
		const model = { id: "gpt-test", name: "GPT", provider: "openai-codex" };
		omp.cachedModels = [model, { ...model, provider: "omp", subProvider: "google" }];
		const cli: RegisteredAccount = {
			...omp,
			id: "codex",
			kind: "provider_cli",
			backend: { kind: "provider_cli", provider: "codex" },
		};
		const api: RegisteredAccount = {
			...omp,
			id: "api",
			kind: "direct_api",
			backend: { kind: "direct_api", provider: "open_ai" },
		};
		const agy: RegisteredAccount = {
			...cli,
			id: "agy",
			backend: { kind: "provider_cli", provider: "antigravity" },
			cachedModels: [{ id: "claude", name: "Claude", provider: "anthropic" }],
		};
		const target = {
			accounts: { list: vi.fn(async () => ({ accounts: [cli, omp, api, agy], revision: 1 })) },
			orchestration: { get: vi.fn(async () => ({ config: useOrchestrationStore.getState().config, revision: 1 })) },
		};
		const localList = vi.fn(async () => ({ accounts: [], revision: 0 }));
		Reflect.set(window, "omp", device ? { accounts: { list: localList }, accountTarget: () => target } : target);
		await mount(<AccountsSection device={device} />);
		await act(async () => {});
		expect(target.accounts.list).toHaveBeenCalled();
		expect(container?.querySelector("#settings-account-rotation [role=radiogroup]")).not.toBeNull();
		expect(container?.querySelector("#settings-auto-limit-rotation")).toBeNull();
		const badges = (key: string) =>
			Array.from(
				container?.querySelectorAll(`[data-settings-group="${key}"] [data-account-connection]`) ?? [],
				el => el.textContent,
			);
		expect(badges("openai")).toEqual(["OMP", "API", "CLI"]);
		const google = container!.querySelector('[data-settings-group="google"]')!;
		expect(badges("google").sort()).toEqual(["CLI", "OMP"]);
		const routes = (id: string) =>
			Array.from(google.querySelectorAll(`[data-account-card="${id}"] [data-account-route]`), el => el.textContent);
		expect(routes("agy")).toEqual(["Antigravity"]);
		expect(routes("acct_omp")).toEqual(["Gemini"]);
		await act(async () => {
			google
				.querySelector<HTMLButtonElement>(
					`[data-account-card="acct_omp"] button[aria-label="${translate("accounts.action.remove")}"]`,
				)!
				.click();
		});
		expect(document.body.textContent).toContain(translate("accounts.remove.hostOmp"));
		await act(async () => {
			Array.from(document.body.querySelectorAll<HTMLButtonElement>('[role="dialog"] button'))
				.find(button => button.textContent === translate("common.cancel"))!
				.click();
		});
		expect(container!.querySelectorAll('[data-account-card="agy"]')).toHaveLength(1);
		expect(container!.querySelector('[data-settings-group="antigravity-cli"]')).toBeNull();
		expect(localList).not.toHaveBeenCalled();
		expect(container?.querySelector('[data-settings-group="anthropic"] [data-test-key]')).not.toBeNull();
		expect(container?.querySelector('[data-settings-group="omp"]')).toBeNull();
		expect(badges("anthropic")).toEqual(["OMP"]);
		expect(container?.querySelector("[data-omp-providers-section]")).toBeNull();
		expect(container?.querySelectorAll('[id="settings-models-accounts"]').length).toBe(1);

		// A tab that still references a removed profile does not supply credential rows.
		await act(async () => useModelStore.setState({ accountId: "acct_removed" }));
		expect(container?.querySelector("[data-test-key]")).toBeNull();
		// A focused session on a different device must not contribute credentials, even for the same id.
		await act(async () => useModelStore.setState({ accountId: omp.id }));
		expect(container?.querySelector("[data-test-key]")).not.toBeNull();
		await act(async () => focusTab(device ? undefined : "mini", omp.id));
		expect(container?.querySelector("[data-test-key]")).toBeNull();
		expect(badges("openai")).toEqual(["OMP", "API", "CLI"]);
		expect(container?.querySelectorAll('[id="settings-models-accounts"]').length).toBe(1);
	});

	it.each([undefined, "mini"])(
		"lists only the isolated OMP profile’s own providers despite old host models and credentials (%s)",
		async device => {
			const profile: RegisteredAccount = {
				id: "acct_fresh",
				kind: "omp",
				backend: { kind: "omp" },
				label: "OMP",
				enabled: true,
				storage: { kind: "omp_profile", isolated: true },
				modelsSource: "live",
				ompProviders: ["openai-codex"],
				cachedModels: ["apple", "google-ai-ultra", "openai", "openai-codex"].map(provider => ({
					id: provider,
					name: provider,
					provider,
				})),
				status: { state: "ready" },
				createdAtMs: 1,
				updatedAtMs: 1,
			};
			const list = vi.fn(async () => ({ accounts: [profile], revision: 1 }));
			const overview = async () =>
				overviewOf([ompEntry("google-ai-ultra", "expired", [], { accountId: profile.id })]);
			const target = {
				accounts: { list, verify: async () => ({ ok: true }) },
				usageOverview: overview,
				usage: { overview },
				orchestration: {
					get: vi.fn(async () => ({ config: useOrchestrationStore.getState().config, revision: 1 })),
				},
			};
			Reflect.set(window, "omp", device ? { accounts: {}, accountTarget: () => target } : target);
			focusTab(device, profile.id);
			await mount(<AccountsSection device={device} />);
			const groups = () =>
				Array.from(container!.querySelectorAll("[data-settings-group]"), row =>
					row.getAttribute("data-settings-group"),
				).filter(Boolean);
			expect(groups()).toEqual(["openai"]);
			expect(container!.querySelectorAll("[data-account-card]")).toHaveLength(1);
			expect(container!.querySelector("[data-test-key]")).toBeNull();
			expect(container!.textContent).not.toMatch(/\d+ models?/);
			const refresh = () =>
				act(async () => {
					container!.querySelector<HTMLElement>(`[aria-label="${translate("modelPicker.refresh")}"]`)!.click();
				});
			const second = { ...profile, id: "acct_second", ompProviders: ["google-ai-ultra"] };
			list.mockResolvedValue({ accounts: [profile, second], revision: 2 });
			await refresh();
			expect(groups()).toEqual(["google", "openai"]);
			expect(container!.querySelector('[data-settings-group="google"] [data-account-route]')?.textContent).toBe(
				"Gemini Ultra",
			);
			// The tab and the usage feed may still hold the old sign-in after logout.
			list.mockResolvedValue({ accounts: [{ ...profile, ompProviders: [] }], revision: 3 });
			await refresh();
			expect(groups()).toEqual(["omp"]);
		},
	);

	it("renders clean 0-account empty state with no auto System default row and opens wizard", async () => {
		const list = vi.fn(async () => ({ accounts: [], revision: 1 }));
		const probeHost = vi.fn(async () => ({
			clis: [
				{
					backend: { kind: "provider_cli" as const, provider: "claude_code" as const },
					installed: true,
					version: "2.0.0",
					hasExistingHostLogin: true,
				},
			],
			ompInstalled: false,
			ompVersion: null,
		}));
		Reflect.set(window, "omp", {
			accounts: { list, probeHost },
			orchestration: { get: vi.fn(async () => ({ config: useOrchestrationStore.getState().config, revision: 1 })) },
		});

		await mount(<AccountsSection />);
		await act(async () => {});

		expect(container?.textContent).toContain("No accounts connected");
		expect(container?.textContent).not.toContain("System default");
		// Passive probe is NOT called until user opens the wizard.
		expect(probeHost).not.toHaveBeenCalled();

		const addBtn = container?.querySelector("[data-add-account-empty-cta]") as HTMLButtonElement | null;
		expect(addBtn).not.toBeNull();
		expect(container?.querySelectorAll("[data-add-account-button], [data-add-account-empty-cta]")).toHaveLength(1);
		await act(async () => {
			addBtn?.click();
		});
		await act(async () => {});
		expect(probeHost).toHaveBeenCalledTimes(1);
		expect(document.body.querySelector('[data-add-account-step="category"]')).not.toBeNull();
		expect(container?.querySelector("#settings-account-rotation [role=radiogroup]")).not.toBeNull();
		expect(container?.querySelector("#settings-auto-limit-rotation")).toBeNull();
		expect(document.querySelectorAll("[data-wizard-backend], [data-wizard-category]")).toHaveLength(4);
	});

	it.each(["en", "ko"] as const)(
		"adds a CLI or OMP account in one pick, with no isolation note or host import in %s",
		async lang => {
			await loadLocale(lang);
			setLanguageOverride(lang);
			const probeHost = vi.fn(async () => ({
				clis: [
					{
						backend: { kind: "provider_cli" as const, provider: "claude_code" as const },
						installed: true,
						version: "2.0.0",
						hasExistingHostLogin: true,
					},
				],
				ompInstalled: true,
				ompVersion: "18.7.0",
			}));
			const addCliStart = vi.fn(async () => ({ status: "pending", loginId: "login_1", authUrl: null }));
			const addOmp = vi.fn(async () => ({
				ok: true,
				account: {
					id: "acct_omp_new",
					kind: "omp" as const,
					backend: { kind: "omp" as const },
					label: "OMP",
					enabled: true,
					identity: null,
					storage: { kind: "omp_profile" as const, isolated: true },
					customBaseUrl: null,
					cachedModels: [],
					status: { state: "ready" as const },
					createdAtMs: 1,
					updatedAtMs: 1,
					lastVerifiedAtMs: 1,
				},
				error: null,
			}));
			Reflect.set(window, "omp", {
				accounts: {
					list: vi.fn(async () => ({ accounts: [], revision: 1 })),
					probeHost,
					addCliStart,
					addCliCancel: vi.fn(async () => ({ ok: true })),
					cliLoginStatus: vi.fn(async () => ({ status: "pending", loginId: "login_1" })),
					addOmp,
				},
				orchestration: {
					get: vi.fn(async () => ({ config: useOrchestrationStore.getState().config, revision: 1 })),
				},
			});
			try {
				await mount(<AccountsSection />);
				await act(async () => {});
				await act(async () => container!.querySelector<HTMLButtonElement>("[data-add-account-empty-cta]")!.click());
				await act(async () => {});
				const dialog = () => document.body.querySelector('[role="dialog"]')?.textContent ?? "";
				for (const gone of [
					"분리",
					"isolat",
					"Isolat",
					"기존 CLI 로그인",
					"existing",
					"Existing",
					"가져오기",
					"Import",
				]) {
					expect(dialog()).not.toContain(gone);
				}
				expect(document.body.querySelector("[data-wizard-submit-cli-import]")).toBeNull();

				await act(async () =>
					document.querySelector<HTMLButtonElement>('[data-wizard-backend="claude_code"]')!.click(),
				);
				await act(async () => {});
				expect(addCliStart).toHaveBeenCalledWith({
					backend: { kind: "provider_cli", provider: "claude_code" },
					label: "Claude Code",
					mode: "fresh_login",
				});
				expect(document.body.querySelector('[data-add-account-step="pending"]')).not.toBeNull();
				await act(async () => document.querySelector<HTMLButtonElement>("[data-wizard-cancel-pending]")!.click());
				await act(async () => {});
				expect(document.body.querySelector('[data-add-account-step="category"]')).not.toBeNull();

				await act(async () => document.querySelector<HTMLButtonElement>('[data-wizard-category="omp"]')!.click());
				await act(async () => {});
				// The OMP row opens the provider list inside the dialog; the account comes with a pick there
				// (AddAccountModal.test.tsx).
				expect(document.body.querySelector('[data-add-account-step="omp"]')).not.toBeNull();
				expect(addOmp).not.toHaveBeenCalled();
			} finally {
				await act(async () => setLanguageOverride(null));
			}
		},
	);

	it("sorts Codex identities including duplicate suffixes and profile sign-ins by their displayed names", async () => {
		const profile: RegisteredAccount = {
			id: "profile",
			kind: "omp",
			backend: { kind: "omp" },
			ompProviders: ["openai-codex"],
			label: "OMP",
			enabled: true,
			storage: { kind: "omp_profile", isolated: true },
			cachedModels: [],
			status: { state: "ready" },
			createdAtMs: 1,
			updatedAtMs: 1,
		};
		const codex = (id: string, name: string): RegisteredAccount => ({
			...profile,
			kind: "provider_cli",
			backend: { kind: "provider_cli", provider: "codex" },
			ompProviders: undefined,
			storage: { kind: "managed_cli_home", isolated: true },
			id,
			identity: { email: `${name}@example.com` },
		});
		const accounts = [
			codex("r", "rlawlauddl"),
			codex("z_2fa2ad", "seuput"),
			codex("a", "aisa15229524"),
			codex("b_a05040", "seuput"),
			profile,
		];
		const entries = ["zoe", "Ada"].map(name =>
			ompEntry("openai-codex", name, [usageWindow("5h", 0.4)], {
				accountId: profile.id,
				key: name,
			}),
		);
		Reflect.set(window, "omp", {
			accounts: { list: async () => ({ accounts, revision: 1 }) },
			usage: { overview: async () => overviewOf(entries) },
			orchestration: { get: async () => ({ config: useOrchestrationStore.getState().config, revision: 1 }) },
		});
		await mount(<AccountsSection />);
		const group = container!.querySelector('[data-settings-group="openai"]')!;
		expect(
			Array.from(group.querySelectorAll("[data-account-identity] > span.truncate"), el => el.textContent),
		).toEqual([
			"aisa15229524@example.com",
			"Codex",
			"rlawlauddl@example.com",
			"seuput@example.com · #2fa2ad",
			"seuput@example.com · #a05040",
		]);
		expect(
			Array.from(group.querySelectorAll("[data-account-usage-entry]"), el =>
				el.getAttribute("data-account-usage-entry"),
			),
		).toEqual(["Ada", "zoe"]);
	});

	it.each(["en", "ko"] as const)("shows connected account identities in %s", async lang => {
		await loadLocale(lang);
		setLanguageOverride(lang);
		const sample: RegisteredAccount[] = [
			{
				id: "acct_1",
				kind: "provider_cli",
				backend: { kind: "provider_cli", provider: "claude_code" },
				label: "Claude Personal",
				enabled: true,
				identity: { email: "personal@example.com", planTier: "Max" },
				storage: { kind: "managed_cli_home", isolated: true },
				customBaseUrl: null,
				cachedModels: [{ id: "claude-sonnet-4-6", name: "Claude Sonnet 4.6", provider: "anthropic" }],
				status: { state: "ready" },
				createdAtMs: 1,
				updatedAtMs: 1,
				lastVerifiedAtMs: 1,
			},
			{
				id: "acct_2",
				kind: "provider_cli",
				backend: { kind: "provider_cli", provider: "claude_code" },
				label: "Claude Work",
				enabled: true,
				identity: { email: "work@example.com", orgName: "Acme Corp" },
				storage: { kind: "managed_cli_home", isolated: true },
				customBaseUrl: null,
				cachedModels: [{ id: "claude-opus-4-6", name: "Claude Opus 4.6", provider: "anthropic" }],
				status: { state: "ready" },
				createdAtMs: 2,
				updatedAtMs: 2,
				lastVerifiedAtMs: 2,
			},
			{
				id: "acct_3",
				kind: "direct_api",
				backend: { kind: "direct_api", provider: "google" },
				label: "Gemini API",
				enabled: true,
				identity: null,
				storage: { kind: "encrypted_secret" },
				customBaseUrl: null,
				cachedModels: [{ id: "gemini-2.5-pro", name: "Gemini 2.5 Pro", provider: "google" }],
				status: { state: "ready" },
				createdAtMs: 3,
				updatedAtMs: 3,
				lastVerifiedAtMs: 3,
			},
		];
		sample.splice(1, 0, {
			...sample[2],
			id: "api_second",
			customBaseUrl: "https://api.example.com/v1",
			status: { state: "error", message: "Invalid API key" },
		});
		for (const provider of ["codex", "antigravity"] as const) {
			for (const slot of [1, 2]) {
				sample.push({
					...sample[0],
					id: `${provider}_${slot}`,
					backend: { kind: "provider_cli", provider },
					enabled: slot === 1,
				});
			}
		}

		useTabsStore.setState({
			activeTabId: "tab",
			tabs: [{ id: "tab", cwd: "/", status: "ready", kind: "agent", unreadDone: false, accountId: "acct_1" }],
		});
		const updateRotation = vi.fn(async ({ config }: { config: OrchestrationConfig }) => ({
			ok: true,
			revision: 2,
			config,
		}));
		Reflect.set(window, "omp", {
			usage: {
				overview: async () =>
					overviewOf([
						{
							...cliEntry("acct_1", "Claude Personal", [
								usageWindow("7d:fable", 1),
								usageWindow("5h", 1, -60_000),
							]),
							nextAccountId: "acct_2",
							cooldownUntilMs: Date.now() + 60_000,
						},
						cliEntry("acct_2", "Claude Work", [usageWindow("5h", 0.4)]),
					]),
			},
			accounts: {
				list: vi.fn(async () => ({ accounts: sample, revision: 1 })),
				update: vi.fn(async () => ({ ok: true, account: { ...sample[0], enabled: false }, error: null })),
				verify: vi.fn(async () => ({ ok: true, account: sample[0], error: null })),
				remove: vi.fn(async () => ({ ok: true, clearedRoles: [], error: null })),
			},
			orchestration: {
				update: updateRotation,
				get: vi.fn(async () => ({ config: useOrchestrationStore.getState().config, revision: 1 })),
			},
		});

		await mount(<AccountsSection />);
		await act(async () => {});

		expect(container?.querySelectorAll("[data-account-card]")).toHaveLength(8);
		expect(
			Array.from(
				container!.querySelectorAll('#settings-accounts-list [data-settings-group]:not([data-settings-group=""])'),
				node => node.getAttribute("data-settings-group"),
			),
		).toEqual(["anthropic", "google", "openai"]);
		for (const key of ["anthropic", "openai", "google"]) {
			const groups = container?.querySelectorAll(`[data-settings-group="${key}"]`);
			expect(groups).toHaveLength(1);
			expect(groups?.[0].querySelectorAll("[data-account-card]")).toHaveLength(key === "google" ? 4 : 2);
		}
		for (const [id, label] of [
			["acct_1", "Claude"],
			["codex_1", "Codex"],
			["antigravity_1", "Antigravity"],
			["acct_3", "Gemini"],
		]) {
			expect(container?.querySelector(`[data-account-card="${id}"] [data-account-route]`)?.textContent).toBe(label);
		}
		expect(container?.querySelector('[aria-label="Rename account"], [aria-label="계정 이름 바꾸기"]')).toBeNull();
		expect(container?.querySelector('[data-account-card="acct_1"] [data-account-plan]')?.textContent).toBe("Max");
		expect(container?.querySelector('[data-account-card="acct_1"]')?.textContent).toContain("personal@example.com");
		expect(container?.querySelector('[data-account-card="acct_3"] [data-account-plan]')).toBeNull();
		expect(container?.textContent).toContain(lang === "ko" ? "연결된 계정" : "Connected accounts");
		expect(container?.textContent).not.toContain("Claude Work");
		expect(container?.textContent).not.toContain("generativelanguage.googleapis.com");
		expect(container?.querySelector('[data-account-card="acct_3"] [data-account-identity]')?.textContent).toContain(
			"Google Gemini API",
		);
		expect(container?.textContent).toContain("api.example.com");
		const limits = container?.querySelectorAll("[data-account-usage-limit]");
		expect(limits?.length).toBe(1);
		const list = container!.querySelector("#settings-accounts-list")!;
		expect(list.textContent).not.toMatch(
			/준비됨|Ready|현재 탭에서 사용 중|Active in this tab|모델 \d+개|\d+ models?/,
		);
		expect(list.querySelector('[data-account-card="acct_1"] [data-account-meta]')).toBeNull();
		expect(list.querySelector('[data-account-card="acct_2"] [data-account-meta]')?.textContent).toBe("Acme Corp");
		const failed = list.querySelector('[data-account-card="api_second"]')!;
		expect(failed.querySelector("[data-account-identity]")?.textContent).toContain(
			translate("accounts.status.error"),
		);
		expect(failed.textContent).toContain("Invalid API key");
		expect(list.querySelector('[data-account-enabled="false"]')?.textContent).toContain(
			translate("accounts.status.disabled"),
		);
		expect(container?.textContent).toContain(lang === "ko" ? "한도 제한" : "Limited until");
		expect(container?.querySelector("#settings-auto-limit-rotation")).toBeNull();
		const drainBtn = container?.querySelector<HTMLButtonElement>('[data-account-rotation-strategy="drain"]');
		await act(async () => drainBtn?.click());
		expect(updateRotation).toHaveBeenCalledWith(
			expect.objectContaining({
				config: expect.objectContaining({ rotateOnUsageLimit: true, rotationStrategy: "drain" }),
			}),
		);
		expect(container?.textContent).toContain(
			lang === "ko" ? "다음 계정: work@example.com" : "Next account: work@example.com",
		);
		expect(container?.textContent).toContain(lang === "ko" ? "한도 순환" : "Quota rotation");
		expect(container?.textContent).toContain(lang === "ko" ? "소진 순환" : "Drain rotation");
		expect(limits?.[0]?.closest("[data-account-card]")?.getAttribute("data-account-card")).toBe("acct_1");
		expect(limits?.[0]?.textContent).toContain(lang === "ko" ? "한도 도달" : "Fable limit reached");
		expect(limits?.[0]?.textContent).toContain(lang === "ko" ? "후 초기화" : "resets in");
		// The row says who, plan, state and what it serves, never how Momo stores the sign-in.
		for (const stored of ["분리된 CLI 홈", "Isolated CLI home", "암호화된 API 키", "Encrypted API key"])
			expect(container?.textContent).not.toContain(stored);
		// Each window still counting is one line of the grid: name, bar, share, short countdown. The 5h window whose
		// reset has passed is left out; nothing measured (the API key) draws no usage at all.
		const windows = (id: string) =>
			[...(container?.querySelectorAll(`[data-account-card="${id}"] [data-account-usage-window]`) ?? [])].map(cell =>
				[...cell.children].map(part => part.firstChild?.textContent),
			);
		// Two hours ahead, read a moment later (or within the same millisecond).
		const countdown = expect.stringMatching(/^(1h 59m|2h)$/);
		expect(windows("acct_1")).toEqual([["Fable", "", "100%", countdown]]);
		expect(windows("acct_2")).toEqual([["5h", "", "40%", countdown]]);
		expect(
			container?.querySelector('[data-account-card="acct_2"] [role=progressbar]')?.getAttribute("aria-valuenow"),
		).toBe("0.4");
		expect(container?.querySelector('[data-account-card="acct_3"] [data-account-usage]')).toBeNull();
		const remove = translate("accounts.action.remove");
		await act(async () =>
			container!
				.querySelector<HTMLButtonElement>(`[data-account-card="acct_3"] button[aria-label="${remove}"]`)!
				.click(),
		);
		const confirm = [...document.body.querySelectorAll<HTMLButtonElement>('[role="dialog"] button')].find(
			button => button.textContent === remove,
		);
		await act(async () => confirm!.click());
		const notice = useToastStore.getState().toasts.at(-1);
		expect(notice?.variant).toBe("info");
		expect(notice?.message).toBeTruthy();
		expect(notice?.title).toBeUndefined();
	});

	it("handles pending CLI sign-in with authUrl and Cancel calling accounts:add-cli-cancel", async () => {
		const openExternal = vi.fn(async () => {});
		const addCliStart = vi.fn(async () => ({
			loginId: "login_pending_42",
			account: null,
			authUrl: "https://example.invalid/oauth/start",
			status: "pending" as const,
			error: null,
		}));
		const addCliCancel = vi.fn(async (): Promise<{ ok: boolean; error?: string | null }> => ({ ok: true }));
		Reflect.set(window, "omp", {
			system: { openExternal },
			accounts: {
				list: vi.fn(async () => ({ accounts: [], revision: 1 })),
				probeHost: vi.fn(async () => ({
					clis: [
						{
							backend: { kind: "provider_cli" as const, provider: "antigravity" as const },
							installed: true,
							version: "2.0.0",
							hasExistingHostLogin: false,
						},
					],
					ompInstalled: false,
					ompVersion: null,
				})),
				addCliStart,
				addCliCancel,
			},
			orchestration: { get: vi.fn(async () => ({ config: useOrchestrationStore.getState().config, revision: 1 })) },
		});

		await mount(<AccountsSection />);
		await act(async () => {});

		// Open Add Account modal -> picking a CLI starts its sign-in at once.
		(container?.querySelector("[data-add-account-empty-cta]") as HTMLButtonElement | null)?.click();
		await act(async () => {});
		(document.body.querySelector('[data-wizard-backend="antigravity"]') as HTMLButtonElement).click();
		await act(async () => {});

		expect(addCliStart).toHaveBeenCalledTimes(1);
		const pendingEl = document.body.querySelector('[data-add-account-step="pending"]');
		expect(pendingEl).not.toBeNull();
		expect(pendingEl?.getAttribute("data-pending-login-id")).toBe("login_pending_42");
		expect(document.body.querySelector("[data-wizard-auth-url-text]")?.textContent).toBe(
			"https://example.invalid/oauth/start",
		);

		// Open authUrl button calls system.openExternal.
		(document.body.querySelector("[data-wizard-open-auth-url]") as HTMLButtonElement | null)?.click();
		await act(async () => {});
		expect(openExternal).toHaveBeenCalledWith("https://example.invalid/oauth/start");

		const code = pendingEl?.querySelector<HTMLInputElement>('input[type="password"]');
		expect(code).toBeTruthy();
		if (code) code.value = "fixture-code";
		document.body
			.querySelector("[data-wizard-send-code]")
			?.closest("form")
			?.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
		await act(async () => {});
		expect(addCliStart).toHaveBeenCalledWith({
			mode: "submit_code",
			loginId: "login_pending_42",
			code: "fixture-code",
		});

		// Item 16: If cancel returns `{ ok: false, error }`, keep `pendingLogin` (`loginId`) intact
		// and surface the error so the user can retry cancellation!
		addCliCancel.mockResolvedValueOnce({ ok: false, error: "timed out waiting for CLI exit" });
		(document.body.querySelector("[data-wizard-cancel-pending]") as HTMLButtonElement | null)?.click();
		await act(async () => {});
		expect(addCliCancel).toHaveBeenCalledWith({ loginId: "login_pending_42" });
		expect(
			document.body.querySelector('[data-add-account-step="pending"]')?.getAttribute("data-pending-login-id"),
		).toBe("login_pending_42");
		expect(document.body.textContent).toContain("timed out waiting for CLI exit");

		// Retrying Cancel when `{ ok: true }` exits pending state cleanly.
		addCliCancel.mockResolvedValueOnce({ ok: true });
		(document.body.querySelector("[data-wizard-cancel-pending]") as HTMLButtonElement | null)?.click();
		await act(async () => {});
		expect(addCliCancel).toHaveBeenCalledTimes(2);
		expect(document.body.querySelector('[data-add-account-step="pending"]')).toBeNull();
	});

	it("applies cross-window accounts:changed push events and prunes disabled accounts", async () => {
		let onChangedCb: ((payload: { accounts: RegisteredAccount[]; revision: number }) => void) | null = null;
		const acct: RegisteredAccount = {
			id: "acct_sync_1",
			kind: "direct_api",
			backend: { kind: "direct_api", provider: "google" },
			label: "Gemini Sync",
			enabled: true,
			identity: null,
			storage: { kind: "encrypted_secret" },
			customBaseUrl: null,
			cachedModels: [{ id: "gemini-2.5-pro", name: "Gemini 2.5 Pro", provider: "google" }],
			status: { state: "ready" },
			createdAtMs: 1,
			updatedAtMs: 1,
			lastVerifiedAtMs: 1,
		};
		Reflect.set(window, "omp", {
			accounts: {
				list: vi.fn(async () => ({ accounts: [acct], revision: 1 })),
				onChanged: vi.fn((cb: (payload: { accounts: RegisteredAccount[]; revision: number }) => void) => {
					onChangedCb = cb;
					return () => {};
				}),
			},
			orchestration: { get: vi.fn(async () => ({ config: useOrchestrationStore.getState().config, revision: 1 })) },
		});

		await mount(<AccountsSection />);
		await act(async () => {});
		useAccountsStore.getState().recordTabSelection("tab-1", {
			accountId: "acct_sync_1",
			modelId: "gemini-2.5-pro",
			subProvider: null,
		});
		expect(useAccountsStore.getState().selectionByTab["tab-1"]?.accountId).toBe("acct_sync_1");

		// Another window disables the account and main broadcasts `accounts:changed`.
		await act(async () => {
			onChangedCb?.({ accounts: [{ ...acct, enabled: false }], revision: 2 });
		});
		expect(useAccountsStore.getState().accounts[0]?.enabled).toBe(false);
		expect(useAccountsStore.getState().selectionByTab["tab-1"]).toBeUndefined();
	});

	it.each(["list", "poll"])("finishes pending CLI login once when %s reports readiness first", async source => {
		if (source === "poll") vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
		const pendingAcct: RegisteredAccount = {
			id: "acct_cli_pending_1",
			kind: "provider_cli",
			backend: { kind: "provider_cli", provider: "claude_code" },
			label: "Claude Code",
			enabled: true,
			identity: null,
			storage: { kind: "managed_cli_home", isolated: true },
			customBaseUrl: null,
			cachedModels: [{ id: "claude-sonnet-4-6", name: "Claude Sonnet 4.6", provider: "anthropic" }],
			status: { state: "needs_auth" },
			createdAtMs: 1,
			updatedAtMs: 1,
			lastVerifiedAtMs: null,
		};
		let currentAccounts: RegisteredAccount[] = [];
		let currentRev = 1;
		const addCliStart = vi.fn(async () => {
			currentAccounts = [pendingAcct];
			currentRev = 2;
			return {
				loginId: "login_rust_99",
				account: pendingAcct,
				authUrl: "https://example.invalid/oauth/device",
				status: "pending" as const,
				error: null,
			};
		});
		const addCliCancel = vi.fn(async (): Promise<{ ok: boolean; error?: string | null }> => ({ ok: true }));
		Reflect.set(window, "omp", {
			accounts: {
				list: vi.fn(async () => ({ accounts: currentAccounts, revision: currentRev })),
				probeHost: vi.fn(async () => ({
					clis: [
						{
							backend: { kind: "provider_cli" as const, provider: "claude_code" as const },
							installed: true,
							version: "2.0.0",
							hasExistingHostLogin: false,
						},
					],
					ompInstalled: false,
					ompVersion: null,
				})),
				addCliStart,
				cliLoginStatus: vi.fn(async () => ({ status: "completed", accountId: pendingAcct.id })),
				addCliCancel,
			},
			orchestration: { get: vi.fn(async () => ({ config: useOrchestrationStore.getState().config, revision: 1 })) },
		});

		await mount(<AccountsSection />);
		await act(async () => {});

		// Start fresh CLI login that returns pending + needs_auth account.
		await act(async () => {
			(container?.querySelector("[data-add-account-empty-cta]") as HTMLButtonElement | null)?.click();
		});
		await act(async () => {
			(document.body.querySelector('[data-wizard-backend="claude_code"]') as HTMLButtonElement | null)?.click();
		});
		await act(async () => {});

		// Modal MUST remain open in pending state while account is still `needs_auth`!
		expect(document.body.querySelector('[role="dialog"] [data-add-account-step="pending"]')).not.toBeNull();
		expect(document.body.querySelector("[data-wizard-auth-url-text]")?.textContent).toBe(
			"https://example.invalid/oauth/device",
		);
		expect(document.body.querySelector("[data-wizard-cancel-pending]")).not.toBeNull();

		const { useToastStore } = await import("../../../stores/toast");
		useToastStore.setState({ toasts: [] });
		if (source === "poll") await advance(1350);
		// Once the account actually transitions to `ready`, the modal closes cleanly (`role="dialog"` disappears).
		await act(async () => {
			useAccountsStore.getState().applySnapshot({
				accounts: [{ ...pendingAcct, status: { state: "ready" } }],
				revision: 3,
			});
		});
		await act(async () => {});
		expect(document.body.querySelector('[role="dialog"]')).toBeNull();
		expect(useToastStore.getState().toasts.filter(item => item.variant === "success")).toMatchObject([{ count: 1 }]);
	});

	it("enforces monotonic revision guard (rev 2 -> rev 1) so stale responses never resurrect deleted accounts", async () => {
		const acctA: RegisteredAccount = {
			id: "acct_a",
			kind: "direct_api",
			backend: { kind: "direct_api", provider: "anthropic" },
			label: "Anthropic A",
			enabled: true,
			identity: null,
			storage: { kind: "encrypted_secret" },
			customBaseUrl: null,
			cachedModels: [{ id: "claude-sonnet-4-6", name: "Claude Sonnet 4.6", provider: "anthropic" }],
			status: { state: "ready" },
			createdAtMs: 1,
			updatedAtMs: 1,
			lastVerifiedAtMs: 1,
		};
		const acctB: RegisteredAccount = {
			...acctA,
			id: "acct_b",
			label: "Anthropic B",
		};
		const slowLoad = Promise.withResolvers<{ accounts: RegisteredAccount[]; revision: number }>();
		Reflect.set(window, "omp", {
			accounts: {
				list: vi.fn(() => slowLoad.promise),
				remove: vi.fn(async () => ({ ok: true, clearedRoles: [], error: null })),
			},
			orchestration: {
				get: vi.fn(async () => ({ config: useOrchestrationStore.getState().config, revision: 1 })),
			},
		});

		// Seed at rev 1 with [A, B], start a slow rev-1 refresh, then delete B -> rev 2.
		useAccountsStore.getState().applySnapshot({ accounts: [acctA, acctB], revision: 1 });
		const slowLoadPromise = useAccountsStore.getState().load(true);
		await useAccountsStore.getState().removeAccount("acct_b");
		expect(useAccountsStore.getState().revision).toBe(2);
		expect(useAccountsStore.getState().accounts.map(a => a.id)).toEqual(["acct_a"]);

		// Stale rev-1 response arrives late -> MUST NOT resurrect acct_b!
		slowLoad.resolve({ accounts: [acctA, acctB], revision: 1 });
		await slowLoadPromise;
		expect(useAccountsStore.getState().revision).toBe(2);
		expect(useAccountsStore.getState().accounts.map(a => a.id)).toEqual(["acct_a"]);

		// Direct stale push (rev 1 < rev 2) also ignored for both accounts and orchestration stores.
		useAccountsStore.getState().applySnapshot({ accounts: [acctA, acctB], revision: 1 });
		expect(useAccountsStore.getState().accounts.map(a => a.id)).toEqual(["acct_a"]);

		useOrchestrationStore.getState().applySnapshot({
			config: {
				...useOrchestrationStore.getState().config,
				defaultCoordinator: { accountId: "acct_a", modelId: "claude-sonnet-4-6", subProvider: null },
			},
			revision: 2,
		});
		useOrchestrationStore.getState().applySnapshot({
			config: {
				...useOrchestrationStore.getState().config,
				defaultCoordinator: { accountId: "acct_b", modelId: "claude-sonnet-4-6", subProvider: null },
			},
			revision: 1,
		});
		expect(useOrchestrationStore.getState().revision).toBe(2);
		expect(useOrchestrationStore.getState().config.defaultCoordinator?.accountId).toBe("acct_a");
	});

	it("exits pending CLI login cleanly when cancel reports a gone session (not_found after core restart)", async () => {
		const pendingAcct: RegisteredAccount = {
			id: "acct_cli_gone_1",
			kind: "provider_cli",
			backend: { kind: "provider_cli", provider: "codex" },
			label: "Codex Gone",
			enabled: true,
			identity: null,
			storage: { kind: "managed_cli_home", isolated: true },
			customBaseUrl: null,
			cachedModels: [{ id: "gpt-5.4", name: "GPT-5.4", provider: "openai" }],
			status: { state: "needs_auth" },
			createdAtMs: 1,
			updatedAtMs: 1,
			lastVerifiedAtMs: null,
		};
		const addCliCancel = vi.fn(async () => ({ ok: false, error: "login session not found" }));
		Reflect.set(window, "omp", {
			accounts: {
				list: vi.fn(async () => ({ accounts: [], revision: 1 })),
				probeHost: vi.fn(async () => ({
					clis: [
						{
							backend: { kind: "provider_cli" as const, provider: "codex" as const },
							installed: true,
							version: "1.0.0",
							hasExistingHostLogin: false,
						},
					],
					ompInstalled: false,
					ompVersion: null,
				})),
				addCliStart: vi.fn(async () => ({
					loginId: "login_stale_restart",
					account: pendingAcct,
					authUrl: "https://example.invalid/oauth/codex",
					status: "pending" as const,
					error: null,
				})),
				addCliCancel,
			},
			orchestration: { get: vi.fn(async () => ({ config: useOrchestrationStore.getState().config, revision: 1 })) },
		});

		await mount(<AccountsSection />);
		await act(async () => {});

		await act(async () => {
			(container?.querySelector("[data-add-account-empty-cta]") as HTMLButtonElement | null)?.click();
		});
		await act(async () => {
			(document.body.querySelector('[data-wizard-backend="claude_code"]') as HTMLButtonElement | null)?.click();
		});
		await act(async () => {});
		expect(document.body.querySelector('[data-add-account-step="pending"]')).not.toBeNull();

		// Clicking cancel when backend reports `login session not found` exits pending cleanly!
		await act(async () => {
			(document.body.querySelector("[data-wizard-cancel-pending]") as HTMLButtonElement | null)?.click();
		});
		await act(async () => {});
		expect(addCliCancel).toHaveBeenCalledWith({ loginId: "login_stale_restart" });
		expect(document.body.querySelector('[data-add-account-step="pending"]')).toBeNull();
		expect(document.body.querySelector('[data-add-account-step="category"]')).not.toBeNull();
	});

	it("codex R8 P2-13: resets Renderer accounts and orchestration revisions to rev 0 when coreInstanceId changes after a Core restart", () => {
		const acctOld: RegisteredAccount = {
			id: "acct_old",
			kind: "direct_api",
			backend: { kind: "direct_api", provider: "anthropic" },
			label: "Old Core Account",
			enabled: true,
			status: { state: "ready" },
			storage: { kind: "encrypted_secret" },
			cachedModels: [{ id: "claude-sonnet-4-6", name: "Sonnet", provider: "anthropic" }],
			createdAtMs: 1,
			updatedAtMs: 1,
			lastVerifiedAtMs: 1,
		};
		const acctFresh: RegisteredAccount = {
			...acctOld,
			id: "acct_fresh",
			label: "Fresh Core Account",
		};
		useAccountsStore.getState().applySnapshot({
			accounts: [acctOld],
			revision: 11,
			coreInstanceId: "core-instance-1",
		});
		// Same Core instance stale rev 10 is STILL rejected!
		useAccountsStore.getState().applySnapshot({
			accounts: [],
			revision: 10,
			coreInstanceId: "core-instance-1",
		});
		expect(useAccountsStore.getState().revision).toBe(11);
		expect(useAccountsStore.getState().accounts.map(a => a.id)).toEqual(["acct_old"]);

		// New Core instance (`core-instance-2`) with rev 0 resets and accepts cleanly!
		useAccountsStore.getState().applySnapshot({
			accounts: [acctFresh],
			revision: 0,
			coreInstanceId: "core-instance-2",
		});
		expect(useAccountsStore.getState().revision).toBe(0);
		expect(useAccountsStore.getState().coreInstanceId).toBe("core-instance-2");
		expect(useAccountsStore.getState().accounts.map(a => a.id)).toEqual(["acct_fresh"]);

		// Same behavior for `useOrchestrationStore`: rev 11 -> stale rev 10 rejected, new coreInstanceId rev 0 accepted!
		useOrchestrationStore.getState().applySnapshot({
			config: {
				...useOrchestrationStore.getState().config,
				defaultCoordinator: { accountId: "acct_old", modelId: "claude-sonnet-4-6" },
			},
			revision: 11,
			coreInstanceId: "core-instance-1",
		});
		useOrchestrationStore.getState().applySnapshot({
			config: { ...useOrchestrationStore.getState().config, defaultCoordinator: null },
			revision: 10,
			coreInstanceId: "core-instance-1",
		});
		expect(useOrchestrationStore.getState().revision).toBe(11);
		expect(useOrchestrationStore.getState().config.defaultCoordinator?.accountId).toBe("acct_old");

		useOrchestrationStore.getState().applySnapshot({
			config: {
				...useOrchestrationStore.getState().config,
				defaultCoordinator: { accountId: "acct_fresh", modelId: "claude-sonnet-4-6" },
			},
			revision: 0,
			coreInstanceId: "core-instance-2",
		});
		expect(useOrchestrationStore.getState().revision).toBe(0);
		expect(useOrchestrationStore.getState().coreInstanceId).toBe("core-instance-2");
		expect(useOrchestrationStore.getState().config.defaultCoordinator?.accountId).toBe("acct_fresh");
	});

	it("codex R9 P2-12: discards stale in-flight load() response from a retired coreInstanceId after a Core restart push arrives", async () => {
		const acctOld: RegisteredAccount = {
			id: "acct_old_r9",
			kind: "direct_api",
			backend: { kind: "direct_api", provider: "anthropic" },
			label: "Old Core Account",
			enabled: true,
			status: { state: "ready" },
			storage: { kind: "encrypted_secret" },
			cachedModels: [{ id: "claude-sonnet-4-6", name: "Sonnet", provider: "anthropic" }],
			createdAtMs: 1,
			updatedAtMs: 1,
			lastVerifiedAtMs: 1,
		};
		const acctNew: RegisteredAccount = {
			...acctOld,
			id: "acct_new_r9",
			label: "New Core Account",
		};
		let resolveStaleList!: (val: { accounts: RegisteredAccount[]; revision: number; coreInstanceId: string }) => void;
		let resolveStaleOrch!: (val: {
			config: ReturnType<typeof useOrchestrationStore.getState>["config"];
			revision: number;
			coreInstanceId: string;
		}) => void;
		Reflect.set(window, "omp", {
			accounts: {
				list: () =>
					new Promise(resolve => {
						resolveStaleList = resolve;
					}),
			},
			orchestration: {
				get: () =>
					new Promise(resolve => {
						resolveStaleOrch = resolve;
					}),
			},
		});

		// Seed both stores on `core-old` rev 9, then start in-flight `load(true)` queries.
		useAccountsStore.getState().applySnapshot({ accounts: [acctOld], revision: 9, coreInstanceId: "core-old" });
		useOrchestrationStore.getState().applySnapshot({
			config: {
				...useOrchestrationStore.getState().config,
				defaultCoordinator: { accountId: "acct_old_r9", modelId: "claude-sonnet-4-6" },
			},
			revision: 9,
			coreInstanceId: "core-old",
		});

		const pendingAccountsLoad = useAccountsStore.getState().load(true);
		const pendingOrchLoad = useOrchestrationStore.getState().load(true);

		// Core restarts -> live push delivers `core-new` rev 0 while the old loads are still in flight!
		useAccountsStore.getState().applySnapshot({ accounts: [acctNew], revision: 0, coreInstanceId: "core-new" });
		useOrchestrationStore.getState().applySnapshot({
			config: {
				...useOrchestrationStore.getState().config,
				defaultCoordinator: { accountId: "acct_new_r9", modelId: "claude-sonnet-4-6" },
			},
			revision: 0,
			coreInstanceId: "core-new",
		});

		// Now the delayed pre-restart `load()` responses resolve with `core-old` rev 9 -> MUST be discarded!
		resolveStaleList({ accounts: [acctOld], revision: 9, coreInstanceId: "core-old" });
		resolveStaleOrch({
			config: {
				...useOrchestrationStore.getState().config,
				defaultCoordinator: { accountId: "acct_old_r9", modelId: "claude-sonnet-4-6" },
			},
			revision: 9,
			coreInstanceId: "core-old",
		});
		await pendingAccountsLoad;
		await pendingOrchLoad;

		expect(useAccountsStore.getState().coreInstanceId).toBe("core-new");
		expect(useAccountsStore.getState().revision).toBe(0);
		expect(useAccountsStore.getState().accounts.map(a => a.id)).toEqual(["acct_new_r9"]);

		expect(useOrchestrationStore.getState().coreInstanceId).toBe("core-new");
		expect(useOrchestrationStore.getState().revision).toBe(0);
		expect(useOrchestrationStore.getState().config.defaultCoordinator?.accountId).toBe("acct_new_r9");
	});

	it("codex R10 P2-9: discards stale in-flight mutation responses from a retired coreInstanceId in account-ops", async () => {
		const acctOld: RegisteredAccount = {
			id: "acct_mut_old",
			kind: "direct_api",
			backend: { kind: "direct_api", provider: "anthropic" },
			label: "Old Label",
			enabled: true,
			status: { state: "ready" },
			storage: { kind: "encrypted_secret" },
			cachedModels: [{ id: "claude-sonnet-4-6", name: "Sonnet", provider: "anthropic" }],
			createdAtMs: 1,
			updatedAtMs: 1,
			lastVerifiedAtMs: 1,
		};
		const acctNew: RegisteredAccount = {
			...acctOld,
			id: "acct_mut_new",
			label: "Fresh New Core Account",
		};
		let resolveStaleUpdate!: (val: { ok: boolean; account: RegisteredAccount }) => void;
		const orchSaveStarted = Promise.withResolvers<void>();
		let resolveStaleOrchSave!: (val: {
			ok: boolean;
			config: ReturnType<typeof useOrchestrationStore.getState>["config"];
			revision: number;
			coreInstanceId: string;
		}) => void;
		Reflect.set(window, "omp", {
			accounts: {
				update: () =>
					new Promise(resolve => {
						resolveStaleUpdate = resolve;
					}),
			},
			orchestration: {
				update: () =>
					new Promise(resolve => {
						resolveStaleOrchSave = resolve;
						orchSaveStarted.resolve();
					}),
			},
		});

		useAccountsStore.getState().applySnapshot({ accounts: [acctOld], revision: 9, coreInstanceId: "core-old" });
		useOrchestrationStore.getState().applySnapshot({
			config: {
				...useOrchestrationStore.getState().config,
				defaultCoordinator: { accountId: "acct_mut_old", modelId: "claude-sonnet-4-6" },
			},
			revision: 9,
			coreInstanceId: "core-old",
		});

		// Launch in-flight mutations against `core-old` rev 9.
		const pendingAcctUpdate = useAccountsStore
			.getState()
			.updateAccount({ id: "acct_mut_old", label: "Stale Rename" });
		const pendingOrchSave = useOrchestrationStore.getState().save({
			...useOrchestrationStore.getState().config,
			defaultCoordinator: { accountId: "acct_mut_old", modelId: "claude-opus-4-6" },
		});

		// Saving prepares the config asynchronously. Restart only once the update reached the old core.
		await orchSaveStarted.promise;

		useAccountsStore.getState().applySnapshot({ accounts: [acctNew], revision: 0, coreInstanceId: "core-new" });
		useOrchestrationStore.getState().applySnapshot({
			config: {
				...useOrchestrationStore.getState().config,
				defaultCoordinator: { accountId: "acct_mut_new", modelId: "claude-sonnet-4-6" },
			},
			revision: 0,
			coreInstanceId: "core-new",
		});

		// Stale mutation responses arrive from `core-old` -> MUST NOT clobber `core-new` rev 0!
		resolveStaleUpdate({ ok: true, account: { ...acctOld, label: "Stale Rename" } });
		resolveStaleOrchSave({
			ok: true,
			config: {
				...useOrchestrationStore.getState().config,
				defaultCoordinator: { accountId: "acct_mut_old", modelId: "claude-opus-4-6" },
			},
			revision: 10,
			coreInstanceId: "core-old",
		});
		await pendingAcctUpdate;
		await pendingOrchSave;

		expect(useAccountsStore.getState().coreInstanceId).toBe("core-new");
		expect(useAccountsStore.getState().revision).toBe(0);
		expect(useAccountsStore.getState().accounts.map(a => a.id)).toEqual(["acct_mut_new"]);

		expect(useOrchestrationStore.getState().coreInstanceId).toBe("core-new");
		expect(useOrchestrationStore.getState().revision).toBe(0);
		expect(useOrchestrationStore.getState().config.defaultCoordinator?.accountId).toBe("acct_mut_new");
	});
});
