/**
 * Shared unwrapping and plugin-activation runner for the C1 mutation RPCs:
 * the command envelope may fail (`success:false, error`), and on success the
 * data payload carries `{ ok: boolean; error?: string }`.
 */

import type { RpcMarketplacePluginInfo, RpcResponse } from "../../../../shared/rpc-types";
import {
	capturePluginActivationOrigin,
	handlePluginActivation,
	isPluginActivationOriginActive,
} from "../../../lib/plugin-activation";

interface OkResult {
	ok?: boolean;
	error?: string;
}

/** Transport error or payload error; null when the mutation succeeded. */
export function mutationError(res: RpcResponse, fallback: string): string | null {
	if (!res.success) return res.error;
	const data = res.data as OkResult | undefined;
	return data?.ok === false ? (data.error ?? fallback) : null;
}

/** Payload `plugins` list for marketplace_action list_available ([] when absent). */
export function listAvailablePlugins(
	res: RpcResponse,
	fallback: string,
): { ok: true; plugins: RpcMarketplacePluginInfo[] } | { ok: false; error: string } {
	const error = mutationError(res, fallback);
	if (error !== null) return { ok: false, error };
	const data = res.data as { plugins?: unknown } | undefined;
	return { ok: true, plugins: Array.isArray(data?.plugins) ? (data.plugins as RpcMarketplacePluginInfo[]) : [] };
}

/**
 * Runs a plugin-mutating RPC, waits for any required origin-tab activation
 * restart, and invokes callbacks only while the origin tab remains active.
 */
export async function runPluginActivation(opts: {
	pluginId: string;
	expected: "enabled" | "disabled";
	run: () => Promise<RpcResponse>;
	/** When set, check `{ ok: false, error }` via `mutationError`; otherwise check `!res.success`. */
	unknownError?: string;
	onStart: () => void;
	onNoOrigin: () => void;
	onError: (error: unknown) => void;
	onSuccess: () => Promise<void>;
	onFinally: () => void;
}): Promise<void> {
	const origin = capturePluginActivationOrigin();
	if (!origin) {
		opts.onNoOrigin();
		return;
	}
	opts.onStart();
	try {
		const res = await opts.run();
		const failure =
			opts.unknownError !== undefined ? mutationError(res, opts.unknownError) : res.success ? null : res;
		if (failure !== null) {
			if (isPluginActivationOriginActive(origin)) opts.onError(failure);
			return;
		}
		const data = res.data as { activation?: string } | undefined;
		await handlePluginActivation(data?.activation, { pluginId: opts.pluginId, expected: opts.expected }, origin);
		if (!isPluginActivationOriginActive(origin)) return;
		await opts.onSuccess();
	} catch (cause) {
		if (isPluginActivationOriginActive(origin)) opts.onError(cause);
	} finally {
		opts.onFinally();
	}
}
