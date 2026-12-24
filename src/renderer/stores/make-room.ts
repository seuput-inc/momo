import { translate } from "../lib/i18n";
import { runManualMaintenance } from "../lib/messages";
import { createTabRpc } from "../lib/tab-rpc";
import type { useSessionStore } from "./session";
import { sessionRuntime } from "./session-runtime-context";
import { compactedUntil } from "./tab-ready-gate";
import { toast, toastError } from "./toast";

/**
 * Compacts the conversation with the model it runs on, before a switch to one it outgrew. False keeps that model.
 * Loaded on that switch alone, outside the phone's first screen.
 */
export async function makeRoom(
	tabId: string | null,
	session: Pick<typeof useSessionStore, "getState">,
): Promise<boolean> {
	const runtime = sessionRuntime(tabId);
	const rpc = runtime ? createTabRpc(runtime.command) : window.omp.rpc;
	// A message held for the switch waits this out too, off its own clock.
	compactedUntil.set(tabId, Number.POSITIVE_INFINITY);
	const { response, cancelled, skipped } = await runManualMaintenance("compact", () => rpc.compact(), tabId).finally(
		() => compactedUntil.set(tabId, Date.now()),
	);
	if (cancelled) toast({ variant: "info", message: translate("command.compactCancelled") });
	else if (session.getState().isCompacting)
		// It outlived the wait for its answer. The switch did not happen, whatever the compaction still does.
		toastError({ title: translate("modelPicker.failed"), error: response });
	else if (!skipped && !response.success)
		toastError({ title: translate("modelPicker.compactFailed"), error: response });
	else {
		if (!skipped) toast({ variant: "info", message: translate("modelPicker.compactedSwitching") });
		return true;
	}
	return false;
}
