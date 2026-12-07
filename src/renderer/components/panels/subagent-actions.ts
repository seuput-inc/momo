/** Subagent stop/revive RPC actions shared by Agents › Live and sidebar rows. */

import type { TabRpc } from "../../lib/tab-rpc";
import { toast, toastError } from "../../stores/toast";

const REASON_KEY: Record<string, string> = {
	advisor_readonly: "agentHub.hub.reason.advisorReadonly",
	main_agent: "agentHub.hub.reason.mainAgent",
	not_found: "agentHub.hub.reason.notFound",
	not_parked: "agentHub.hub.reason.notParked",
};

/** Runs abort/revive on the subagent's tab; returns true only when confirmed. */
export async function runSubagentAction(
	rpc: Pick<TabRpc, "abortSubagent" | "reviveSubagent">,
	id: string,
	action: "abort" | "revive",
	t: (key: string, params?: Record<string, string | number>) => string,
): Promise<boolean> {
	const failTitle = t(action === "abort" ? "agentHub.hub.abortAgentFailed" : "agentHub.hub.reviveFailed");
	try {
		const res = await (action === "abort" ? rpc.abortSubagent(id) : rpc.reviveSubagent(id));
		if (!res.success) {
			toastError({ title: failTitle, error: res });
			return false;
		}
		const data = res.data as { ok?: boolean; reason?: string } | undefined;
		if (!data?.ok) {
			toast({
				variant: "error",
				title: failTitle,
				message: t((data?.reason && REASON_KEY[data.reason]) || "agentHub.hub.reason.abortFailed"),
			});
			return false;
		}
		return true;
	} catch (cause) {
		toastError({ title: failTitle, error: cause });
		return false;
	}
}
