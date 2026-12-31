import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { BotFoldersApi, FolderStatus } from "../../../shared/bot-folders";
import { createDomRoot, mountWithI18n } from "../../test-support/dom-fixture";
import { FolderReview, type ReviewRow } from "./FolderReview";
import FolderTransfer, { Inbox } from "./FolderTransfer";
import { ReceivedFiles, type ReceivedRow } from "./ReceivedFiles";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, { document, window, Event, HTMLElement, Element, Node, IS_REACT_ACT_ENVIRONMENT: true });

let view: ReturnType<typeof createDomRoot>;
beforeEach(() => {
	view = createDomRoot(document, createRoot);
});
afterEach(async () => {
	await act(async () => view.root.unmount());
	view.container.remove();
});

const button = (name: string) =>
	Array.from(document.querySelectorAll("button")).find(
		element => element.textContent === name || element.getAttribute("aria-label") === name,
	);
const click = async (name: string) => {
	const target = button(name);
	expect(target, name).toBeDefined();
	await act(async () => target?.click());
};
const boxes = () => Array.from(document.querySelectorAll<HTMLInputElement>("input[type=checkbox]"));
const check = async (index: number) => {
	const item = boxes()[index]!;
	await act(async () => {
		item.checked = true;
		item.click();
	});
};
const rows: ReviewRow[] = [
	{ name: "draft/.env", reason: "secret" },
	{ name: "draft/.env.test", reason: "secret" },
	{ name: "draft/build", reason: "regenerable" },
	{ name: "draft/latest", reason: "link" },
];

it("requires a second confirmation for just the chosen secrets, scoped to the reviewed target", async () => {
	const apply = vi.fn();
	const render = (key: string) =>
		mountWithI18n(
			view.root,
			<FolderReview key={key} title="draft" target={key} rows={rows} close={vi.fn()} apply={apply} />,
		);
	await render("Desk");
	expect(boxes()).toHaveLength(3);
	expect(boxes().every(box => !box.checked)).toBe(true);
	await check(1);
	await click("Review sensitive files");
	expect(document.body.textContent).toContain("Desk");
	expect(document.body.textContent).toContain("draft/.env.test");
	expect(document.body.querySelectorAll("li")).toHaveLength(1);
	expect(button("Attach")?.disabled).toBe(true);
	await check(0);
	await click("Attach");
	expect(apply).toHaveBeenCalledWith([rows[1]]);
	await render("Office");
	expect(boxes().every(box => !box.checked)).toBe(true);
	await click("Attach");
	expect(apply).toHaveBeenLastCalledWith([]);
});

it("confirms only the selected secrets in the native preview order", async () => {
	const apply = vi.fn();
	await mountWithI18n(
		view.root,
		<FolderReview title="draft" target="Desk" rows={rows} close={vi.fn()} apply={apply} />,
	);
	await check(1);
	await check(0);
	await click("Review sensitive files");
	await check(0);
	await click("Attach");
	expect(apply).toHaveBeenCalledWith(rows.slice(0, 2));
});

it("requests a new scan before consent if regenerated contents could introduce secrets", async () => {
	const apply = vi.fn();
	await mountWithI18n(
		view.root,
		<FolderReview title="draft" target="Desk" rows={rows} close={vi.fn()} apply={apply} />,
	);
	await check(0);
	await check(2);
	await click("Review changes");
	expect(apply).toHaveBeenCalledWith([rows[2]]);
});

it("blocks incompatible names and collisions and pages the entire list", async () => {
	const problems = Array.from(
		{ length: 100_000 },
		(_, i): ReviewRow => ({ name: `draft/test${i}`, reason: i % 2 ? "collision" : "unsupportedName" }),
	);
	await mountWithI18n(
		view.root,
		<FolderReview title="draft" target="Desk" rows={problems} close={vi.fn()} apply={vi.fn()} />,
	);
	expect(button("Attach")).toBeUndefined();
	expect(document.body.querySelectorAll("li")).toHaveLength(40);
	expect(document.body.textContent).toContain("Names conflict on Windows");
	await click("Next page");
	expect(document.body.textContent).toContain("draft/test40");
});

it("shows disk usage by state and deletes just the confirmed receipt, with manual retry on failure", async () => {
	const remove = vi.fn().mockRejectedValueOnce(new Error("busy")).mockResolvedValue(undefined);
	const other = vi.fn();
	const items: ReceivedRow[] = [
		{ id: "a", label: "Design", group: "complete", disk: 1024, remove },
		{ id: "b", label: "Notes", group: "incomplete", disk: 2048, remove: other },
		{ id: "c", label: "Docs", group: "pending", disk: 4096, remove: other },
	];
	const load = vi.fn(async () => items);
	await mountWithI18n(view.root, <ReceivedFiles load={load} close={vi.fn()} />);
	expect(document.body.querySelector("dl")?.textContent).toBe("Complete1.0 KBIncomplete2.0 KBCleanup pending4.0 KB");
	await click("Delete received copy of Design");
	await click("Cancel");
	expect(remove).not.toHaveBeenCalled();
	await click("Delete received copy of Design");
	await click("Delete");
	expect(document.body.textContent).toContain("Couldn’t finish cleanup");
	expect(remove).toHaveBeenCalledTimes(1);
	await click("Retry cleanup");
	load.mockResolvedValueOnce(items.slice(1));
	await click("Delete");
	expect(document.body.textContent).not.toContain("Design");
	expect(remove).toHaveBeenCalledTimes(2);
	expect(other).not.toHaveBeenCalled();
});

describe("native selections", () => {
	const target = { tabId: "A", botId: "maple", device: "desk" };
	const preview = {
		ok: true as const,
		id: "v1",
		kind: "remote" as const,
		totals: { entries: 8, bytes: 6000 },
		excluded: [{ source: "draft/.env", reason: "secret" as const }],
		problems: [],
	};
	const complete = vi.fn();
	const close = vi.fn();
	function mount(status: () => Promise<FolderStatus>, dropped?: string) {
		const api = {
			pick: vi.fn(async () => ({ selectionId: "pick", name: "draft", path: "/local/draft" })),
			scan: vi.fn(async () => preview),
			start: vi.fn(async () => ({ ok: true as const })),
			status: vi.fn(status),
			cancel: vi.fn(async () => ({ ok: true as const })),
			list: vi.fn(async () => ({ ok: true as const, items: [] })),
			remove: vi.fn(async () => ({ ok: true as const })),
		} satisfies BotFoldersApi;
		Object.assign(window, { omp: { bots: { folders: api } } });
		return mountWithI18n(
			view.root,
			<FolderTransfer label="Maple · Desk" target={target} dropped={dropped} close={close} complete={complete} />,
		).then(() => api);
	}
	afterEach(() => {
		vi.clearAllMocks();
		Reflect.deleteProperty(window, "omp");
	});
	it("uses only the transfer ID for incomplete or failed receipts even if a label is present", async () => {
		const list = async () => ({
			ok: true,
			items: ["incoming", "extracting", "missing", "corrupt", "cleanupPending"].map(status => ({
				key: status,
				status,
				label: "Temporary name",
				directory: null,
				storedBytes: 50,
				diskBytes: 100,
				reservedBytes: 0,
			})),
		});
		Object.assign(window, { omp: { bots: { folders: { list } } } });
		await mountWithI18n(view.root, <Inbox close={close} />);
		expect(document.body.textContent).not.toContain("Temporary name");
		expect(document.body.textContent).toContain("Transfer incoming");
		expect(document.body.textContent).toContain("Transfer corrupt");
	});
	it("shows the native choice locally and sends its selection ID instead of a guessed drop path", async () => {
		const api = await mount(async () => ({ phase: "packing" }), "draft");
		expect(api.pick).toHaveBeenCalledWith("draft");
		expect(api.scan).toHaveBeenCalledWith({ selectionId: "pick", target, includeDirs: [], previousPaths: undefined });
		expect(document.body.textContent).toContain("/local/draft");
		expect(api.start).not.toHaveBeenCalled();
	});
	it("distinguishes same-name receipts and cleans up by the full selected key", async () => {
		const keys = ["a".repeat(64), "b".repeat(64)];
		const remove = vi.fn(async () => ({ ok: true }));
		const list = async () => ({
			ok: true,
			items: keys.map(key => ({
				key,
				label: "Design",
				status: "complete",
				directory: null,
				storedBytes: 50,
				diskBytes: 100,
				reservedBytes: 0,
			})),
		});
		Object.assign(window, { omp: { bots: { folders: { list, remove } } } });
		await mountWithI18n(view.root, <Inbox close={close} />);
		await click("Delete received copy of Design · bbbbbbbbbbbb");
		expect(document.body.textContent).toContain("Design · bbbbbbbbbbbb");
		await click("Delete");
		expect(remove).toHaveBeenCalledExactlyOnceWith(keys[1]);
	});
	it("binds approval to one preview and destination, attaching only the host result", async () => {
		const result = {
			phase: "complete" as const,
			kind: "remote" as const,
			path: "/received/draft",
			omitted: { links: 1, secrets: 0, regenerable: 0 },
		};
		const api = await mount(async () => result);
		await check(0);
		await click("Review sensitive files");
		expect(api.start).not.toHaveBeenCalled();
		await check(0);
		await click("Attach");
		expect(api.start).toHaveBeenCalledWith({ id: "v1", target, secrets: ["draft/.env"] });
		expect(complete).toHaveBeenCalledWith(result, "draft");
	});
	it("releases the selection on navigation and ignores a late success", async () => {
		const status = Promise.withResolvers<FolderStatus>();
		const api = await mount(() => status.promise);
		await click("Attach");
		expect(api.status).toHaveBeenCalledWith("v1");
		await act(async () => view.root.render(null));
		expect(api.cancel).toHaveBeenCalledWith("pick");
		await act(async () => {
			status.resolve({
				phase: "complete",
				kind: "remote",
				path: "/received/draft",
				omitted: { links: 0, secrets: 0, regenerable: 0 },
			});
		});
		expect(complete).not.toHaveBeenCalled();
	});
	it("never attaches a local path for a remote review", async () => {
		await mount(async () => ({
			phase: "complete",
			kind: "local",
			path: "/local/draft",
			omitted: { links: 0, secrets: 0, regenerable: 0 },
		}));
		await click("Attach");
		expect(document.body.textContent).toContain("couldn’t be verified");
		expect(complete).not.toHaveBeenCalled();
	});
	it("stops a transfer, keeps the draft blocked and requires a fresh scan to retry", async () => {
		const api = await mount(async () => ({ phase: "sending", sent: 2, total: 5 }));
		await click("Attach");
		expect(document.querySelector("[role=progressbar]")).not.toBeNull();
		await click("Stop transfer");
		expect(api.cancel).toHaveBeenCalledWith("v1");
		expect(document.body.textContent).toContain("Transfer cancelled");
		await click("Retry");
		expect(api.scan).toHaveBeenCalledTimes(2);
		expect(api.start).toHaveBeenCalledTimes(1);
		expect(close).not.toHaveBeenCalled();
		expect(complete).not.toHaveBeenCalled();
	});
	it.each([
		["accessDenied", "Access was denied"],
		["io", "Couldn’t attach this folder"],
		["sourceChanged", "The folder changed"],
		["fileInUse", "A file in this folder is in use. Close the file and try again."],
		["updateRequired", "Update Momo"],
		["disconnected", "Transfer interrupted"],
	] as const)("keeps a %s failure visible until explicitly removed", async (reason, message) => {
		await mount(async () => ({ phase: "failed", error: { reason } }));
		await click("Attach");
		expect(document.body.textContent).toContain(message);
		if (reason === "fileInUse")
			expect(document.querySelector("[data-inline-notice]")?.textContent).not.toContain("draft");
		else expect(document.body.textContent).not.toContain("in use");
		expect(close).not.toHaveBeenCalled();
		expect(complete).not.toHaveBeenCalled();
		await click("Remove folder from draft");
		expect(close).toHaveBeenCalledOnce();
	});
});
