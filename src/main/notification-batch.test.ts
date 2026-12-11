import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { UiLanguage } from "../shared/ui-language";
import { hub } from "./core/hub";
import { core } from "./core/process";
import { formatBatchSummary, type NoticeKind, NotificationBatcher } from "./notification-batch";

interface Shown {
	title: string;
	body: string;
	tabId: string | null;
	closed: boolean;
}

const opened: NotificationBatcher[] = [];
beforeEach(async () => {
	await core().call("clock.manual", { nowMs: 0 });
});
afterEach(async () => {
	for (const batcher of opened.splice(0)) batcher.dispose();
	await core().call("clock.real", {});
});
async function advance(ms: number) {
	await core().call("clock.advance", { ms });
	hub().barrier();
}

function setup(language: UiLanguage = "en") {
	const shown: Shown[] = [];
	const batcher = new NotificationBatcher({
		language: () => language,
		show: (_windowId, notice) => {
			const entry: Shown = { ...notice, closed: false };
			shown.push(entry);
			return {
				close: () => {
					entry.closed = true;
				},
			};
		},
	});
	opened.push(batcher);
	return { batcher, shown };
}

function event(tabId: string | undefined, kind: NoticeKind | undefined, title = `Tab ${tabId}`) {
	return { title, body: `${kind} body`, tabId, kind };
}

describe("NotificationBatcher", () => {
	it("shows a single event at once and leaves it alone when the window ends", async () => {
		const { batcher, shown } = setup();
		batcher.notify(1, event("a", "completion"));
		expect(shown).toEqual([{ title: "Tab a", body: "completion body", tabId: "a", closed: false }]);
		await advance(4000);
		expect(shown).toHaveLength(1);
		expect(shown[0]?.closed).toBe(false);
	});

	it("opens a fresh window if showing the first banner fails", () => {
		const shown: string[] = [];
		const batcher = new NotificationBatcher({
			language: () => "en",
			show: (_windowId, notice) => {
				shown.push(notice.title);
				if (shown.length === 1) throw new Error("banner failed");
				return { close: () => {} };
			},
		});
		opened.push(batcher);
		expect(() => batcher.notify(1, event("a", "ask"))).toThrow("banner failed");
		batcher.notify(1, event("b", "completion"));
		expect(shown).toEqual(["Tab a", "Tab b"]);
	});

	it("can withdraw and dispose after a core loss, and the next sink opens in the replacement", () => {
		const { batcher, shown } = setup();
		batcher.notify(1, event("a", "ask"));
		batcher.notify(1, event("b", "ask"));
		core().abandon("a test ends the notification core");
		batcher.retract(1, "b");
		batcher.dropWindow(1);
		batcher.dispose();
		batcher.notify(1, event("c", "completion"));
		expect(shown.map(item => item.title)).toEqual(["Tab a", "Tab c"]);
	});

	it("shows the first event at once, then one summary at 4 s that replaces it", async () => {
		const { batcher, shown } = setup();
		batcher.notify(1, event("a", "completion"));
		await advance(1000);
		batcher.notify(1, event("b", "completion"));
		batcher.notify(1, event("c", "error"));
		batcher.notify(1, event("d", "ask"));
		expect(shown).toHaveLength(1);
		await advance(2999);
		expect(shown).toHaveLength(1);
		await advance(1);
		expect(shown).toHaveLength(2);
		expect(shown[0]?.closed).toBe(true);
		expect(shown[1]).toEqual({
			title: "2 tasks finished · 1 failed · 1 needs you",
			body: "Tab d, Tab c, Tab b +1 more",
			tabId: "d",
			closed: false,
		});
	});

	it("points the click at needs-you, then failed, then the most recent finished", async () => {
		const a = setup();
		a.batcher.notify(1, event("a", "completion"));
		a.batcher.notify(1, event("b", "error"));
		a.batcher.notify(1, event("c", "completion"));
		await advance(4000);
		expect(a.shown.at(-1)?.tabId).toBe("b");

		const b = setup();
		b.batcher.notify(1, event("a", "completion"));
		b.batcher.notify(1, event("b", "completion"));
		b.batcher.notify(1, event("c", "completion"));
		await advance(4000);
		expect(b.shown.at(-1)?.tabId).toBe("c");

		const c = setup();
		c.batcher.notify(1, event("a", "ask"));
		c.batcher.notify(1, event("b", "error"));
		await advance(4000);
		expect(c.shown.at(-1)?.tabId).toBe("a");
		expect(c.shown.at(-1)?.title).toBe("1 failed · 1 needs you");
	});

	it("counts a tab once, the highest-priority kind winning", async () => {
		const { batcher, shown } = setup();
		batcher.notify(1, event("a", "completion"));
		batcher.notify(1, event("a", "ask"));
		batcher.notify(1, event("a", "completion"));
		batcher.notify(1, event("b", "completion"));
		await advance(4000);
		expect(shown.at(-1)?.title).toBe("1 task finished · 1 needs you");
		expect(shown.at(-1)?.tabId).toBe("a");
	});

	it("keeps two windows apart", async () => {
		const { batcher, shown } = setup();
		batcher.notify(1, event("a", "completion"));
		batcher.notify(2, event("b", "completion"));
		expect(shown).toHaveLength(2);
		await advance(4000);
		expect(shown).toHaveLength(2);
		expect(shown.every(entry => !entry.closed)).toBe(true);
	});

	it("opens a new batch for an event after the window ended", async () => {
		const { batcher, shown } = setup();
		batcher.notify(1, event("a", "completion"));
		batcher.notify(1, event("b", "completion"));
		await advance(4000);
		expect(shown).toHaveLength(2);
		batcher.notify(1, event("c", "completion"));
		expect(shown).toHaveLength(3);
		expect(shown[2]).toMatchObject({ title: "Tab c", closed: false });
		await advance(4000);
		expect(shown).toHaveLength(3);
	});

	it("does not slide the window with followers", async () => {
		const { batcher, shown } = setup();
		batcher.notify(1, event("a", "completion"));
		await advance(3000);
		batcher.notify(1, event("b", "completion"));
		await advance(1000);
		expect(shown).toHaveLength(2);
	});

	it("bypasses batching without a kind or without a tab", () => {
		const { batcher, shown } = setup();
		batcher.notify(1, event("a", undefined));
		batcher.notify(1, event(undefined, "completion"));
		expect(shown.map(entry => entry.tabId)).toEqual(["a", null]);
	});

	it("cancels a window's timer when the window goes away, and every timer on dispose", async () => {
		const { batcher, shown } = setup();
		batcher.notify(1, event("a", "completion"));
		batcher.notify(1, event("b", "completion"));
		batcher.notify(2, event("c", "completion"));
		batcher.dropWindow(1);
		// Reusing the id before its old deadline must leave the replacement window intact.
		await advance(1000);
		batcher.notify(1, event("e", "completion"));
		batcher.notify(1, event("f", "ask"));
		batcher.notify(2, event("g", "error"));
		await advance(3000);
		expect(shown.map(item => item.title)).toEqual(["Tab a", "Tab c", "Tab e", "1 task finished · 1 failed"]);
		batcher.dispose();
		await advance(10_000);
		expect(shown).toHaveLength(4);
		expect(shown[2]?.closed).toBe(false);
	});

	describe("for a second sink (Web Push)", () => {
		function sink() {
			const infos: Array<{ title: string; info: unknown }> = [];
			const batcher = new NotificationBatcher({
				language: () => "en",
				show: (_windowId, notice, info) => {
					infos.push({ title: notice.title, info });
					return { close: () => undefined };
				},
			});
			opened.push(batcher);
			return { batcher, infos };
		}

		it("hands the sink each notice's kind: a lone event's own, a summary's strongest with its tally", async () => {
			const { batcher, infos } = sink();
			batcher.notify(1, event("a", "completion"));
			batcher.notify(1, event("b", "error"));
			batcher.notify(1, event("c", "completion"));
			await advance(4000);
			expect(infos.map(item => item.info)).toEqual([
				{ kind: "completion", summary: null },
				{ kind: "error", summary: { finished: 2, failed: 1, asks: 0 } },
			]);
		});

		it("hands over the kind of a lone event, and null for a notice without one", () => {
			const { batcher, infos } = sink();
			batcher.notify(1, event("a", "ask"));
			batcher.notify(1, event("b", undefined));
			expect(infos.map(item => item.info)).toEqual([{ kind: "ask", summary: null }, null]);
		});

		it("drops a retracted ask from the summary, and sends no summary when nothing is left", async () => {
			const a = sink();
			a.batcher.notify(1, event("a", "completion"));
			a.batcher.notify(1, event("b", "ask"));
			a.batcher.retract(1, "b");
			await advance(4000);
			expect(a.infos.at(-1)?.title).toBe("1 task finished");

			const b = sink();
			b.batcher.notify(1, event("a", "ask"));
			b.batcher.notify(1, event("b", "ask"));
			b.batcher.retract(1, "a");
			b.batcher.retract(1, "b");
			await advance(4000);
			expect(b.infos).toHaveLength(1);
		});

		it("leaves a finished or failed entry alone, and an unknown window", async () => {
			const { batcher, infos } = sink();
			batcher.retract(9, "x");
			batcher.notify(1, event("a", "completion"));
			batcher.notify(1, event("b", "error"));
			batcher.retract(1, "a");
			batcher.retract(1, "b");
			await advance(4000);
			expect(infos.at(-1)?.title).toBe("1 task finished · 1 failed");
			expect(infos.at(-1)?.info).toEqual({ kind: "error", summary: { finished: 1, failed: 1, asks: 0 } });
		});
	});
});

describe("formatBatchSummary", () => {
	const titles = (...names: string[]) => names;

	it("uses singular and plural parts, in order, only the non-zero ones", () => {
		expect(formatBatchSummary({ finished: 1, failed: 0, asks: 0 }, titles("A"), "en").title).toBe("1 task finished");
		expect(formatBatchSummary({ finished: 3, failed: 0, asks: 1 }, titles("A"), "en").title).toBe(
			"3 tasks finished · 1 needs you",
		);
		expect(formatBatchSummary({ finished: 0, failed: 2, asks: 2 }, titles("A"), "en").title).toBe(
			"2 failed · 2 need you",
		);
	});

	it("caps the body at three titles", () => {
		expect(formatBatchSummary({ finished: 3, failed: 0, asks: 0 }, titles("A", "B", "C"), "en").body).toBe("A, B, C");
		expect(formatBatchSummary({ finished: 5, failed: 0, asks: 0 }, titles("A", "B", "C", "D", "E"), "en").body).toBe(
			"A, B, C +2 more",
		);
	});

	it("speaks Korean", () => {
		expect(
			formatBatchSummary({ finished: 3, failed: 1, asks: 1 }, titles("가", "나", "다", "라", "마"), "ko"),
		).toEqual({
			title: "작업 3개 완료 · 1개 실패 · 1개 확인 필요",
			body: "가, 나, 다 외 2개",
		});
	});
});
