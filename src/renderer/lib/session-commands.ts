/**
 * What the app's own keys and menu run on the focused session. The command registry's rows run the same functions;
 * they live apart because the registry loads after the first screen (command-menu.ts).
 */
import type { RpcResponse } from "../../shared/rpc-types";
import { type SessionStore, useSessionStore } from "../stores/session";
import {
	focusedSessionRuntime,
	sessionRuntime,
	sessionRuntimeStore,
	withSessionRuntime,
} from "../stores/session-runtime-context";
import { toast, toastError } from "../stores/toast";
import { translate } from "./i18n";
import { createTabRpc, type TabRpc } from "./tab-rpc";

/** RPC client bound to the focused tab runtime, falling back to `window.omp.rpc`. */
export const focusedRpc = (): TabRpc => {
	const runtime = focusedSessionRuntime();
	return runtime ? createTabRpc(runtime.command) : window.omp.rpc;
};

/**
 * Runtime toggle applier (mirrors SettingsWindow's apply* pattern): toast on
 * RPC failure, otherwise apply the returned state to the owning store so the
 * UI reflects the server truth immediately instead of waiting for a push.
 */
export async function runSessionCommand(
	promise: Promise<RpcResponse>,
	title: string,
	apply?: (data: unknown) => void,
): Promise<void> {
	const runtime = focusedSessionRuntime();
	const sessionId = useSessionStore.getState().sessionId;
	try {
		const res = await promise;
		if (!res.success) {
			toastError({ title, error: res });
			return;
		}
		if (!apply) return;
		if (runtime) {
			if (
				sessionRuntime(runtime.tabId) !== runtime ||
				sessionRuntimeStore<SessionStore>(runtime.tabId, "session")?.getState().sessionId !== sessionId
			)
				return;
			withSessionRuntime(runtime.tabId, () => apply(res.data));
		} else if (useSessionStore.getState().sessionId === sessionId) apply(res.data);
	} catch (cause) {
		toastError({ title, error: cause });
	}
}

/** Restart the focused tab's sidecar without interrupting an active turn. */
export async function restartSidecarFromGui(): Promise<void> {
	const runtime = focusedSessionRuntime();
	const session = runtime
		? sessionRuntimeStore<SessionStore>(runtime.tabId, "session")?.getState()
		: useSessionStore.getState();
	if (session?.isStreaming || session?.isCompacting) {
		toast({ variant: "warning", message: translate("sessionSwitch.busyBlocked") });
		return;
	}
	try {
		await window.omp.sidecar.restart({ tabId: runtime?.tabId, sessionPath: session?.sessionFile ?? undefined });
		toast({ variant: "info", message: translate("settings.launch.restarting") });
	} catch (cause) {
		toastError({ title: translate("app.actionFailed"), error: cause });
	}
}

/** Run the last failed turn again; says so when there was none. */
export async function retryFailedTurn(rpc: TabRpc): Promise<void> {
	const response = await rpc.retry();
	if (!response.success) throw new Error(response.error);
	const data = response.data as { retried?: boolean } | undefined;
	if (!data?.retried) {
		toast({
			variant: "warning",
			title: translate("palette.retryNothing"),
			message: translate("palette.retryNothingDesc"),
		});
	}
}
