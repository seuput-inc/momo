/**
 * Preview Memory Saver's inputs from main: the person's policy (index.ts), the computer's sleep and wake, and memory
 * pressure samples. The saver itself (its rules, timers and the frees of hidden tabs) runs with the Preview's logical
 * tab table in the shell (`tauri-shell/src/preview/tabs/memory.rs`, B3-50 #439); this forwards what only main hears.
 */
import type { PreviewMemorySaverPolicy } from "../../shared/preview-memory-saver";
import type { MemoryPressure } from "../memory-sampler";
import { previewTabsHost } from "../shell-host/shell-calls";

type Forward = (params: Record<string, unknown>) => void;

const shellForward: Forward = params => {
	void previewTabsHost()
		?.call("memory", params)
		.catch(() => {});
};

export class PreviewMemorySaver {
	readonly #forward: Forward;
	constructor(forward: Forward = shellForward) {
		this.#forward = forward;
	}

	configure(policy: PreviewMemorySaverPolicy): void {
		this.#forward({ op: "configure", enabled: policy.enabled, idleMs: policy.idleMs });
	}

	suspend(): void {
		this.#forward({ op: "suspend" });
	}

	resume(): void {
		this.#forward({ op: "resume" });
	}

	sample(pressure: MemoryPressure | null | undefined): void {
		this.#forward({ op: "sample", pressure: pressure ?? null });
	}
}

let installed: PreviewMemorySaver | null = null;

/** The app's one Memory Saver input: main configures it and feeds it (index.ts). */
export function previewMemorySaver(): PreviewMemorySaver {
	installed ??= new PreviewMemorySaver();
	return installed;
}
