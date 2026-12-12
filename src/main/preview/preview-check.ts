/**
 * The Preview check's judge: the tab's omp (`judge_available`, `judge_preview_check`), the one part of the check left in
 * main because the tab's RPC client is main's. The core runs the check (`preview.visualize`, `crates/core/src/ipc/
 * preview.rs`, with `momo_base::visuals::check`): it asks `probe` once and `judge` with the picture it captured.
 */
import type { PortHandlers } from "../core/ports";
import type { RpcClient } from "../rpc-client";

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

/** The port the core's check asks: whether the tab's judge is there within `ms`, and its word on `image`. */
export function tabJudge(enabled: () => boolean, rpc: Pick<RpcClient, "command">): PortHandlers {
	return {
		probe: async ({ ms }: { ms: number }) => {
			if (!enabled() || !(ms > 0)) return false;
			const deadline = Date.now() + ms;
			const response = await rpc.command({ type: "judge_available" }, ms);
			return (
				Date.now() < deadline &&
				response.success === true &&
				(response.data as { available?: unknown } | undefined)?.available === true
			);
		},
		judge: async ({ image, ms }: { image: { data: string; mimeType: "image/png" }; ms: number }) => {
			const response = await rpc.command({ type: "judge_preview_check", image }, ms);
			return response.success ? response.data : null;
		},
	};
}
