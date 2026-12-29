/**
 * A session's mail and the run it woke share one row (#294): the coordinator handles each worker report with tools and
 * often a bare `NO_REPLY`, and each of those runs drew a "Worked for 0s · 1 tool" line of its own under its mail, two
 * rows a report. The run's card now draws inside its mail's row: the folded line says the run works or how many tools
 * it used, the opened mail shows the report and the card under it. Words the run says stay their own row.
 */
import { act } from "react";
import { describe, expect, it } from "vitest";
import type { AgentMessage } from "../../../shared/rpc-types";
import { useSessionStore } from "../../stores/session";
import { at, end, host, mail, open, play, reload, shown, wakeSequence } from "./ChatStream.mail-fixture";

const shownText = () => host.textContent ?? "";
const standaloneCards = () =>
	[...host.querySelectorAll("section.omp-execution-group")].filter(card => !card.closest("[data-agent-mail]")).length;
const mailRow = (key: string) =>
	[...host.querySelectorAll("[data-agent-mail]")].find(row => row.textContent?.includes(`${key} report`));
const toggle = (key: string) => mailRow(key)?.querySelector("button") as unknown as { click: () => void } | undefined;

describe("a session's mail holds the run it woke (#294)", () => {
	it.each([
		["a bot chat", true],
		["a plain chat", false],
	])(
		"folds a NO_REPLY wake's card into its mail row, opening to the card, live and reloaded, in %s",
		async (_, botChat) => {
			const { run } = wakeSequence(100);
			const m1 = mail("m1", at + 1000, "question");
			const w1 = run(at + 1001, ["mcp_momo_momo_session_send", "mcp_momo_momo_item"], "NO_REPLY");
			await open(botChat);
			await play(shown(m1));
			// The run's first step is still in flight: the mail row says it works, no work card of its own.
			const firstStep = w1.frames.findIndex(frame => frame.type === "tool_execution_start");
			await play(w1.frames.slice(0, firstStep + 1));
			expect(mailRow("m1")?.getAttribute("data-mail-work")).toBe("live");
			expect(standaloneCards()).toBe(0);
			await play([...w1.frames.slice(firstStep + 1), ...end(w1)]);
			expect(useSessionStore.getState().isStreaming).toBe(false);
			const check = async () => {
				const row = mailRow("m1");
				expect(row?.getAttribute("data-mail-work")).toBe("done");
				expect(row?.querySelector("[data-mail-work-state]")?.textContent).toBe("2 tools");
				expect(standaloneCards()).toBe(0);
				expect(shownText()).not.toContain("NO_REPLY");
				// Folded, the row holds no card; opened, the report and the run's card under it.
				expect(row?.querySelector("section.omp-execution-group")).toBeNull();
				await act(async () => toggle("m1")?.click());
				const body = mailRow("m1")?.querySelector("[data-agent-mail-body]");
				expect(body?.textContent).toContain("m1 report");
				expect(body?.querySelector("[data-mail-work-card] section.omp-execution-group")).not.toBeNull();
				await act(async () => toggle("m1")?.click());
			};
			await check();
			await reload([m1, ...w1.committed]);
			await check();
		},
	);

	it("folds a wake into the last of the mails delivered together, once, and keeps the run's answer its own row", async () => {
		const { run } = wakeSequence(200);
		const m1 = mail("m1", at + 1000);
		const m2 = mail("m2", at + 1001, "done");
		const w = run(at + 1002, ["read", "bash"], "두 보고 모두 확인했습니다");
		await open(false);
		await play([...shown(m1), ...shown(m2), ...w.frames, ...end(w)]);
		expect(mailRow("m1")?.getAttribute("data-mail-work")).toBeNull();
		expect(mailRow("m2")?.getAttribute("data-mail-work")).toBe("done");
		expect(host.querySelectorAll("[data-mail-work]").length).toBe(1);
		expect(standaloneCards()).toBe(0);
		const words = shownText();
		expect(words).toContain("두 보고 모두 확인했습니다");
		expect(words.indexOf("m2 report")).toBeLessThan(words.indexOf("두 보고 모두 확인했습니다"));
	});

	it.each(["progress", "done", "question", "blocked", "note"])(
		"keeps %s mail accessible during a tool call",
		async kind => {
			const { run } = wakeSequence();
			const [call, result, answer] = run(at, ["bash"], "Comparison ready").committed;
			const report = mail("inside", at + 1, kind);
			const outside = mail("outside", at + 4, kind);
			await open(true, [call, report, result, answer, outside]);
			expect(shownText()).toContain("Comparison ready");
			expect(mailRow("outside")).toBeTruthy();
			if (kind === "progress" || kind === "done") {
				expect(mailRow("inside")).toBeUndefined();
				const header = host.querySelector<HTMLButtonElement>(".omp-execution-group-header");
				await act(async () => header?.click());
				expect(mailRow("inside")?.closest(".omp-execution-group-body")).toBeTruthy();
			} else {
				expect(mailRow("inside")).toBeTruthy();
			}
		},
	);

	it("leaves a run the person asked for on its own card", async () => {
		const { id, run } = wakeSequence(300);
		const ask = {
			role: "user",
			entryId: id(),
			content: [{ type: "text", text: "확인해줘" }],
			timestamp: at,
		} as AgentMessage;
		const w = run(at + 1, ["read"], "확인했습니다", ask);
		await open(false);
		await play([...w.frames, ...end(w)]);
		expect(host.querySelectorAll("[data-mail-work]").length).toBe(0);
		expect(standaloneCards()).toBe(1);
	});
});
