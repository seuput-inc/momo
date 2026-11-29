import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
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
import { useTabsStore } from "../../stores/tabs";
import ComposerBackendSelector from "../layout/composer/ComposerBackendSelector";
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

	it("wires ComposerBackendSelector to list, resolve, per-tab setBackend, and preference persistence", async () => {
		const mocks = installMockOmp();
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
		container = document.createElement("div") as unknown as HTMLElement;
		document.body.appendChild(container as never);
		root = createRoot(container as unknown as Element);

		await act(async () => {
			root?.render(
				<I18nProvider>
					<ComposerBackendSelector />
				</I18nProvider>,
			);
		});
		await act(async () => {});

		expect(mocks.list).toHaveBeenCalledTimes(1);
		expect(mocks.resolve).toHaveBeenCalledWith({
			preferred: CLAUDE_ID,
			requireInstalled: true,
			allowFallback: true,
		});

		const trigger = container.querySelector("[data-backend-selector-trigger]") as HTMLButtonElement | null;
		expect(trigger).not.toBeNull();
		expect(trigger?.textContent).toContain("Claude Code");
		expect(trigger?.classList.contains("omp-composer-fold-4")).toBe(true);
		expect(trigger?.getAttribute("aria-label")).toContain("Claude Code");

		// Open popover and choose Anthropic Direct API
		await act(async () => {
			trigger?.click();
		});
		const directOption = document.body.querySelector(
			'[data-selector-option="anthropic"]',
		) as HTMLButtonElement | null;
		expect(directOption).not.toBeNull();
		await act(async () => {
			directOption?.click();
		});

		expect(mocks.resolve).toHaveBeenLastCalledWith({
			preferred: DIRECT_ID,
			requireInstalled: true,
			allowFallback: true,
		});
		expect(mocks.setTabBackend).toHaveBeenCalledWith("tab-42", DIRECT_ID);
		expect(mocks.prefsSet).toHaveBeenCalledWith(DEFAULT_AGENT_BACKEND_PREF, DIRECT_ID);
	});
});
