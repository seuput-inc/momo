import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { RegisteredAccount } from "../../../shared/accounts";
import { DEFAULT_AGENT_BACKEND_PREF } from "../../../shared/agent-backend-channels";
import type {
	AgentCapabilities,
	BackendId,
	BackendSummary,
	DetectBackendsResponse,
	HealthCheckResponse,
	ListBackendsResponse,
	ResolveBackendResponse,
} from "../../../shared/agent-backends";
import { I18nProvider } from "../../lib/i18n";
import { useAccountsStore } from "../../stores/accounts";
import { useOrchestrationStore } from "../../stores/orchestration";
import { useSessionStore } from "../../stores/session";
import { useTabsStore } from "../../stores/tabs";
import { useUiStore } from "../../stores/ui";
import { ModelPicker } from "../dialogs/ModelPicker";
import AgentBackendsSection from "../settings/AgentBackendsSection";

const { document, window, Event, HTMLElement, Node, Element } = parseHTML("<html><body></body></html>");
const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.Event = Event;
globals.HTMLElement = HTMLElement;
globals.Node = Node;
globals.Element = Element;
globals.IS_REACT_ACT_ENVIRONMENT = true;

const CAPS: AgentCapabilities = {
	streamingText: true,
	streamingThinking: true,
	structuredToolCalls: true,
	toolApprovals: true,
	midTurnSteer: true,
	interrupt: true,
	resume: true,
	idleHibernation: true,
	mcpBridge: true,
	builtInToolLoop: false,
	requiresExternalCli: true,
};

const CLAUDE_ID: BackendId = { kind: "provider_cli", provider: "claude_code" };
const DIRECT_ID: BackendId = { kind: "direct_api", provider: "anthropic" };
const OMP_ID: BackendId = { kind: "omp" };

const BACKENDS: BackendSummary[] = [
	{
		backend: CLAUDE_ID,
		kind: "provider_cli",
		name: "claude_code",
		displayName: "Claude Code",
		status: "available",
		available: true,
		source: "user_install",
		executablePath: "/usr/local/bin/claude",
		version: "2.1.0",
		authReadiness: "managed_by_cli",
		capabilities: CAPS,
	},
	{
		backend: OMP_ID,
		kind: "omp",
		name: "omp",
		displayName: "OMP",
		status: "missing",
		available: false,
		authReadiness: "unknown",
		capabilities: CAPS,
	},
	{
		backend: DIRECT_ID,
		kind: "direct_api",
		name: "anthropic",
		displayName: "Anthropic API",
		status: "available",
		available: true,
		source: "environment_credentials",
		authReadiness: "ready",
		capabilities: { ...CAPS, builtInToolLoop: true, requiresExternalCli: false },
	},
];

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
	useUiStore.setState({ modelPickerOpen: false, destination: "session", settingsTab: "general" });
	useSessionStore.setState({ isStreaming: false });
});

function installMockOmp() {
	const list = vi.fn(
		async (): Promise<ListBackendsResponse> => ({
			backends: BACKENDS,
			availableCount: 2,
			defaultPreferenceOrder: [CLAUDE_ID, OMP_ID, DIRECT_ID],
		}),
	);
	const detect = vi.fn(
		async (): Promise<DetectBackendsResponse> => ({
			backends: BACKENDS,
			availableCount: 2,
			scannedAtMs: 1_760_000_000_000,
		}),
	);
	const resolve = vi.fn(
		async (req?: { preferred?: BackendId }): Promise<ResolveBackendResponse> => ({
			backend: req?.preferred ?? CLAUDE_ID,
			kind: (req?.preferred ?? CLAUDE_ID).kind,
			fallbackUsed: false,
			capabilities: CAPS,
			skipped: [],
		}),
	);
	const healthCheck = vi.fn(
		async (backend: BackendId): Promise<HealthCheckResponse> => ({
			backend,
			kind: backend.kind,
			healthy: true,
			status: "healthy",
			installStatus: "available",
			authReadiness: backend.kind === "direct_api" ? "ready" : "managed_by_cli",
			version: "2.1.0",
			checkedAtMs: 1_760_000_001_000,
		}),
	);
	const prefsGet = vi.fn(async () => CLAUDE_ID);
	const prefsSet = vi.fn(async () => {});
	const setTabBackend = vi.fn(async () => true);

	Reflect.set(window, "omp", {
		agentBackends: { list, detect, resolve, healthCheck },
		prefs: { get: prefsGet, set: prefsSet },
		tabs: { setBackend: setTabBackend },
	});
	return { list, detect, resolve, healthCheck, prefsGet, prefsSet, setTabBackend };
}

describe("Stage 3B UI IPC wiring", () => {
	it("wires AgentBackendsSection to list, detect, healthCheck, and default preference persistence", async () => {
		const mocks = installMockOmp();
		container = document.createElement("div") as unknown as HTMLElement;
		document.body.appendChild(container as never);
		root = createRoot(container as unknown as Element);

		await act(async () => {
			root?.render(
				<I18nProvider>
					<AgentBackendsSection />
				</I18nProvider>,
			);
		});
		await act(async () => {});

		expect(mocks.list).toHaveBeenCalledTimes(1);
		expect(mocks.prefsGet).toHaveBeenCalledWith(DEFAULT_AGENT_BACKEND_PREF);
		expect(container.querySelectorAll("[data-backend-row]").length).toBe(3);

		// Click Detect button
		const detectBtn = container.querySelector("[data-detect-backends-btn]") as HTMLButtonElement | null;
		expect(detectBtn).not.toBeNull();
		await act(async () => {
			detectBtn?.click();
		});
		expect(mocks.detect).toHaveBeenCalledWith({ probeVersions: true });

		// Click Health Check on Direct API row
		const healthBtn = container.querySelector('[data-backend-health-btn="anthropic"]') as HTMLButtonElement | null;
		expect(healthBtn).not.toBeNull();
		await act(async () => {
			healthBtn?.click();
		});
		expect(mocks.healthCheck).toHaveBeenCalledWith(DIRECT_ID);

		// Click Set Default on Direct API row
		const defaultBtn = container.querySelector(
			'[data-backend-select-default="anthropic"]',
		) as HTMLButtonElement | null;
		expect(defaultBtn).not.toBeNull();
		await act(async () => {
			defaultBtn?.click();
		});
		expect(mocks.prefsSet).toHaveBeenCalledWith(DEFAULT_AGENT_BACKEND_PREF, DIRECT_ID);
	});

	it("wires unified Coordinator ModelPicker to registered accounts and atomic tabs.setSelection", async () => {
		const sampleAccounts: RegisteredAccount[] = [
			{
				id: "acct_claude_1",
				kind: "provider_cli",
				backend: CLAUDE_ID,
				label: "Claude Personal",
				enabled: true,
				identity: { email: "personal@example.com" },
				storage: { kind: "managed_cli_home", isolated: true },
				customBaseUrl: null,
				cachedModels: [
					{
						id: "claude-sonnet-4-6",
						name: "Claude Sonnet 4.6",
						provider: "anthropic",
						reasoning: true,
						contextWindow: 200_000,
					},
				],
				status: { state: "ready" },
				createdAtMs: 1,
				updatedAtMs: 1,
				lastVerifiedAtMs: 1,
			},
			{
				id: "acct_api_1",
				kind: "direct_api",
				backend: DIRECT_ID,
				label: "Anthropic Work API",
				enabled: true,
				identity: null,
				storage: { kind: "encrypted_secret" },
				customBaseUrl: null,
				cachedModels: [
					{
						id: "claude-opus-4-6",
						name: "Claude Opus 4.6",
						provider: "anthropic",
						reasoning: true,
						contextWindow: 200_000,
					},
				],
				status: { state: "ready" },
				createdAtMs: 2,
				updatedAtMs: 2,
				lastVerifiedAtMs: 2,
			},
		];
		const listAccounts = vi.fn(async () => ({ accounts: sampleAccounts, revision: 1 }));
		const getOrch = vi.fn(async () => ({
			config: {
				defaultCoordinator: { accountId: "acct_claude_1", modelId: "claude-sonnet-4-6", subProvider: null },
				worker: null,
				review: null,
				fastHelper: null,
				fallback: { enabled: false, triggers: [], defaultChain: [], roleChains: {} },
			},
			revision: 1,
		}));
		const setSelection = vi.fn(async () => ({ ok: true, error: null }));

		Reflect.set(window, "omp", {
			accounts: { list: listAccounts },
			orchestration: { get: getOrch },
			tabs: { setSelection },
		});

		useTabsStore.setState({
			activeTabId: "tab-42",
			tabs: [
				{
					id: "tab-42",
					cwd: "/repo",
					status: "ready",
					kind: "agent",
					backend: CLAUDE_ID,
					unreadDone: false,
				},
			],
		});
		useUiStore.setState({ modelPickerOpen: true });

		container = document.createElement("div") as unknown as HTMLElement;
		document.body.appendChild(container as never);
		root = createRoot(container as unknown as Element);

		await act(async () => {
			root?.render(
				<I18nProvider>
					<ModelPicker />
				</I18nProvider>,
			);
		});
		await vi.waitFor(() => {
			expect(listAccounts).toHaveBeenCalledTimes(1);
			expect(document.body.querySelector("[data-coordinator-model-picker]")).not.toBeNull();
		});
		// One provider tab per account backend; the tab's own backend opens first and lists only its models.
		const providerTabs = [
			...document.body.querySelectorAll("[data-model-provider-tabs] [role=tab]"),
		] as HTMLElement[];
		expect(providerTabs.map(tab => tab.getAttribute("data-tab-id"))).toEqual([
			"provider_cli:claude_code",
			"direct_api:anthropic",
		]);
		const selectedTab = () =>
			document.body.querySelector("[data-model-provider-tabs] [aria-selected=true]")?.getAttribute("data-tab-id");
		expect(selectedTab()).toBe("provider_cli:claude_code");
		const accountsShown = () =>
			[...document.body.querySelectorAll("[data-model-option]")].map(option =>
				option.getAttribute("data-model-account-id"),
			);
		expect(accountsShown()).toEqual(["acct_claude_1"]);

		// Switch to the Anthropic Work API tab, then pick its model option
		await act(async () => document.body.querySelector<HTMLElement>('[data-tab-id="direct_api:anthropic"]')?.click());
		expect(selectedTab()).toBe("direct_api:anthropic");
		expect(accountsShown()).toEqual(["acct_api_1"]);
		const apiOption = document.body.querySelector('[data-model-account-id="acct_api_1"]') as HTMLButtonElement | null;
		expect(apiOption).not.toBeNull();
		await act(async () => {
			apiOption?.click();
		});

		expect(setSelection).toHaveBeenCalledWith({
			tabId: "tab-42",
			accountId: "acct_api_1",
			modelId: "claude-opus-4-6",
			subProvider: null,
		});
		expect(useAccountsStore.getState().selectionByTab["tab-42"]).toEqual({
			accountId: "acct_api_1",
			modelId: "claude-opus-4-6",
			subProvider: null,
		});
	});
});
