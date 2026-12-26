import { parseHTML } from "linkedom";
import { act, type ReactElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { I18nProvider } from "../../../lib/i18n";
import { preloadMarkdownPipeline } from "../../../lib/markdown";
import { useMessagesStore } from "../../../stores/messages";
import { useSettingsStore } from "../../../stores/settings";
import { useUiStore } from "../../../stores/ui";
import { resetDisclosures } from "../disclosure-store";
import { ReasoningRow, reasoningDisclosureKey } from "./ReasoningRow";

beforeAll(() => preloadMarkdownPipeline());

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");

const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.Event = Event;
globals.HTMLElement = HTMLElement;
globals.Element = Element;
globals.Node = Node;
globals.IS_REACT_ACT_ENVIRONMENT = true;
globals.requestAnimationFrame = (callback: () => void) => setTimeout(callback, 0);

/** Structural stand-in for linkedom nodes, keeping tests decoupled from its types. */
interface TestElement {
	textContent: string | null;
	remove: () => void;
	querySelector: (selector: string) => TestElement | null;
	querySelectorAll: (selector: string) => TestElement[];
}

const HEADLINED_THINKING =
	"**Planning nested repository boundary insertion**\n\n**Clarifying .gitignore and commit boundaries**";

let container: TestElement;
let root: Root;

async function mount(element: ReactElement): Promise<void> {
	container = document.createElement("div") as unknown as TestElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
	await act(async () => {
		root.render(<I18nProvider>{element}</I18nProvider>);
	});
}

async function mountExpandedThinking(text: string): Promise<void> {
	useUiStore.getState().setThinkingExpanded(true);
	await mount(<ReasoningRow text={text} />);
}

const originalMatchMedia = window.matchMedia;

afterEach(async () => {
	await act(async () => {
		root.unmount();
	});
	container?.remove();
	useSettingsStore.getState().reset();
	useMessagesStore.getState().reset();
	useUiStore.getState().setThinkingExpanded(false);
	Reflect.set(window, "matchMedia", originalMatchMedia);
	vi.useRealTimers();
});

describe("ReasoningRow", () => {
	it("keeps hidden reasoning still when reduced motion is requested", async () => {
		vi.useFakeTimers();
		Reflect.set(window, "matchMedia", () => ({
			matches: true,
			addEventListener: () => {},
			removeEventListener: () => {},
		}));
		useSettingsStore.setState({ hideThinkingBlock: true });
		useMessagesStore.setState({ streamingThinking: HEADLINED_THINKING });
		await mount(<ReasoningRow live />);
		const before = container.querySelector(".omp-thinking-block--pulse")?.textContent;
		await act(async () => vi.advanceTimersByTime(3000));
		expect(container.querySelector(".omp-thinking-block--pulse")?.textContent).toBe(before);
		expect(container.textContent).toContain("Thinking");
	});

	it("renders the stock rate without treating reasoning characters as tokens", async () => {
		useMessagesStore.getState().applyEvents([{ type: "token_rate", rate: 64 }]);
		useMessagesStore.setState({ streamingThinking: HEADLINED_THINKING });
		await mount(<ReasoningRow live />);
		expect(container.querySelector(".omp-thinking-gauge")?.textContent).toContain("64");
		expect(container.querySelector(".omp-thinking-gauge")?.textContent).not.toContain("tokens");
	});
	it("renders reasoning markdown instead of literal syntax (TUI parity)", async () => {
		await mountExpandedThinking(HEADLINED_THINKING);

		const strongs = Array.from(document.querySelectorAll("strong")) as unknown as TestElement[];
		expect(strongs.length).toBe(2);
		expect(strongs[0]?.textContent).toBe("Planning nested repository boundary insertion");
		expect(container.textContent).not.toContain("**Planning");
	});

	it("keeps fenced code as a code block in raw mode", async () => {
		useSettingsStore.setState({ proseOnlyThinking: false });
		await mountExpandedThinking("Plan:\n\n```ts\nconst ok = true;\n```");

		expect(container.querySelector("code.language-typescript")).not.toBeNull();
		expect(container.textContent).toContain("const ok = true;");
	});

	it("elides fenced code to an ellipsis placeholder in prose-only mode", async () => {
		useSettingsStore.setState({ proseOnlyThinking: true });
		await mountExpandedThinking("Plan:\n\n```ts\nconst ok = true;\n```\n\nThen verify.");

		expect(container.textContent).toContain("Then verify.");
		expect(container.querySelector("code.language-ts")).toBeNull();
	});

	it("is a disclosure: it says it is open and turns its chevron", async () => {
		await mountExpandedThinking(HEADLINED_THINKING);
		const header = container.querySelector(".omp-thinking-header") as unknown as Element;
		expect(header.getAttribute("aria-expanded")).toBe("true");
		expect(header.querySelector(".omp-thinking-icon")).not.toBeNull();
		expect(header.querySelector("svg.rotate-90")).not.toBeNull();
	});

	it("heads the row Reasoning while it streams, then Thought, or Thought for its span (Orca's headline)", async () => {
		useMessagesStore.setState({ streamingThinking: HEADLINED_THINKING });
		await mount(<ReasoningRow live />);
		expect(container.querySelector(".omp-thinking-state")?.textContent).toBe("Reasoning");
		await act(async () => root.unmount());
		container.remove();

		await mount(<ReasoningRow text={HEADLINED_THINKING} />);
		expect(container.querySelector(".omp-thinking-state")?.textContent).toBe("Thought");
		expect(container.querySelector(".sr-only")?.textContent).toBe("Reasoning: ");
		await act(async () => root.unmount());
		container.remove();

		await mount(<ReasoningRow endTime={13_500} startTime={1000} text={HEADLINED_THINKING} />);
		expect(container.querySelector(".omp-thinking-state")?.textContent).toBe("Thought for 12s");
	});

	it("does not mount markdown while the live block is collapsed", async () => {
		useUiStore.getState().setThinkingExpanded(false);
		useMessagesStore.setState({ streamingThinking: HEADLINED_THINKING });
		await mount(<ReasoningRow live />);
		expect(container.querySelector(".markdown-body")).toBeNull();
		expect(container.querySelector(".omp-thinking-body")).toBeNull();
	});

	it("uses only the streaming caret as motion while visible reasoning grows", async () => {
		useUiStore.getState().setThinkingExpanded(true);
		useMessagesStore.setState({ streamingThinking: HEADLINED_THINKING });
		await mount(<ReasoningRow live />);

		expect(container.querySelector(".omp-caret")).not.toBeNull();
		expect(container.querySelector(".omp-thinking-pulse")).toBeNull();
	});

	const header = () => container.querySelector(".omp-thinking-header") as unknown as HTMLElement;
	const click = async () => {
		await act(async () => header().dispatchEvent(new window.Event("click", { bubbles: true })));
	};

	it("keeps the open state of a streaming block when its message ends (one key for the live and the saved row)", async () => {
		resetDisclosures();
		useUiStore.getState().setThinkingExpanded(false);
		useMessagesStore.setState({
			streamingMessage: { role: "assistant", content: [], timestamp: 4242 } as never,
			streamingThinking: HEADLINED_THINKING,
		});
		await mount(<ReasoningRow live />);
		await click();
		expect(header().getAttribute("aria-expanded")).toBe("true");
		await act(async () => root.unmount());
		container.remove();

		await mount(<ReasoningRow disclosureKey={reasoningDisclosureKey(4242, 0)} text={HEADLINED_THINKING} />);
		expect(header().getAttribute("aria-expanded")).toBe("true");
	});

	it("follows each change of the reasoning setting again, though the reader opened the row before", async () => {
		resetDisclosures();
		useUiStore.getState().setThinkingExpanded(false);
		await mount(<ReasoningRow disclosureKey={reasoningDisclosureKey(77, 0)} text={HEADLINED_THINKING} />);
		await click();
		expect(header().getAttribute("aria-expanded")).toBe("true");
		await act(async () => useUiStore.getState().setThinkingExpanded(true));
		expect(header().getAttribute("aria-expanded")).toBe("true");
		await act(async () => useUiStore.getState().setThinkingExpanded(false));
		expect(header().getAttribute("aria-expanded")).toBe("false");
	});
});
