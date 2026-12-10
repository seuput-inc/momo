/**
 * Where an Autopilot notice a paired host sent this device (`host.autopilotNotice`) goes: the tab of this device that
 * shows the run's session hears it like a run of its own, this computer's banner on that tab and the phones paired to
 * this computer (Web Push, which a phone viewing the host's run through this computer would otherwise never get); with
 * no such tab, a plain banner. Each route keeps its own switch (`notifyTab` and `banner` check this computer's).
 *
 * The core's pool finds that tab (`hostNoticeTab`, pool/api.rs `host_notice_tab`): the first tab in `resumeFacts`
 * order on that host's session file. Main only carries the notice out by the route the core picked.
 */
import type { AutopilotNoticeEvent } from "./remote/app-protocol";

export interface HostNoticeRoutes {
	/** The tab here showing `host`'s run on `sessionFile`, or null (`SidecarPool.hostNoticeTab`). */
	tabFor(host: string, sessionFile: string): string | null;
	notifyTab(tabId: string, notice: AutopilotNoticeEvent): void;
	webPush(tabId: string, notice: AutopilotNoticeEvent): void;
	banner(notice: AutopilotNoticeEvent): void;
}

export function routeHostAutopilotNotice(routes: HostNoticeRoutes, host: string, notice: AutopilotNoticeEvent): void {
	const tabId = notice.sessionPath ? routes.tabFor(host, notice.sessionPath) : null;
	if (tabId === null) {
		routes.banner(notice);
		return;
	}
	routes.notifyTab(tabId, notice);
	routes.webPush(tabId, notice);
}
