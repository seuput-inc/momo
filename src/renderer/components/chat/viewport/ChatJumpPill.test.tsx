import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { AgentMessage } from "../../../../shared/rpc-types";
import { I18nProvider } from "../../../lib/i18n";
import { readStyles } from "../../../styles/stylesheet-test-source";
import type { Row } from "../chat-stream-utils";
import { ChatJumpPill } from "./ChatJumpPill";
import { countUnseenRowsSince } from "./new-rows";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Element,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
});

let container: HTMLElement | undefined;
let root: Root | undefined;

async function renderPill(props: Parameters<typeof ChatJumpPill>[0]) {
	container = document.createElement("div");
	document.body.appendChild(container);
	root = createRoot(container as unknown as Element);
	await act(async () => {
		root?.render(
			<I18nProvider>
				<ChatJumpPill {...props} />
			</I18nProvider>,
		);
	});
	return container.querySelector<HTMLButtonElement>("[data-jump-to-latest]")!;
}

afterEach(async () => {
	if (root) await act(async () => root?.unmount());
	root = undefined;
	container?.remove();
	container = undefined;
	document.body.innerHTML = "";
});

describe("ChatJumpPill", () => {
	it("hides itself from tab order and AT when pinned to the live edge", async () => {
		const btn = await renderPill({ pinned: true, unreadCount: 0 });
		expect(btn.getAttribute("aria-hidden")).toBe("true");
		expect(btn.getAttribute("tabindex")).toBe("-1");
		expect(btn.getAttribute("data-has-unread")).toBeNull();
	});

	it("renders unread count badge and dot when new rows arrive while unpinned", async () => {
		const onClick = vi.fn();
		const btn = await renderPill({ pinned: false, unreadCount: 3, streaming: true, onClick });
		expect(btn.getAttribute("aria-hidden")).toBeNull();
		expect(btn.getAttribute("tabindex")).toBe("0");
		expect(btn.getAttribute("data-has-unread")).toBe("true");
		expect(btn.getAttribute("aria-label")).toContain("+3");
		expect(btn.querySelector("[data-jump-unread-count]")?.textContent).toContain("+3");
		expect(btn.querySelector("[data-jump-unread-dot]")?.classList.contains("is-streaming")).toBe(true);

		const mousedown = new Event("mousedown", { bubbles: true, cancelable: true });
		await act(async () => btn.dispatchEvent(mousedown));
		expect(mousedown.defaultPrevented).toBe(true);

		await act(async () => btn.dispatchEvent(new Event("click", { bubbles: true })));
		expect(onClick).toHaveBeenCalledTimes(1);
	});

	it("paints an opaque popover surface without translucent glass so underlying text never bleeds through (#108)", async () => {
		const btn = await renderPill({ pinned: false, unreadCount: 0 });
		expect(btn.className).not.toContain("omp-floating");
		expect(btn.className).toContain("bg-(--sc-surface-popover)");
		expect(btn.className).toContain("border-(--sc-line-strong)");
		const stylesheet = readStyles("components");
		const start = stylesheet.indexOf("\n[data-jump-to-latest] {");
		const block = start < 0 ? "" : stylesheet.slice(start, stylesheet.indexOf("}", start));
		expect(block).toContain("background: var(--sc-surface-popover)");
		expect(block).toContain("box-shadow: var(--sc-shadow-sm), var(--sc-shadow-md)");
	});
});

describe("countUnseenRowsSince", () => {
	const msg = (role: "user" | "assistant", text: string): Row => ({
		kind: "message",
		message: { role, content: text, timestamp: 1 } as AgentMessage,
	});

	it("counts only finalized conversational rows arriving after sinceKey", () => {
		const rows: Row[] = [
			msg("user", "first"),
			msg("assistant", "reply 1"),
			msg("user", "second"),
			msg("assistant", "reply 2"),
			{ kind: "pending" },
		];
		const keys = ["r0", "r1", "r2", "r3", "r4"];
		expect(countUnseenRowsSince(rows, keys, "r1")).toBe(2);
		expect(countUnseenRowsSince(rows, keys, "r3")).toBe(0);
		expect(countUnseenRowsSince(rows, keys, undefined)).toBe(0);
		expect(countUnseenRowsSince(rows, keys, "missing")).toBe(0);
	});
});
