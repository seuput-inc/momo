/**
 * RepositoryChanges refresh contract (linkedom, same pattern as
 * QueuePanel.test.tsx): the header refresh re-reads the checkout WITHOUT
 * wiping the file list. A reload is not an initial load — if the second read
 * fails, the rows that loaded successfully stay on screen under the error,
 * instead of the panel collapsing to "Loading" and then nothing.
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import { afterEach, describe, expect, it, type Mock, vi } from "vitest";
import type { RpcGitChanges, RpcGitDiff, RpcResponse } from "../../../shared/rpc-types";
import { I18nProvider } from "../../lib/i18n";
import { createTabRpc, type TabRpc } from "../../lib/tab-rpc";
import { useReviewNotesStore } from "../../stores/review-notes";
import { setFocusedSessionRuntime } from "../../stores/session-runtime-context";
import { type SessionTab, useTabsStore } from "../../stores/tabs";
import { flushTimeout as flush } from "../../test-support/clock";
import { createDomRoot, dispatch, mountWithI18n } from "../../test-support/dom-fixture";
import { RepositoryChanges } from "./RepositoryChanges";
import { CombinedDiff } from "./scm/CombinedDiff";

// What the panel last read of this checkout (lib/last-read.ts): a test seeds it; nothing is written back, so the
// polling tests below count only the panel's own timers.
const lastReads = vi.hoisted(() => ({ value: undefined as unknown }));
vi.mock("../../lib/last-read", () => ({ lastRead: () => lastReads.value, rememberRead: () => {} }));

const { document, window, Event, HTMLElement, Node } = parseHTML("<html><body></body></html>");
const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.Event = Event;
globals.HTMLElement = HTMLElement;
globals.Node = Node;
globals.IS_REACT_ACT_ENVIRONMENT = true;

const { createRoot } = await import("react-dom/client");

interface TestElement {
	disabled: boolean;
	textContent: string | null;
	remove: () => void;
	dispatchEvent: (event: object) => boolean;
	getAttribute: (name: string) => string | null;
}

function changes(...paths: string[]): RpcGitChanges {
	return {
		isRepo: true,
		root: "/work",
		base: "main",
		files: paths.map(path => ({ path, status: "M" })),
		truncated: false,
	};
}

let getGitChanges: Mock<() => Promise<unknown>>;
let getGitFingerprint: Mock<(root?: string) => Promise<unknown>>;
/** What the next fingerprint poll answers; a test moves it to say "the checkout changed". */
let fingerprint = "fp-1";

function installMockOmp(next: () => Promise<unknown>, extra: object = {}): void {
	getGitChanges = vi.fn(next);
	fingerprint = "fp-1";
	getGitFingerprint = vi.fn(async () => ({ success: true, data: { fingerprint } }));
	Object.assign(window, { omp: { rpc: { getGitChanges, getGitFingerprint, ...extra } } });
}

let root: ReturnType<typeof createRoot>;
let container: HTMLElement;

function mount(): Promise<void> {
	({ root, container } = createDomRoot(document, createRoot));
	return mountWithI18n(root, <RepositoryChanges />);
}

function queryAll(selector: string): TestElement[] {
	return Array.from(document.querySelectorAll(selector)) as unknown as TestElement[];
}

function bodyText(): string {
	return document.body.textContent ?? "";
}

async function click(element: TestElement): Promise<void> {
	await dispatch(element, new Event("click", { bubbles: true, cancelable: true }));
}

function refreshButton(): TestElement {
	const match = queryAll("button").find(button => button.getAttribute("aria-label") === "Refresh");
	if (!match) throw new Error("refresh button not found");
	return match;
}

afterEach(async () => {
	lastReads.value = undefined;
	useReviewNotesStore.getState().reset();
	useTabsStore.getState().reset();
	setFocusedSessionRuntime(null);
	if (root) {
		await act(async () => {
			root.unmount();
		});
	}
	container?.remove();
});

describe("CombinedDiff", () => {
	const reply = (path: string, kind: RpcGitDiff["kind"]): RpcResponse => ({
		type: "response",
		command: "get_git_diff",
		success: true,
		data: { path, kind, truncated: false, diff: "" },
	});

	function show(rpc: TabRpc, paths: string[], cwd = "/work", against?: string, refresh = 0) {
		return mountWithI18n(
			root,
			<CombinedDiff
				against={against}
				files={changes(...paths).files}
				notesOwner={null}
				onOpen={() => {}}
				refresh={refresh}
				root={cwd}
				rpc={rpc}
				scroller={null}
			/>,
		);
	}

	it("keeps a refreshing diff only in its checkout and range and ignores replies from the last checkout", async () => {
		({ root, container } = createDomRoot(document, createRoot));
		const pending = Array.from({ length: 3 }, () => Promise.withResolvers<RpcResponse>());
		const request = vi
			.fn<() => Promise<RpcResponse>>()
			.mockResolvedValueOnce(reply("a.ts", "binary"))
			.mockReturnValueOnce(pending[0].promise)
			.mockReturnValueOnce(pending[1].promise)
			.mockReturnValueOnce(pending[2].promise);
		const rpc = createTabRpc(request);
		await show(rpc, ["a.ts"]);
		await show(rpc, ["a.ts"], "/work", undefined, 1);
		expect(bodyText()).toContain("Binary file");

		await show(rpc, ["a.ts"], "/elsewhere", undefined, 1);
		expect(request).toHaveBeenCalledTimes(3);
		expect(bodyText()).not.toContain("Binary file");
		await act(async () => pending[0].resolve(reply("a.ts", "large")));
		expect(bodyText()).not.toContain("safe preview size");
		await act(async () => pending[1].resolve(reply("a.ts", "symlink")));
		expect(bodyText()).toContain("Symbolic link");

		const disclosure = () => queryAll("[data-combined-file] [aria-expanded]")[0]!;
		await click(disclosure());
		await show(rpc, ["a.ts"], "/elsewhere", "base", 1);
		expect(disclosure().getAttribute("aria-expanded")).toBe("false");
		await click(disclosure());
		expect(bodyText()).not.toContain("Symbolic link");
		await act(async () => pending[2].resolve(reply("a.ts", "directory")));
		expect(bodyText()).toContain("Directory or submodule");
	});

	it("forgets a file when it falls outside the first 60, even if it returns on the next read", async () => {
		({ root, container } = createDomRoot(document, createRoot));
		const next = Promise.withResolvers<RpcResponse>();
		let reads = 0;
		const rpc = createTabRpc(async command => {
			if (command.type !== "get_git_diff") throw new Error(command.type);
			if (command.path !== "a.ts") return reply(command.path, "directory");
			return ++reads === 1 ? reply(command.path, "binary") : next.promise;
		});
		await show(rpc, ["a.ts"]);
		expect(bodyText()).toContain("Binary file");
		await show(rpc, [...Array.from({ length: 60 }, (_, i) => `file-${i}.ts`), "a.ts"]);
		expect(queryAll("[data-combined-file]")).toHaveLength(60);
		expect(reads).toBe(1);
		await show(rpc, ["a.ts"]);
		expect(reads).toBe(2);
		expect(bodyText()).not.toContain("Binary file");
		await act(async () => next.resolve(reply("a.ts", "symlink")));
		expect(bodyText()).toContain("Symbolic link");
	});
});

describe("RepositoryChanges", () => {
	it("paints the last list of this checkout at the first frame, before the read answers", async () => {
		lastReads.value = changes("src/seeded.ts");
		installMockOmp(() => new Promise(() => {}));
		await mount();
		expect(bodyText()).toContain("seeded.ts");
		expect(queryAll("[data-skeleton-row]")).toHaveLength(0);
	});

	it("opens a file with counts and navigation, hides git metadata, and returns to the list", async () => {
		const data = changes("src/a.ts", "src/b.ts");
		data.files[0] = { path: "src/a.ts", status: "M", added: 1, removed: 1 };
		const getGitDiff = vi.fn(async (path: string) => ({
			success: true,
			data: {
				path,
				kind: "text",
				truncated: false,
				diff: "diff --git a/src/a.ts b/src/a.ts\nindex 123..456 100644\n--- a/src/a.ts\n+++ b/src/a.ts\n@@ -1 +1 @@\n-old\n+new\n",
			},
		}));
		Object.assign(window, {
			omp: { rpc: { getGitChanges: vi.fn(async () => ({ success: true, data })), getGitDiff } },
		});
		await mount();
		const first = queryAll("button").find(button => button.getAttribute("title") === "src/a.ts")!;
		await click(first);
		await flush();
		expect(getGitDiff).toHaveBeenCalledWith("src/a.ts", undefined);
		// The open file is the list's current item, not a toggle a screen reader reads as "pressed".
		const opened = document.querySelector('button[title="src/a.ts"]');
		expect(opened?.getAttribute("aria-current")).toBe("true");
		expect(opened?.hasAttribute("aria-pressed")).toBe(false);
		expect(bodyText()).toContain("+1");
		expect(bodyText()).toContain("−1");
		expect(bodyText()).toContain("old");
		expect(bodyText()).toContain("new");
		expect(bodyText()).not.toContain("index 123");
		const next = queryAll("button").find(button => button.getAttribute("aria-label") === "Next file")!;
		await click(next);
		await flush();
		expect(getGitDiff).toHaveBeenLastCalledWith("src/b.ts", undefined);
		const back = queryAll("button").find(button => button.getAttribute("aria-label") === "Back to changed files")!;
		await click(back);
		expect(document.querySelector(".omp-changes-preview")).toBeNull();
		expect(document.querySelector('button[title="src/a.ts"]')).not.toBeNull();
	});

	it("tells a submodule's pointer move from files changed inside it, and opens both with their diffs", async () => {
		const data: RpcGitChanges = {
			isRepo: true,
			root: "/work",
			base: "main",
			truncated: false,
			files: [
				{
					path: "libs/lib",
					status: ".M",
					submodule: {
						from: "aaaaaaa1111",
						to: "bbbbbbb2222",
						modified: false,
						untracked: false,
						initialized: true,
					},
				},
				{
					path: "other",
					status: ".M",
					submodule: { from: "ccccccc", to: "ccccccc", modified: true, untracked: true, initialized: true },
				},
				{
					path: "vendor/gone",
					status: "M.",
					submodule: { from: "ddddddd", to: "eeeeeee", modified: false, untracked: false, initialized: false },
				},
			],
		};
		const command = vi.fn(async (request: { type: string }) =>
			request.type === "get_git_submodule"
				? {
						success: true,
						data: {
							path: "libs/lib",
							initialized: true,
							from: "aaaaaaa1111",
							to: "bbbbbbb2222",
							pointer: [{ path: "b.txt", status: "D" }],
							pointerUnavailable: false,
							files: [{ path: "x.txt", status: " M" }],
							truncated: false,
						},
					}
				: { success: true, data: { path: "b.txt", kind: "text", truncated: false, diff: "@@ -1 +0,0 @@\n-b\n" } },
		);
		Object.assign(window, {
			omp: {
				rpc: { getGitChanges: vi.fn(async () => ({ success: true, data })), getGitDiff: vi.fn(), command },
			},
		});
		await mount();
		// The list marks each: the pointer's move, files changed inside, not checked out.
		expect(document.querySelector("[data-submodule-pointer]")?.textContent).toBe("aaaaaaa→bbbbbbb");
		expect(document.querySelector("[data-submodule-dirty]")?.textContent).toBe("Modified inside");
		expect(document.querySelector("[data-submodule-uninitialized]")?.textContent).toBe("Not checked out");

		await click(queryAll("button").find(button => button.getAttribute("aria-label") === "Show as a tree")!);
		const row = document.querySelector('[data-tree-id="libs/lib"]') as unknown as TestElement;
		const expand = (row as unknown as Element).querySelector('button[aria-label="Expand"]') as unknown as TestElement;
		await click(expand);
		await flush();
		expect(command).toHaveBeenCalledWith(expect.objectContaining({ type: "get_git_submodule", path: "libs/lib" }));
		expect(bodyText()).toContain("Pointer aaaaaaa → bbbbbbb");
		expect(bodyText()).toContain("Changed inside the submodule (1)");

		const inner = queryAll("[data-tree-id]").find(node => node.textContent?.includes("b.txt"))!;
		await click(inner);
		await flush();
		expect(command).toHaveBeenLastCalledWith(
			expect.objectContaining({
				type: "get_git_submodule_diff",
				submodule: "libs/lib",
				path: "b.txt",
				pointer: true,
			}),
		);
		expect(document.querySelector(".omp-changes-preview")?.textContent).toContain("libs/lib/b.txt");
	});

	it("sizes both line-number gutters for the diff's longest number", async () => {
		const getGitDiff = vi.fn(async (path: string) => ({
			success: true,
			data: {
				path,
				kind: "text",
				truncated: false,
				diff: "--- a/big.ts\n+++ b/big.ts\n@@ -1523,2 +1523,2 @@\n ctx\n-old\n+new\n",
			},
		}));
		Object.assign(window, {
			omp: { rpc: { getGitChanges: vi.fn(async () => ({ success: true, data: changes("big.ts") })), getGitDiff } },
		});
		await mount();
		await click(queryAll("button").find(button => button.getAttribute("title") === "big.ts")!);
		await flush();
		// 1524 needs four digits; a three-digit gutter wrapped it onto a second line.
		expect(document.querySelector(".omp-pane-diff")?.getAttribute("style")).toContain("--sc-gutter-digits:4");
	});

	it("takes a note on a range of the new side and lists it in the shelf, ready to send", async () => {
		const tab: Pick<SessionTab, "id" | "cwd" | "sessionId"> = { id: "tab-1", cwd: "/work", sessionId: "s-1" };
		useTabsStore.setState({ tabs: [tab as SessionTab], activeTabId: "tab-1", split: null });
		setFocusedSessionRuntime("tab-1");
		const getGitDiff = vi.fn(async (path: string) => ({
			success: true,
			data: {
				path,
				kind: "text",
				truncated: false,
				diff: "--- a/a.ts\n+++ b/a.ts\n@@ -1,2 +1,3 @@\n ctx\n-old\n+new\n+more\n",
			},
		}));
		Object.assign(window, {
			omp: { rpc: { getGitChanges: vi.fn(async () => ({ success: true, data: changes("a.ts") })), getGitDiff } },
		});
		await mount();
		await click(queryAll("button").find(button => button.getAttribute("title") === "a.ts")!);
		await flush();
		// The removed line has no line on the new side to note.
		expect(queryAll("[data-note-add]").map(button => button.getAttribute("data-note-add"))).toEqual(["1", "2", "3"]);
		await click(document.querySelector('[data-note-add="2"]') as unknown as TestElement);
		const shift = new Event("click", { bubbles: true, cancelable: true });
		Object.defineProperty(shift, "shiftKey", { value: true });
		await dispatch(document.querySelector('[data-note-add="3"]') as unknown as TestElement, shift);
		expect(queryAll("[data-note-marked]")).toHaveLength(2);
		const field = document.querySelector("[data-note-editor] textarea") as unknown as TestElement & { value: string };
		expect(field.getAttribute("aria-label")).toBe("Note on Lines 2–3");
		// React's value tracker ignores linkedom input events: call the field's onChange as typing would.
		field.value = "Name it better";
		const record: Record<string, unknown> = Object(field);
		const propsKey = Object.getOwnPropertyNames(record).find(key => key.startsWith("__reactProps$"));
		const props = propsKey ? (record[propsKey] as { onChange?: (event: object) => void }) : undefined;
		await act(async () => props?.onChange?.({ target: field, currentTarget: field }));
		await click(queryAll("button").find(button => button.textContent === "Save note")!);
		expect(useReviewNotesStore.getState().notes).toMatchObject([
			{
				owner: "|s:s-1",
				anchor: { kind: "diff", path: "a.ts", lines: { start: 2, end: 3 } },
				body: "Name it better",
			},
		]);
		expect(document.querySelector("[data-notes-shelf]")?.textContent).toContain("Notes");
		expect(document.querySelector("[data-note-editor]")).toBeNull();
	});
	it("keeps the loaded file list on screen when a refresh fails", async () => {
		installMockOmp(async () => ({
			type: "response",
			command: "get_git_changes",
			success: true,
			data: changes("src/a.ts"),
		}));
		await mount();
		expect(document.querySelector('button[title="src/a.ts"]')).not.toBeNull();
		expect(getGitChanges).toHaveBeenCalledTimes(1);

		getGitChanges.mockResolvedValueOnce({
			type: "response",
			command: "get_git_changes",
			success: false,
			error: "git status failed",
		});
		await click(refreshButton());
		await flush();

		// The user was looking at real changes; a failed re-read may not turn the
		// panel into an empty "clean tree".
		expect(document.querySelector('button[title="src/a.ts"]')).not.toBeNull();
		expect(bodyText()).not.toContain("No net changes in this checkout.");
		expect(bodyText()).toContain("git status failed");
	});

	it("replaces the rows when the retried refresh succeeds", async () => {
		installMockOmp(async () => ({
			type: "response",
			command: "get_git_changes",
			success: true,
			data: changes("src/a.ts"),
		}));
		await mount();
		getGitChanges
			.mockResolvedValueOnce({
				type: "response",
				command: "get_git_changes",
				success: false,
				error: "git status failed",
			})
			.mockResolvedValueOnce({
				type: "response",
				command: "get_git_changes",
				success: true,
				data: changes("src/b.ts"),
			});
		await click(refreshButton());
		await flush();
		expect(bodyText()).toContain("git status failed");

		await click(refreshButton());
		await flush();

		expect(document.querySelector('button[title="src/b.ts"]')).not.toBeNull();
		expect(document.querySelector('button[title="src/a.ts"]')).toBeNull();
		expect(bodyText()).not.toContain("git status failed");
	});

	const answer = (...paths: string[]) => ({
		type: "response",
		command: "get_git_changes",
		success: true,
		data: changes(...paths),
	});

	it("reads the checkout again when the window comes back after the checkout changed, so an agent's edits show without a click", async () => {
		installMockOmp(async () => answer("src/a.ts"));
		await mount();
		getGitChanges.mockImplementation(async () => answer("src/a.ts", "src/b.ts"));
		fingerprint = "fp-2";
		await act(async () => {
			document.dispatchEvent(new Event("visibilitychange"));
		});
		await flush();
		expect(document.querySelector('button[title="src/b.ts"]')).not.toBeNull();
	});

	async function mountWithTimers(): Promise<void> {
		({ root, container } = createDomRoot(document, createRoot));
		await act(async () => {
			root.render(
				<I18nProvider>
					<RepositoryChanges />
				</I18nProvider>,
			);
			await vi.advanceTimersByTimeAsync(0);
		});
	}
	const advance = (ms: number) =>
		act(async () => {
			await vi.advanceTimersByTimeAsync(ms);
		});

	it("polls only the cheap fingerprint while the checkout is unchanged, and reads everything again once it moves", async () => {
		vi.useFakeTimers();
		try {
			installMockOmp(async () => answer("src/a.ts"));
			await mountWithTimers();
			expect(getGitChanges).toHaveBeenCalledTimes(1);
			const loads = getGitFingerprint.mock.calls.length;
			await advance(10_000);
			expect(getGitFingerprint.mock.calls.length).toBeGreaterThan(loads);
			expect(getGitChanges).toHaveBeenCalledTimes(1);

			getGitChanges.mockImplementation(async () => answer("src/a.ts", "src/b.ts"));
			fingerprint = "fp-2";
			await advance(4_000);
			expect(document.querySelector('button[title="src/b.ts"]')).not.toBeNull();
			expect(getGitChanges).toHaveBeenCalledTimes(2);
			// The new fingerprint is the baseline now: the next ticks do not read everything again.
			await advance(10_000);
			expect(getGitChanges).toHaveBeenCalledTimes(2);
		} finally {
			vi.useRealTimers();
		}
	});

	it("passes the root of the last full read to every later fingerprint, so main skips asking git for it", async () => {
		vi.useFakeTimers();
		try {
			installMockOmp(async () => answer("src/a.ts"));
			await mountWithTimers();
			// The first read knows no root yet.
			expect(getGitFingerprint.mock.calls[0]).toEqual([undefined]);
			await advance(10_000);
			const polls = getGitFingerprint.mock.calls.slice(1);
			expect(polls.length).toBeGreaterThan(0);
			for (const call of polls) expect(call).toEqual(["/work"]);
		} finally {
			vi.useRealTimers();
		}
	});

	it("stops polling while the window is hidden and checks at once when it shows again", async () => {
		vi.useFakeTimers();
		try {
			installMockOmp(async () => answer("src/a.ts"));
			await mountWithTimers();
			Object.defineProperty(document, "hidden", { configurable: true, value: true });
			await act(async () => {
				document.dispatchEvent(new Event("visibilitychange"));
			});
			const idle = getGitFingerprint.mock.calls.length;
			expect(vi.getTimerCount()).toBe(0);
			await advance(30_000);
			expect(getGitFingerprint.mock.calls.length).toBe(idle);

			Object.defineProperty(document, "hidden", { configurable: true, value: false });
			await act(async () => {
				document.dispatchEvent(new Event("visibilitychange"));
			});
			expect(getGitFingerprint.mock.calls.length).toBe(idle + 1);
			expect(vi.getTimerCount()).toBe(1);
		} finally {
			Reflect.deleteProperty(document, "hidden");
			vi.useRealTimers();
		}
	});

	it("stops polling once the list leaves the screen (a closed sheet unmounts it)", async () => {
		vi.useFakeTimers();
		try {
			installMockOmp(async () => answer("src/a.ts"));
			await mountWithTimers();
			expect(vi.getTimerCount()).toBe(1);
			await act(async () => root.unmount());
			const calls = getGitFingerprint.mock.calls.length;
			expect(vi.getTimerCount()).toBe(0);
			await advance(30_000);
			expect(getGitFingerprint.mock.calls.length).toBe(calls);
			await mountWithTimers();
		} finally {
			vi.useRealTimers();
		}
	});

	it("does not reload in a loop after a failed read: it waits for the checkout to change again", async () => {
		vi.useFakeTimers();
		try {
			installMockOmp(async () => answer("src/a.ts"));
			await mountWithTimers();
			getGitChanges.mockImplementation(async () => ({ success: false, error: "git status failed" }));
			fingerprint = "fp-2";
			await advance(4_000);
			expect(bodyText()).toContain("git status failed");
			const attempts = getGitChanges.mock.calls.length;
			await advance(20_000);
			expect(getGitChanges.mock.calls.length).toBe(attempts);
		} finally {
			vi.useRealTimers();
		}
	});

	it("keeps the open diff on screen while a reload fetches the new one", async () => {
		vi.useFakeTimers();
		try {
			const diff = (text: string) => ({
				success: true,
				data: {
					path: "src/a.ts",
					kind: "text",
					truncated: false,
					diff: `--- a/src/a.ts\n+++ b/src/a.ts\n@@ -1 +1 @@\n-old\n+${text}\n`,
				},
			});
			const second = Promise.withResolvers<unknown>();
			const getGitDiff = vi
				.fn<(path: string) => Promise<unknown>>()
				.mockResolvedValueOnce(diff("first"))
				.mockReturnValueOnce(second.promise);
			installMockOmp(async () => answer("src/a.ts"), { getGitDiff });
			await mountWithTimers();
			await click(queryAll("button").find(button => button.getAttribute("title") === "src/a.ts")!);
			await advance(0);
			expect(bodyText()).toContain("first");

			fingerprint = "fp-2";
			await advance(4_000);
			expect(getGitDiff).toHaveBeenCalledTimes(2);
			// The second diff has not arrived: the first stays, no blank panel in between.
			expect(bodyText()).toContain("first");
			await act(async () => {
				second.resolve(diff("second"));
				await vi.advanceTimersByTimeAsync(0);
			});
			expect(bodyText()).toContain("second");
		} finally {
			vi.useRealTimers();
		}
	});
});
