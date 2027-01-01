import { asyncJobResults, completionNoticeText } from "../../src/shared/async-results";
import type { Compare } from "./verify";

export function verifyNotices(compare: Compare) {
	const tags = [
		"",
		"<system-notice>",
		"</system-notice>",
		"<system-notice\r\n>",
		"</system-notice\u00a0>",
		"<system-notice x>",
		"<System-notice>",
		"<system-notice",
		"<system-notice/>",
	];
	const bodies = [
		"",
		"x",
		"\n\t",
		"🍑\n가",
		"\uFEFF one\u3000",
		"first<system-notice>second",
		"<system-<system-notice>notice>",
	];
	compare(
		"notice_text",
		tags.flatMap(start => tags.flatMap(end => bodies.map(body => start + body + end))),
		completionNoticeText,
	);
	const lines = ["\n", "\r", "\r\n", "\u2028", "\u2029"];
	const headers = [
		"── Job a ──",
		"── Job b (run) ──  ",
		"── Job 🍑\t(두\n줄) ──",
		"── Job a () ──",
		"── Job a  ──",
		"── Job  ──",
		"── Job b (open ──",
		"── Job a ── extra",
		" ── Job a ──",
		"── Job a ──\uFEFF",
		"── Job a (title)) ──",
	];
	const contents = [
		"",
		"sent",
		"sent\n OK",
		"sent\n(no output)",
		"sent\n<output>failed</output>",
		...lines.flatMap(nl =>
			headers.flatMap(h => [
				[h, " 🍑 "].join(nl),
				["<system-notice>sent", h, "one", "── Job b ──", "two", "── Job a ──", "last</system-notice>"].join(nl),
				["preamble", "── Job a ──", "first", h, "", "── Job a ──"].join(nl),
				["sent", h, "", "── Job b ──", nl, "hello", "</system-notice>"].join(nl),
			]),
		),
	];
	compare(
		"notice_results",
		contents.flatMap(content => [[], ["a"], [""], ["a", "b"], ["🍑"]].map(ids => ({ content, ids }))),
		({ content, ids }) =>
			Array.from(
				asyncJobResults(
					content,
					ids.map(jobId => ({ jobId })),
				),
				([id, text]) => ({ id, text }),
			),
	);
}
