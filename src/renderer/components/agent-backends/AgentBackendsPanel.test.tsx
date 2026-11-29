import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { AgentCapabilities, BackendId, BackendSummary, HealthCheckResponse } from "../../../shared/agent-backends";
import { formalEnding, HEDGED_PARTICLE, KO_GLOSSARY } from "../../locales/ko-glossary";
import { AgentBackendsPanel } from "./AgentBackendsPanel";
import { AGENT_BACKENDS_COPY } from "./copy";

const { document, window, Event, HTMLElement, Node, Element } = parseHTML("<html><body></body></html>");
const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.Event = Event;
globals.HTMLElement = HTMLElement;
globals.Node = Node;
globals.Element = Element;
globals.IS_REACT_ACT_ENVIRONMENT = true;

const CLI_CAPS: AgentCapabilities = {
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

const DIRECT_CAPS: AgentCapabilities = {
	...CLI_CAPS,
	builtInToolLoop: true,
	requiresExternalCli: false,
};

const SAMPLE_BACKENDS: BackendSummary[] = [
	{
		backend: { kind: "provider_cli", provider: "claude_code" },
		kind: "provider_cli",
		name: "claude_code",
		displayName: "Claude Code",
		status: "available",
		available: true,
		source: "user_install",
		executablePath: "/usr/local/bin/claude",
		version: "2.1.0",
		authReadiness: "managed_by_cli",
		capabilities: CLI_CAPS,
	},
	{
		backend: { kind: "provider_cli", provider: "codex" },
		kind: "provider_cli",
		name: "codex",
		displayName: "Codex CLI",
		status: "missing",
		available: false,
		authReadiness: "unknown",
		capabilities: CLI_CAPS,
		detail: "codex not found on PATH",
	},
	{
		backend: { kind: "provider_cli", provider: "antigravity" },
		kind: "provider_cli",
		name: "antigravity",
		displayName: "Antigravity CLI",
		status: "available",
		available: true,
		source: "managed_copy",
		executablePath: "/opt/momo/bin/agy",
		version: "0.9.1",
		authReadiness: "managed_by_cli",
		capabilities: CLI_CAPS,
	},
	{
		backend: { kind: "omp" },
		kind: "omp",
		name: "omp",
		displayName: "OMP",
		status: "missing",
		available: false,
		authReadiness: "unknown",
		capabilities: CLI_CAPS,
	},
	{
		backend: { kind: "direct_api", provider: "anthropic" },
		kind: "direct_api",
		name: "anthropic",
		displayName: "Anthropic API",
		status: "available",
		available: true,
		source: "environment_credentials",
		authReadiness: "ready",
		capabilities: DIRECT_CAPS,
	},
	{
		backend: { kind: "direct_api", provider: "open_ai" },
		kind: "direct_api",
		name: "openai",
		displayName: "OpenAI API",
		status: "unauthenticated",
		available: false,
		authReadiness: "missing_credentials",
		capabilities: DIRECT_CAPS,
		detail: "OPENAI_API_KEY not set",
	},
];

let root: Root | undefined;

afterEach(async () => {
	await act(async () => root?.unmount());
	document.body.innerHTML = "";
});

async function render(node: React.ReactNode) {
	const container = document.createElement("div");
	document.body.appendChild(container);
	root = createRoot(container as unknown as Element);
	await act(async () => {
		root?.render(node);
	});
	return container;
}

describe("AgentBackendsPanel", () => {
	it("renders all 3 backend tiers with badges, versions, paths, and capability pills", async () => {
		const container = await render(
			<AgentBackendsPanel
				backends={SAMPLE_BACKENDS}
				defaultBackend={{ kind: "provider_cli", provider: "claude_code" }}
				lang="en"
				scannedAtMs={1_795_000_000_000}
			/>,
		);

		expect(container.querySelector('[data-backend-tier="provider_cli"]')).not.toBeNull();
		expect(container.querySelector('[data-backend-tier="omp"]')).not.toBeNull();
		expect(container.querySelector('[data-backend-tier="direct_api"]')).not.toBeNull();
		expect(container.querySelector("[data-available-summary]")?.textContent).toBe("3 of 6 ready");

		const claudeRow = container.querySelector('[data-backend-key="claude_code"]');
		expect(claudeRow?.textContent).toContain("Claude Code");
		expect(claudeRow?.textContent).toContain("v2.1.0");
		expect(claudeRow?.textContent).toContain("Default");
		expect(claudeRow?.textContent).toContain("User install");
		expect(claudeRow?.textContent).toContain("CLI sign-in");
		expect(claudeRow?.querySelector('[data-capability="streaming_text"]')).not.toBeNull();
		expect(claudeRow?.querySelector('[data-capability="structured_tool_calls"]')).not.toBeNull();
		expect(claudeRow?.querySelector('[data-capability="resume"]')).not.toBeNull();
		expect(claudeRow?.querySelector('[data-capability="idle_hibernation"]')).not.toBeNull();

		const anthropicRow = container.querySelector('[data-backend-key="anthropic"]');
		expect(anthropicRow?.querySelector('[data-capability="no_external_cli"]')).not.toBeNull();
	});

	it("invokes onDetect, onHealthCheck, and onSelectDefault and displays inline health-check output", async () => {
		const onDetect = vi.fn();
		const onHealthCheck = vi.fn();
		const onSelectDefault = vi.fn();
		const healthByBackend: Record<string, HealthCheckResponse> = {
			anthropic: {
				backend: { kind: "direct_api", provider: "anthropic" },
				kind: "direct_api",
				healthy: true,
				status: "healthy",
				installStatus: "available",
				authReadiness: "ready",
				detail: "API key verified",
				checkedAtMs: 1_795_000_000_500,
			},
		};

		const container = await render(
			<AgentBackendsPanel
				backends={SAMPLE_BACKENDS}
				defaultBackend={{ kind: "provider_cli", provider: "claude_code" }}
				healthByBackend={healthByBackend}
				lang="en"
				onDetect={onDetect}
				onHealthCheck={onHealthCheck}
				onSelectDefault={onSelectDefault}
			/>,
		);

		const detectBtn = container.querySelector("[data-detect-backends-btn]") as unknown as HTMLButtonElement;
		await act(async () => detectBtn.click());
		expect(onDetect).toHaveBeenCalledTimes(1);

		const healthBtn = container.querySelector(
			'[data-backend-health-btn="anthropic"]',
		) as unknown as HTMLButtonElement;
		await act(async () => healthBtn.click());
		expect(onHealthCheck).toHaveBeenCalledWith({ kind: "direct_api", provider: "anthropic" } satisfies BackendId);

		const selectBtn = container.querySelector(
			'[data-backend-select-default="anthropic"]',
		) as unknown as HTMLButtonElement;
		await act(async () => selectBtn.click());
		expect(onSelectDefault).toHaveBeenCalledWith({ kind: "direct_api", provider: "anthropic" } satisfies BackendId);

		// Unavailable backend button explains why it cannot be selected and does not fire callback.
		const disabledSelect = container.querySelector(
			'[data-backend-select-default="codex"]',
		) as unknown as HTMLButtonElement;
		expect(disabledSelect.getAttribute("aria-disabled")).toBe("true");
		await act(async () => disabledSelect.click());
		expect(onSelectDefault).toHaveBeenCalledTimes(1);

		// Health result detail renders cleanly.
		const anthropicRow = container.querySelector('[data-backend-key="anthropic"]');
		expect(anthropicRow?.textContent).toContain("Healthy");
		expect(anthropicRow?.textContent).toContain("API key verified");
	});

	it("filters backends by capability chips and resets cleanly", async () => {
		const container = await render(<AgentBackendsPanel backends={SAMPLE_BACKENDS} lang="en" />);
		expect(container.querySelectorAll("[data-backend-row]").length).toBe(6);

		const zeroCliChip = container.querySelector(
			'[data-filter-capability="no_external_cli"]',
		) as unknown as HTMLButtonElement;
		await act(async () => zeroCliChip.click());

		const visibleKeys = [...container.querySelectorAll("[data-backend-row]")].map(el =>
			el.getAttribute("data-backend-key"),
		);
		expect(visibleKeys).toEqual(["anthropic", "openai"]);

		const clearBtn = container.querySelector("[data-clear-filters]") as unknown as HTMLButtonElement;
		await act(async () => clearBtn.click());
		expect(container.querySelectorAll("[data-backend-row]").length).toBe(6);
	});

	it("redacts raw secrets from backend details, health outputs, and error banners", async () => {
		const secret = "sk-ant-api03-never-render-in-dom-123456";
		const bearerSecret = "sk-proj-secretbearervalue999999";
		const dirtyBackends: BackendSummary[] = [
			{
				...SAMPLE_BACKENDS[0]!,
				detail: `Authorization: Bearer ${bearerSecret}`,
			},
		];

		const container = await render(
			<AgentBackendsPanel backends={dirtyBackends} error={`Probe failed with x-api-key: ${secret}`} lang="en" />,
		);

		const text = container.textContent ?? "";
		expect(text).not.toContain(secret);
		expect(text).not.toContain(bearerSecret);
		expect(text).toContain("[REDACTED]");
	});

	it("renders clean Korean copy compliant with ko-glossary and 해요체", async () => {
		const container = await render(<AgentBackendsPanel backends={SAMPLE_BACKENDS} lang="ko" />);
		expect(container.textContent).toContain("에이전트 백엔드");
		expect(container.textContent).toContain("프로바이더 CLI");
		expect(container.textContent).toContain("OMP (선택 어댑터)");
		expect(container.textContent).toContain("직접 LLM API");

		// Walk every Korean string in copy.ts against repo glossary + 해요체 + hedged-particle rules.
		const koStrings: string[] = [];
		const collect = (value: unknown) => {
			if (typeof value === "string") {
				koStrings.push(value);
			} else if (typeof value === "function") {
				const sample = value.length === 2 ? value(1, 3) : value("12:00");
				if (typeof sample === "string") koStrings.push(sample);
			} else if (value && typeof value === "object") {
				for (const item of Object.values(value)) collect(item);
			}
		};
		collect(AGENT_BACKENDS_COPY.ko);

		for (const text of koStrings) {
			expect(formalEnding(text), `해요체 violation in "${text}"`).toBeNull();
			expect(HEDGED_PARTICLE.test(text), `hedged particle in "${text}"`).toBe(false);
			for (const rule of KO_GLOSSARY) {
				expect(rule.avoid.test(text), `ko-glossary violation (${rule.term}) in "${text}"`).toBe(false);
			}
		}
	});
});
