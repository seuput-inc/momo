/** Main supplies the power source. The core already owns the work and host policies and their quiet periods. */
import { core } from "../core/process";

type Log = (message: string, details: Record<string, unknown>) => void;

export interface LidAwake {
	setOnAc(onAc: boolean): void;
	dispose(): Promise<void>;
}

export function createLidAwake(options: { userData: string; onAc: boolean; log: Log }): LidAwake {
	const client = core();
	const { userData, log } = options;
	let onAc = options.onAc;
	let closed: Promise<void> | undefined;
	const offLog = client.on("keepAwake.lidLog", data => {
		const { message, details } = data as { message: string; details: Record<string, unknown> };
		log(message, details);
	});
	const publish = () => {
		void client.call("keepAwake.lidPower", { userData, onAc }).catch((error: unknown) => {
			log("failed", { step: "power", error: String(error) });
		});
	};
	const offReady = client.on("ready", publish);
	publish();
	return {
		setOnAc(value) {
			if (closed || value === onAc) return;
			onAc = value;
			publish();
		},
		dispose() {
			if (!closed) {
				offReady();
				closed = client
					.call("keepAwake.lidClose", { userData }, { timeoutMs: Infinity })
					.then(() => {})
					.finally(offLog);
				// The quit hook collects this receipt after closing the windows.
				void closed.catch(() => {});
			}
			return closed;
		},
	};
}
