import { completionNoticeText } from "../../src/shared/async-results";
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
}
