import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { AgentMessage } from "../../../shared/rpc-types";
import { I18nProvider } from "../../lib/i18n";
import { preloadMarkdownPipeline } from "../../lib/markdown";
import { talkingWith } from "../../lib/talking-with";
import { CustomMessageCard, MailNote, RecapCard, workNoteSummary } from "./CustomMessageCard";
import { isVisibleTranscriptMessage } from "./chat-stream-utils";
import { WorkNotes } from "./work/WorkNotes";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.Event = Event;
globals.HTMLElement = HTMLElement;
globals.Element = Element;
globals.Node = Node;
globals.IS_REACT_ACT_ENVIRONMENT = true;

function asyncResult(details: unknown, content = "Background job finished.\njobs/batch-1.log"): AgentMessage {
	return { role: "custom", customType: "async-result", content, details, timestamp: 1 };
}

function html(message: AgentMessage): string {
	return renderToStaticMarkup(
		<I18nProvider>
			<CustomMessageCard message={message} />
		</I18nProvider>,
	);
}

/** The card's markup once its disclosure row is opened: an output stays out of the page until then. */
async function openedHtml(message: AgentMessage): Promise<string> {
	const container = document.createElement("div");
	document.body.append(container);
	const root = createRoot(container as unknown as Element);
	await act(async () =>
		root.render(
			<I18nProvider>
				<CustomMessageCard message={message} />
			</I18nProvider>,
		),
	);
	const row = container.querySelector('button[aria-expanded="false"]');
	await act(async () => row?.dispatchEvent(new Event("click", { bubbles: true })));
	const markup = container.innerHTML;
	await act(async () => root.unmount());
	container.remove();
	return markup;
}

describe("async-result card", () => {
	it("renders one row per delivered job, its kind in words", () => {
		const markup = html(
			asyncResult({
				jobs: [
					{ jobId: "batch-1", type: "bash", label: "gui tests", durationMs: 1200 },
					{ jobId: "batch-2", type: "task", label: "audit sweep", durationMs: 4200 },
				],
			}),
		);

		expect(markup).toContain("gui tests");
		expect(markup).toContain("audit sweep");
		expect(markup).toContain("Background job completed · Run command · batch-1 · 1.2s");
		expect(markup).toContain("Background job completed · Subagent · batch-2 · 4.2s");
		expect(markup).not.toContain("[bash]");
		expect(markup).not.toContain("[task]");
	});

	it("says whether a job's long output is open on its more-lines toggle", async () => {
		const output = Array.from({ length: 8 }, (_, line) => `line ${line + 1}`).join("\n");
		const message = asyncResult({ jobs: [{ jobId: "batch-1", type: "bash", label: "gui tests" }] }, output);
		expect(html(message)).not.toContain("more line");
		expect(await openedHtml(message)).toMatch(/<button[^>]*aria-expanded="false"[^>]*>[^<]*more line/);
	});

	it("names a subagent job once when its id is its label", () => {
		const markup = html(
			asyncResult({ jobs: [{ jobId: "Sleeper", type: "task", label: "Sleeper", durationMs: 67_000 }] }),
		);
		expect(markup.replace(/<[^>]+>/g, " ").match(/Sleeper/g)).toHaveLength(1);
	});

	it("shows the delivery text instead of inventing a job row when no jobs arrived", () => {
		// The card used to fold the whole `details` object into one fake job, so
		// a malformed batch claimed an `[job]` named "unknown".
		const markup = html(asyncResult({ meta: { source: "background job delivery" } }, "Nothing to report."));

		expect(markup).toContain("Nothing to report.");
		expect(markup).not.toContain("unknown");
		expect(markup).not.toContain("[job]");
	});
});

describe("standalone cards", () => {
	const card = (customType: string, details: unknown, content = "") =>
		html({ role: "custom", customType, content, details, display: true, timestamp: 1 });

	it("frame advisor, skill and handoff as colorless hairline cards with cased labels", () => {
		const advisor = card("advisor", { notes: [{ note: "Pin the server.", severity: "concern" }] });
		const skill = card("skill-prompt", { name: "release-checklist" }, "Run the checklist.");
		const handoff = card("handoff", {}, "<handoff-context>Carry on.</handoff-context>");
		for (const markup of [advisor, skill, handoff]) {
			expect(markup).toContain("border-(--sc-line)");
			expect(markup).not.toContain("--sc-custom-msg");
			expect(markup).not.toContain("uppercase");
			expect(markup).not.toContain("shadow");
		}
		expect(advisor).toContain(">Advisor<");
		expect(advisor).toContain(">Concern<");
		// The severity is the one state mark that keeps its color.
		expect(advisor).toContain("--sc-warning-soft");
		expect(skill).toContain(">Skill<");
		expect(skill).toContain('aria-expanded="false"');
		expect(skill).toContain("omp-disclosure-chevron");
		expect(handoff).toContain(">Handoff<");
	});

	it("folds advisor notes past the first ones behind a counted button", () => {
		const notes = Array.from({ length: 5 }, (_, n) => ({ note: `Note ${n + 1}.` }));
		const markup = card("advisor", { notes });
		expect(markup).toContain("Note 1.");
		expect(markup).not.toContain("Note 5.");
		expect(markup).toMatch(/<button[^>]*type="button"[^>]*>Show \d+ more notes?<\/button>/);
	});

	it("shows money in an advisor note as text, never as math", async () => {
		await preloadMarkdownPipeline();
		const note =
			"월 $149 결론을 정정하세요. 공식 https://aws.amazon.com/cloudfront/pricing/pay-as-you-go/ 에 'Always Free: 월 인터넷 전송 1TB, HTTP(S) 1천만 요청'이 있어 S3 1TB 보관 + $26/월이고, 무료분을 소진한 경우만 약 $149입니다";
		const markup = card("advisor", { notes: [{ note, severity: "concern" }] });
		expect(markup).not.toContain("katex");
		expect(markup).toContain("월 $149 결론을 정정하세요.");
		expect(markup).toContain("보관 + $26/월이고");
		expect(markup).toContain("약 $149입니다");
	});

	it("names no skill rather than an English placeholder when stock sent none", () => {
		const skill = card("skill-prompt", {});
		expect(skill).toContain(">Skill<");
		expect(skill).not.toContain("unknown");
		// Nothing to open: the header is not a button.
		expect(skill).not.toContain("<button");
	});
});

it("previews the human summary inside stock task completion envelopes", async () => {
	const message = asyncResult(
		{ jobs: [{ jobId: "AlphaCounter", type: "task", label: "AlphaCounter" }] },
		'<system-notice>\nBackground job AlphaCounter has completed. Resume your work using the result below.\n<task-result id="AlphaCounter" agent="task" status="completed" duration="11.6s">\n<meta lines="3" size="46B" />\n<output>\n{\n  "summary": "alpha.txt contains 3 lines."\n}\n</output>\n</task-result>\n\nAlphaCounter is now idle — message it via `write agent://AlphaCounter` to follow up.\n</system-notice>',
	);
	expect(workNoteSummary(message).source).toBe("AlphaCounter");
	expect(workNoteSummary(message).body).toBe("alpha.txt contains 3 lines.");
	const preview = renderToStaticMarkup(
		<I18nProvider>
			<WorkNotes messages={[message]} />
		</I18nProvider>,
	);
	expect(preview).toContain("alpha.txt contains 3 lines.");
	expect(preview).not.toContain("system-notice");
	expect(preview).not.toContain("task-result");
	// Full completion details keep their existing disclosure/body renderer.
	expect(html(message)).not.toContain("task-result");
	expect(await openedHtml(message)).toContain("task-result");
});

it("previews parsed bash delivery output and strips launch notification envelopes", () => {
	expect(
		workNoteSummary(
			asyncResult(
				{ jobs: [{ jobId: "bg-7", type: "bash", label: "build" }] },
				"<system-notice>\nBackground job bg-7 has completed.\nBUILD_OUTPUT\nSecond line\n</system-notice>",
			),
		).body,
	).toBe("BUILD_OUTPUT");
	expect(
		workNoteSummary({
			role: "custom",
			customType: "launch-completion",
			content: "<system-notice>\nSupervised process smoke failed with exit code 1.\n</system-notice>",
			details: { daemons: [{ name: "smoke", state: "failed", exitCode: 1 }] },
		}).body,
	).toBe("Supervised process smoke failed with exit code 1.");
});

describe("recap card", () => {
	const recap: AgentMessage = {
		role: "custom",
		customType: "recap",
		content: "You are wiring the recap card. Next: run the checks.",
		display: true,
		details: { recap: "full reply" },
		timestamp: 1,
	};

	it("is one quiet muted line with its label, not a bordered card", () => {
		const markup = renderToStaticMarkup(
			<I18nProvider>
				<RecapCard message={recap} />
			</I18nProvider>,
		);
		expect(markup).toContain("data-recap");
		expect(markup).toContain("Recap");
		expect(markup).toContain("You are wiring the recap card. Next: run the checks.");
		expect(markup).not.toContain("border");
	});

	it("renders nothing for an empty recap", () => {
		const markup = renderToStaticMarkup(
			<I18nProvider>
				<RecapCard message={{ ...recap, content: "  " }} />
			</I18nProvider>,
		);
		expect(markup).toBe("");
	});
});

describe("session report line", () => {
	const mail = (details: Record<string, unknown>): AgentMessage => ({
		role: "custom",
		customType: "momo.mail",
		content: "<momo-mail …>",
		display: true,
		details,
		timestamp: 1,
	});

	it("is one closed line naming the sender and the kind, with no body and never the model-facing envelope", () => {
		const markup = renderToStaticMarkup(
			<I18nProvider>
				<MailNote
					message={mail({
						id: "static-done",
						kind: "done",
						from: "abc",
						fromTitle: "Part A",
						text: "A finished",
						files: ["src/a.ts"],
						checks: [{ command: "bun test", passed: true }],
					})}
				/>
			</I18nProvider>,
		);
		expect(markup).toContain('data-agent-mail="done"');
		expect(markup).toContain("Part A");
		expect(markup).toContain('aria-expanded="false"');
		expect(markup).toContain("A finished");
		expect(markup).not.toContain("src/a.ts");
		expect(markup).not.toContain("momo-mail");
	});

	it("keeps a question collapsed with its warning tint", () => {
		const markup = renderToStaticMarkup(
			<I18nProvider>
				<MailNote message={mail({ id: "static-question", kind: "question", from: "abc", text: "Keep it?" })} />
			</I18nProvider>,
		);
		expect(markup).toContain('aria-expanded="false"');
		expect(markup).toContain("Keep it?");
		expect(markup).toContain("--sc-warning");
	});

	it("hides silent close/delete cleanup receipts (including legacy ones) while keeping real notes and closed-tab notices", () => {
		const legacyDeleted = mail({
			id: "close:/s/worker.jsonl:1700000:boss",
			kind: "note",
			from: "boss",
			fromTitle: "첫 인사",
			text: 'Deleted "Worker A".',
		});
		const legacyClosed = mail({
			id: "close:/s/worker.jsonl:1700001:boss",
			kind: "note",
			from: "boss",
			fromTitle: "첫 인사",
			text: 'Closed "Worker B" (its session stays saved).',
		});
		const legacyThrowaway = mail({
			id: "throwaway::/s/tmp.jsonl",
			kind: "note",
			from: "kid",
			fromTitle: "Temp worker",
			text: 'Deleted "Temp worker" after its work ended.',
		});
		const explicitSilent = mail({
			id: "custom-silent",
			kind: "note",
			from: "kid",
			fromTitle: "Worker",
			text: "Quiet bookkeeping",
			silent: true,
		});
		for (const receipt of [legacyDeleted, legacyClosed, legacyThrowaway, explicitSilent]) {
			expect(isVisibleTranscriptMessage(receipt)).toBe(false);
			expect(
				renderToStaticMarkup(
					<I18nProvider>
						<MailNote message={receipt} />
					</I18nProvider>,
				),
			).toBe("");
		}

		// The closed session's own "closed this tab" notice and real agent notes stay visible.
		const closedTabNotice = mail({
			id: "close:/s/worker.jsonl:1700002:worker",
			kind: "note",
			from: "boss",
			fromTitle: "첫 인사",
			text: "closed this tab",
		});
		const realNote = mail({
			id: "note-1",
			kind: "note",
			from: "peer",
			fromTitle: "Reviewer",
			text: "Committing src/a.ts now.",
		});
		expect(isVisibleTranscriptMessage(closedTabNotice)).toBe(true);
		expect(isVisibleTranscriptMessage(realNote)).toBe(true);
		expect(
			renderToStaticMarkup(
				<I18nProvider>
					<MailNote message={realNote} />
				</I18nProvider>,
			),
		).toContain("Committing src/a.ts now.");

		// Silent cleanup receipts never pollute "Talking with".
		expect(talkingWith([legacyDeleted, legacyClosed, legacyThrowaway, realNote], new Set())).toEqual(["Reviewer"]);
	});
});
