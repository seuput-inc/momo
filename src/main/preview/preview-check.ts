/** The window's page and the tab's omp are the two host callbacks of the core's visual.check. */
import type { PreviewProblem as PreviewVerdict } from "../../../resources/gui-bridge/modes/judge-assist-contracts";
import { CorePort } from "../core/ports";
import { core } from "../core/process";
import type { RpcClient } from "../rpc-client";
import type { VisualPages } from "./visuals";

export type { PreviewVerdict };
export type PreviewCheckOutcome = PreviewVerdict | "unchecked";

export interface PreviewImage {
	data: string;
	mimeType: "image/png";
}

/** A background tab has no window revealing the page for it. */
export const PREVIEW_CHECK_BEHIND_MS = 400;
/** End-to-end budget, including transport to and from the core. */
const TOTAL_MS = 4000;

/** `promise`'s value, or null once `ms` passed (its late answer is dropped). */
export async function withDeadline<T>(promise: Promise<T>, ms: number): Promise<T | null> {
	let timer: NodeJS.Timeout | undefined;
	const expired = new Promise<null>(resolve => {
		timer = setTimeout(() => resolve(null), ms);
	});
	try {
		return await Promise.race([promise, expired]);
	} finally {
		clearTimeout(timer);
	}
}

export function createTabCheck(options: {
	enabled: () => boolean;
	inFront: () => boolean;
	pages: Pick<VisualPages, "capture" | "flag">;
	rpc: Pick<RpcClient, "command"> | null;
}) {
	const { enabled, inFront, pages, rpc } = options;
	return async (visualId: string, version: number, mayCapture = true): Promise<PreviewCheckOutcome | null> => {
		if (!enabled() || !rpc) return null;
		const startedAt = Date.now();
		const deadline = startedAt + TOTAL_MS;
		let available = false;
		// The check owns this one image. Only the tab's judge receives its pixels.
		let image: PreviewImage | null = null;
		const port = new CorePort({
			probe: async (probeDeadline: number) => {
				const ms = probeDeadline - Date.now();
				if (ms <= 0) return false;
				const response = await rpc.command({ type: "judge_available" }, ms);
				available =
					Date.now() < probeDeadline &&
					response.success === true &&
					(response.data as { available?: unknown } | undefined)?.available === true;
				return available;
			},
			capture: async (captureDeadline: number) => {
				const ms = captureDeadline - Date.now();
				if (ms <= 0) return false;
				image = await pages.capture(visualId, version, ms, inFront() ? ms : PREVIEW_CHECK_BEHIND_MS);
				return image !== null;
			},
			judge: async () => {
				const ms = deadline - Date.now();
				if (!image || ms <= 0) return null;
				const response = await rpc.command({ type: "judge_preview_check", image }, ms);
				return response.success ? response.data : null;
			},
		});
		try {
			const { result } = await core().call<PreviewCheckOutcome | null>(
				"visual.check",
				{ port: port.id, startedAt, deadline, mayCapture },
				{ timeoutMs: TOTAL_MS },
			);
			if (Date.now() >= deadline) return available ? "unchecked" : null;
			if (result === "error" || result === "blank") pages.flag(visualId, version, result);
			return result;
		} catch {
			return available ? "unchecked" : null;
		} finally {
			port.close();
		}
	};
}
