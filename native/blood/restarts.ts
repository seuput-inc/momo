import { endedWithoutMessage } from "../../src/shared/restart-cuts";
import type { Compare } from "./verify";

const warning = "SYSTEM WARNING: Subagent ended without a final message.";
const reports = [
	"",
	"\n\t",
	"(no output)",
	"(no output) after 03 req",
	"(no output) after ０ req",
	"(no output) after  req",
	warning,
	warning + "!",
	"오류",
	"<abort-reason>stop</abort-reason>",
];
export function verifyRestarts(compare: Compare) {
	const blocks = reports.flatMap(text => [text, `<error>${text}</error>`, `<output>\n${text}\n</output>`]);
	const bodies = [
		...blocks,
		"<output>",
		"<error></output>",
		"<task-result2>",
		"<task-result_>",
		...blocks.flatMap(first => blocks.map(second => first + "\n" + second)),
	];
	const samples = bodies.flatMap(text => [
		text,
		`<task-result id="a">\n${text}\n</task-result>`,
		`\uFEFF${text}\u00a0`,
	]);
	compare("cut_empty", [null, ...samples], text => endedWithoutMessage(text ?? undefined));
}
