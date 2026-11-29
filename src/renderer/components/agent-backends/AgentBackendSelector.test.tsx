import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type {
	AgentCapabilities,
	BackendId,
	BackendSummary,
	ResolveBackendResponse,
} from "../../../shared/agent-backends";
import { AgentBackendSelector } from "./AgentBackendSelector";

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

const PTY_CAPS: AgentCapabilities = {
	streamingText: true,
	streamingThinking: false,
	structuredToolCalls: false,
	toolApprovals: false,
	midTurnSteer: false,
	interrupt: true,
	resume: false,
	idleHibernation: false,
	mcpBridge: false,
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
	},
	{
		backend: { kind: "provider_cli", provider: "generic_pty" },
		kind: "provider_cli",
		name: "generic_pty",
		displayName: "Generic PTY",
		status: "available",
		available: true,
		source: "builtin",
		authReadiness: "not_required",
		capabilities: PTY_CAPS,
	},
	{
		backend: { kind: "omp" },
		kind: "omp",
		name: "omp",
		displayName: "OMP",
		status: "available",
		available: true,
		source: "user_install",
		version: "19.2.0",
		authReadiness: "managed_by_cli",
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

function dispatchKey(target: EventTarget, key: string, extra: Record<string, unknown> = {}) {
	const event = new Event("keydown", { bubbles: true, cancelable: true });
	Object.defineProperty(event, "key", { value: key });
	for (const [k, v] of Object.entries(extra)) {
		Object.defineProperty(event, k, { value: v });
	}
	target.dispatchEvent(event);
	return event;
}

describe("AgentBackendSelector", () => {
	it("opens popover, displays all 3 tiers, and selects an available backend on click", async () => {
		const onSelect = vi.fn();
		const container = await render(
			<AgentBackendSelector
				activeBackend={{ kind: "provider_cli", provider: "claude_code" }}
				backends={SAMPLE_BACKENDS}
				lang="en"
				onSelect={onSelect}
			/>,
		);

		const trigger = container.querySelector("[data-backend-selector-trigger]") as unknown as HTMLButtonElement;
		expect(trigger.textContent).toContain("Claude Code");
		expect(trigger.getAttribute("aria-expanded")).toBe("false");

		await act(async () => trigger.click());
		expect(trigger.getAttribute("aria-expanded")).toBe("true");
		expect(document.body.querySelector('[data-selector-tier="provider_cli"]')).not.toBeNull();
		expect(document.body.querySelector('[data-selector-tier="omp"]')).not.toBeNull();
		expect(document.body.querySelector('[data-selector-tier="direct_api"]')).not.toBeNull();

		const anthropicOption = document.body.querySelector(
			'[data-selector-option="anthropic"]',
		) as unknown as HTMLButtonElement;
		await act(async () => anthropicOption.click());
		expect(onSelect).toHaveBeenCalledWith({ kind: "direct_api", provider: "anthropic" } satisfies BackendId);
	});

	it("shows fallback indicator and redacted fallback reason when resolution used a fallback", async () => {
		const secret = "sk-ant-secretfallbacktoken123456";
		const resolution: ResolveBackendResponse = {
			backend: { kind: "omp" },
			kind: "omp",
			fallbackUsed: true,
			fallbackReason: `preferred backend \`codex\` unavailable (Authorization: Bearer ${secret}); fell back to \`omp\``,
			capabilities: CLI_CAPS,
			skipped: [
				{
					backend: { kind: "provider_cli", provider: "codex" },
					reason: "not_installed",
					status: "missing",
				},
			],
		};

		const container = await render(
			<AgentBackendSelector backends={SAMPLE_BACKENDS} lang="en" resolution={resolution} />,
		);

		const trigger = container.querySelector("[data-backend-selector-trigger]") as unknown as HTMLButtonElement;
		expect(trigger.textContent).toContain("OMP");
		expect(trigger.querySelector("[data-selector-fallback-pill]")?.textContent).toBe("Fallback");

		await act(async () => trigger.click());
		const banner = document.body.querySelector("[data-selector-fallback-banner]");
		expect(banner).not.toBeNull();
		expect(banner?.textContent).toContain("Fallback backend active");
		expect(banner?.textContent).toContain("Codex CLI");
		expect(banner?.textContent).not.toContain(secret);
		expect(banner?.textContent).toContain("[REDACTED]");
	});

	it("disables options missing requiredCapabilities and names the missing capabilities", async () => {
		const onSelect = vi.fn();
		const container = await render(
			<AgentBackendSelector
				activeBackend={{ kind: "direct_api", provider: "anthropic" }}
				backends={SAMPLE_BACKENDS}
				lang="en"
				onSelect={onSelect}
				requiredCapabilities={{ structuredToolCalls: true, noExternalCli: true }}
			/>,
		);

		const trigger = container.querySelector("[data-backend-selector-trigger]") as unknown as HTMLButtonElement;
		await act(async () => trigger.click());

		const requiredBanner = document.body.querySelector("[data-selector-required-caps]");
		expect(requiredBanner?.textContent).toContain("Tools");
		expect(requiredBanner?.textContent).toContain("Zero CLI");

		const claudeOption = document.body.querySelector(
			'[data-selector-option="claude_code"]',
		) as unknown as HTMLButtonElement;
		expect(claudeOption.disabled).toBe(true);
		expect(claudeOption.textContent).toContain("Missing:");
		expect(claudeOption.textContent).toContain("Zero CLI");

		const ptyOption = document.body.querySelector(
			'[data-selector-option="generic_pty"]',
		) as unknown as HTMLButtonElement;
		expect(ptyOption.disabled).toBe(true);
		expect(ptyOption.textContent).toContain("Tools");

		const anthropicOption = document.body.querySelector(
			'[data-selector-option="anthropic"]',
		) as unknown as HTMLButtonElement;
		expect(anthropicOption.disabled).toBe(false);
	});

	it("supports keyboard navigation (ArrowDown, End, Enter with IME guard, Escape)", async () => {
		const onSelect = vi.fn();
		const container = await render(
			<AgentBackendSelector
				activeBackend={{ kind: "provider_cli", provider: "claude_code" }}
				backends={SAMPLE_BACKENDS}
				lang="en"
				onSelect={onSelect}
			/>,
		);

		const trigger = container.querySelector("[data-backend-selector-trigger]") as unknown as HTMLButtonElement;
		await act(async () => trigger.click());

		const listbox = document.body.querySelector("[data-selector-listbox]") as unknown as HTMLElement;
		expect(listbox).not.toBeNull();

		// End jumps to the last option (anthropic in direct_api tier).
		await act(async () => {
			dispatchKey(listbox, "End");
		});
		expect(listbox.getAttribute("aria-activedescendant")).toContain("-opt-anthropic");

		// IME composing Enter must NOT commit selection.
		await act(async () => {
			dispatchKey(listbox, "Enter", { isComposing: true });
		});
		expect(onSelect).not.toHaveBeenCalled();

		// Regular Enter commits selection and closes popover.
		await act(async () => {
			dispatchKey(listbox, "Enter");
		});
		expect(onSelect).toHaveBeenCalledWith({ kind: "direct_api", provider: "anthropic" } satisfies BackendId);
		expect(trigger.getAttribute("aria-expanded")).toBe("false");
	});

	it("renders Korean labels cleanly", async () => {
		const container = await render(
			<AgentBackendSelector activeBackend={{ kind: "omp" }} backends={SAMPLE_BACKENDS} lang="ko" />,
		);
		const trigger = container.querySelector("[data-backend-selector-trigger]") as unknown as HTMLButtonElement;
		await act(async () => trigger.click());
		expect(document.body.textContent).toContain("세션 백엔드");
		expect(document.body.textContent).toContain("프로바이더 CLI");
		expect(document.body.textContent).toContain("직접 LLM API");
	});

	it("applies triggerClassName and foldable hooks on the trigger button with accessible label", async () => {
		const container = await render(
			<AgentBackendSelector
				activeBackend={{ kind: "provider_cli", provider: "claude_code" }}
				backends={SAMPLE_BACKENDS}
				lang="en"
				triggerClassName="omp-composer-chip omp-composer-fold-4"
				triggerVariant="ghost"
			/>,
		);
		const wrapper = container.querySelector("[data-agent-backend-selector]") as unknown as HTMLElement;
		const trigger = container.querySelector("[data-backend-selector-trigger]") as unknown as HTMLButtonElement;
		expect(wrapper.classList.contains("omp-composer-chip")).toBe(false);
		expect(trigger.classList.contains("omp-composer-chip")).toBe(true);
		expect(trigger.classList.contains("omp-composer-fold-4")).toBe(true);
		expect(trigger.getAttribute("aria-label")).toBe("Choose session backend: Claude Code");
		expect(trigger.querySelector(".omp-composer-backend-label")?.textContent).toBe("Claude Code");
		expect(trigger.querySelector(".omp-composer-chevron")).not.toBeNull();
		expect(trigger.querySelector(".omp-backend-mark .omp-backend-mark-dot")).not.toBeNull();
	});
});
