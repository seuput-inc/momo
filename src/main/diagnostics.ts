/** The live Node facts and the redactor shared with stock's session dumps. The core builds
 * both the Copy diagnostics report and the report in a ZIP from the same native sources. */
import { redactDiagnosticsText } from "../../resources/gui-bridge/redactor";
import { CorePort } from "./core/ports";
import { core } from "./core/process";

interface DiagnosticsHostFacts {
	node: string;
	paired: { hosts: string[]; devices: string[] };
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

export function registerDiagnosticsIpc(hostFacts: () => DiagnosticsHostFacts): { close(): void } {
	const port = new CorePort({
		hostFacts,
		redact: ({ args: [lines] }: { args: [DiagnosticLine[]] }) => redactDiagnosticsReport(lines),
	});
	const connect = () => {
		void core()
			.call("diagnostics.ipcPort", { port: port.id })
			.catch(() => {});
	};
	connect();
	const offReady = core().on("ready", connect);
	return {
		close() {
			offReady();
			port.close();
		},
	};
}
