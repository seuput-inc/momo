/** Node version and hub failure count and the redactor shared with stock's session dumps. The core builds
 * both the Copy diagnostics report and the report in a ZIP from the same native sources. */
import { redactDiagnosticsText } from "../../resources/gui-bridge/redactor";
import { CorePort } from "./core/ports";
import { core } from "./core/process";

interface DiagnosticsHostFacts {
	node: string;
	cutOffCallers: number;
}

/** A log entry must be redacted in full before its display limit is applied. */
type DiagnosticLine = string | { log: string };
const MAX_LINE_CHARS = 3_000;

export function redactDiagnosticsReport(lines: DiagnosticLine[]): string {
	const text = lines.map(line => {
		if (typeof line === "string") return line;
		const clean = redactDiagnosticsText(line.log);
		return clean.length <= MAX_LINE_CHARS ? clean : `${clean.slice(0, MAX_LINE_CHARS).toWellFormed()}…`;
	});
	return redactDiagnosticsText(text.join("\n"));
}

export function registerDiagnosticsIpc(hostFacts: () => DiagnosticsHostFacts): { push(): void; close(): void } {
	const port = new CorePort(
		{
			redact: ({ args: [lines] }: { args: [DiagnosticLine[]] }) => redactDiagnosticsReport(lines),
		},
		hostFacts,
	);
	const connect = () => {
		void core()
			.call("diagnostics.redactor", { port: port.id, ...port.first() })
			.catch(() => {});
	};
	connect();
	const offReady = core().on("ready", connect);
	return {
		push() {
			if (core().generation) port.push();
		},
		close() {
			offReady();
			port.close();
		},
	};
}
