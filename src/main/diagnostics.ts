/** Only a hosted launch has these two counters. Reports and log redaction stay in the core. */
import { core } from "./core/process";

interface DiagnosticsHostFacts {
	node: string;
	cutOffCallers: number;
}

export function registerDiagnosticsIpc(hostFacts: () => DiagnosticsHostFacts): { push(): void; close(): void } {
	const publish = () => {
		void core()
			.call("diagnostics.hostFacts", hostFacts())
			.catch(() => {});
	};
	publish();
	const offReady = core().on("ready", publish);
	return {
		push() {
			if (core().generation) publish();
		},
		close: offReady,
	};
}
