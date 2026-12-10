import { describe, expect, it } from "vitest";
import { type HostNoticeRoutes, routeHostAutopilotNotice } from "./autopilot-notice-route";
import type { AutopilotNoticeEvent } from "./remote/app-protocol";

/** `tabs`: the tab the core's pool names per `host|sessionFile` (sidecar-pool.test.ts asks the real one). */
function routes(tabs: Record<string, string>) {
	const heard: string[] = [];
	const table: HostNoticeRoutes = {
		tabFor: (host, sessionFile) => {
			heard.push(`ask:${host}|${sessionFile}`);
			return tabs[`${host}|${sessionFile}`] ?? null;
		},
		notifyTab: tabId => heard.push(`banner:${tabId}`),
		webPush: tabId => heard.push(`push:${tabId}`),
		banner: () => heard.push("plain"),
	};
	return { table, heard };
}

const notice: AutopilotNoticeEvent = {
	kind: "error",
	title: "Autopilot paused",
	body: "x",
	sessionPath: "/h/run.jsonl",
};

describe("routeHostAutopilotNotice", () => {
	it("a host's notice for a run this device shows reaches its tab's banner and this device's phones", () => {
		const { table, heard } = routes({ "h1|/h/run.jsonl": "view", "h2|/h/run.jsonl": "other-host" });
		routeHostAutopilotNotice(table, "h1", notice);
		expect(heard).toEqual(["ask:h1|/h/run.jsonl", "banner:view", "push:view"]);
	});

	it("with no tab on the run (the starter closed its view) it is a plain banner, and no phone push without a tab", () => {
		const { table, heard } = routes({ "h1|/h/other.jsonl": "x" });
		routeHostAutopilotNotice(table, "h1", notice);
		routeHostAutopilotNotice(table, "h1", { ...notice, sessionPath: undefined });
		expect(heard).toEqual(["ask:h1|/h/run.jsonl", "plain", "plain"]);
	});
});
