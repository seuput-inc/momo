/**
 * The all-sessions board reads every computer's sessions and summaries through that computer's active local profile:
 * a project another profile owns stays off the board, though a tab there is still open and its summary still live.
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { SessionInfo } from "../../../shared/ipc-types";
import type { SessionSummary } from "../../../shared/session-summary";
import type { SidebarProjectsState } from "../../../shared/sidebar-projects";
import { resetLastReadForTest } from "../../lib/last-read";
import { LOCAL_SUMMARIES, useHostedSessionsStore } from "../../stores/hosted-sessions";
import { useRemoteStore } from "../../stores/remote";
import { useSidebarProjects } from "../../stores/sidebar-projects";
import type { BoardComputer } from "./board-cards";
import { useBoardComputers } from "./use-board";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Element,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
});

const HOST = "dev-studio";

function session(path: string, cwd: string): SessionInfo {
	return {
		path,
		id: path,
		title: path,
		cwd,
		created: "2026-01-01T00:00:00Z",
		modified: "2026-01-01T00:00:00Z",
		messageCount: 2,
		size: 10,
		status: "complete",
		firstMessage: "hi",
	};
}

function summary(sessionPath: string, cwd: string): SessionSummary {
	return { sessionPath, tabId: `tab:${sessionPath}`, cwd, kind: "agent", status: "running", agents: [] };
}

const SESSIONS: Record<string, SessionInfo[]> = {
	local: [session("/work/app/a.jsonl", "/work/app"), session("/clients/app/b.jsonl", "/clients/app")],
	[HOST]: [session("/s/app.jsonl", "/code/app"), session("/s/web.jsonl", "/code/web")],
};

const LISTS: Record<string, SidebarProjectsState> = {
	local: {
		projects: [
			{ path: "/work/app", addedAt: 1 },
			{ path: "/clients/app", addedAt: 2 },
		],
		removed: [],
		worktrees: { "/wt/gui-app-1234567": "/clients/app" },
		foreign: ["/clients/app"],
	},
	[HOST]: {
		projects: [
			{ path: "/code/app", addedAt: 1 },
			{ path: "/code/web", addedAt: 2 },
		],
		removed: [],
		worktrees: {},
		foreign: ["/code/web"],
	},
};

const omp = {
	sessions: {
		listShared: async (device?: string) => ({ version: "test.1", sessions: SESSIONS[device ?? "local"] ?? [] }),
	},
	events: { onSessionsChanged: vi.fn(() => () => {}) },
	sidebarProjects: {
		command: vi.fn(async (_request: unknown, device?: string) => LISTS[device ?? "local"]),
		onState: () => () => {},
	},
};
Object.assign(window as unknown as Record<string, unknown>, { omp });

let root: Root | null = null;
let computers: BoardComputer[] = [];

function Probe() {
	computers = useBoardComputers();
	return null;
}

afterEach(async () => {
	await act(async () => root?.unmount());
	root = null;
	useSidebarProjects.getState().reset();
	useRemoteStore.getState().reset();
	useHostedSessionsStore.setState({ summaries: {} });
	resetLastReadForTest();
});

describe("useBoardComputers across local profiles", () => {
	it("leaves another profile's projects off the board, on this computer and on a paired host", async () => {
		useRemoteStore.getState().apply({
			tailnet: "ready",
			host: {
				enabled: false,
				name: "laptop",
				port: null,
				addresses: [],
				listenError: null,
				peers: [],
				keepAwake: true,
				keepingAwake: false,
				usedBy: [],
			},
			hosts: [{ deviceId: HOST, name: "studio", state: "online" }],
			forgotten: [],
		});
		useHostedSessionsStore.setState({
			summaries: {
				[LOCAL_SUMMARIES]: {
					version: "test.1",
					sessions: [
						summary("/work/app/live.jsonl", "/work/app"),
						summary("/clients/app/live.jsonl", "/clients/app/src"),
						summary("/wt/gui-app-1234567/live.jsonl", "/wt/gui-app-1234567"),
					],
				},
				[HOST]: {
					version: "test.1",
					sessions: [summary("/s/app-live.jsonl", "/code/app"), summary("/s/web-live.jsonl", "/code/web")],
				},
			},
		});
		root = createRoot(document.body as unknown as globalThis.Element);
		await act(async () => root?.render(<Probe />));
		await vi.waitFor(() => {
			expect(computers[0]?.sessions.map(row => row.cwd)).toEqual(["/work/app"]);
			expect(computers[1]?.sessions.map(row => row.cwd)).toEqual(["/code/app"]);
		});
		expect(computers[0]?.summaries.map(row => row.sessionPath)).toEqual(["/work/app/live.jsonl"]);
		expect(computers[1]?.device).toBe(HOST);
		expect(computers[1]?.summaries.map(row => row.sessionPath)).toEqual(["/s/app-live.jsonl"]);
		// The host's list is read for its profile view as the sidebar reads it.
		expect(omp.sidebarProjects.command).toHaveBeenCalledWith({ action: "get" }, HOST);
	});
});
