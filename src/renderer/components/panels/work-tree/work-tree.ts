/**
 * Side panel › Work tree: every session of this window that has a family, as one tree each
 * (session, subagents, opened sessions and worktree branches), plus active hosted sessions.
 */

import type { Billing } from "../../../../../resources/gui-bridge/model-setup-contracts";
import type { AgentChildUsage, AgentReviewItem, ClosedChild } from "../../../../shared/agent-control";
import type { SubagentSnapshot } from "../../../../shared/rpc-types";
import { type SessionSummary, type SummaryAgent, summaryAgentSnapshot } from "../../../../shared/session-summary";
import { sessionRun } from "../../../lib/session-run";
import { type CostKinds, costKinds, NO_COST } from "../../../lib/spend";
import type { SessionTab } from "../../../stores/tabs";
import {
	buildSubagentFamilyRows,
	CHILD_TOKEN,
	type ChildUsage,
	type FamilyKind,
	type FamilyState,
	isFoldedSubagent,
	subagentFamilyState,
} from "../../layout/sidebar/sidebar-family";
import { openedChildRows } from "../../layout/work-board/opened-children";
import { isLiveSubagentStatus, subagentPrimaryLabel } from "../subagent-graph";

export type WorkTreeKind = FamilyKind | "branch";

export type WorkTreeTarget =
	| { kind: "tab"; tabId: string }
	| { kind: "subagent"; tabId: string; agentId: string }
	| { kind: "stored"; sessionPath: string; cwd?: string; device?: string };

export interface WorkTreeNode {
	key: string;
	kind: WorkTreeKind;
	title: string;
	state: FamilyState | null;
	depth: number;
	usage: ChildUsage;
	device?: string;
	base?: string | null;
	merge?: "merged" | "unmerged";
	target: WorkTreeTarget | null;
}

export interface WorkTreeFamily {
	root: WorkTreeNode;
	rows: WorkTreeNode[];
	finished: WorkTreeNode[];
	cost: CostKinds;
	running: number;
	waiting: number;
}

export interface WorkTreeInput {
	tabs: readonly SessionTab[];
	subagents: ReadonlyMap<string, ReadonlyMap<string, SubagentSnapshot>>;
	summaryOf: (tab: SessionTab) => SessionSummary | undefined;
	review: Readonly<Record<string, readonly AgentReviewItem[]>>;
	usage: Readonly<Record<string, AgentChildUsage>>;
	closed: readonly ClosedChild[];
	hosted: readonly SessionSummary[];
	deviceName: (deviceId: string) => string;
	billing?: Readonly<Record<string, Billing>>;
}

const NO_AGENTS: ReadonlyMap<string, SubagentSnapshot> = new Map();
const NO_OWNERS: ReadonlyMap<string, string> = new Map();

function runState(summary: SessionSummary | undefined): FamilyState {
	const run = sessionRun(summary);
	return run.waiting ? "waiting" : run.running ? "running" : run.failed ? "failed" : "idle";
}

function hasOpenerHere(tab: SessionTab, tabs: readonly SessionTab[]): boolean {
	return tabs.some(
		other =>
			other.id !== tab.id &&
			(tab.openedBy === other.id ||
				(tab.openedBySession !== undefined && tab.openedBySession === other.sessionPath)),
	);
}

const makeFamily = (root: WorkTreeNode): WorkTreeFamily => ({
	root,
	rows: [],
	finished: [],
	cost: NO_COST,
	running: 0,
	waiting: 0,
});

export function buildWorkTree(input: WorkTreeInput): WorkTreeFamily[] {
	const { tabs, subagents, summaryOf, review, usage, closed, hosted, deviceName, billing } = input;
	const live = tabs.filter(tab => !tab.ghost);
	const byId = new Map(live.map(tab => [tab.id, tab]));
	const families: WorkTreeFamily[] = [];

	for (const rootTab of live) {
		if (hasOpenerHere(rootTab, live)) continue;
		const rootSummary = summaryOf(rootTab);
		const rootState = runState(rootSummary);
		const family = makeFamily({
			key: `tab:${rootTab.id}`,
			kind: rootTab.worktree ? "worktree" : "session",
			title: rootTab.title || rootTab.task || "",
			state: rootState === "idle" ? null : rootState,
			depth: 0,
			usage: {},
			...(rootTab.device ? { device: deviceName(rootTab.device) } : {}),
			target: { kind: "tab", tabId: rootTab.id },
		});
		const add = (node: WorkTreeNode, done: boolean) => {
			(done ? family.finished : family.rows).push(node);
			if (!done && node.state === "running") family.running++;
			if (!done && node.state === "waiting") family.waiting++;
		};
		const visited = new Set<string>([rootTab.id]);
		const visit = (tab: SessionTab, depth: number, done: boolean) => {
			const atWork = summaryOf(tab)?.agents ?? [];
			const listed = new Map(atWork.map(agent => [agent.id, agent]));
			const subagentNode = (
				agent: SubagentSnapshot,
				level: number,
				used: Pick<SummaryAgent, "model" | "role" | "cost">,
			): WorkTreeNode => ({
				key: `agent:${tab.id}:${agent.id}`,
				kind: "subagent",
				title: subagentPrimaryLabel(agent),
				state: subagentFamilyState(agent.status),
				depth: level,
				usage: { model: used.model, role: used.role, cost: used.cost },
				target: { kind: "subagent", tabId: tab.id, agentId: agent.id },
			});
			const snapshots = new Map(atWork.map(agent => [agent.id, summaryAgentSnapshot(agent)]));
			for (const row of buildSubagentFamilyRows(snapshots, NO_OWNERS).rows)
				add(subagentNode(row.agent, depth + 1 + row.depth, listed.get(row.agent.id) ?? {}), done);
			for (const agent of [...(subagents.get(tab.id) ?? NO_AGENTS).values()].sort((a, b) => a.index - b.index)) {
				if (isFoldedSubagent(agent.status) && !listed.has(agent.id)) {
					add(
						subagentNode(agent, depth + 1, {
							model: agent.progress?.resolvedModel,
							role: agent.progress?.modelRole,
							cost: agent.progress?.cost,
						}),
						true,
					);
				}
			}

			for (const child of openedChildRows({
				parent: tab,
				tabs: live,
				review: new Map((review[tab.id] ?? []).map(item => [item.tabId, item])),
				closed,
				deviceName,
			})) {
				const childTab = child.tabId ? byId.get(child.tabId) : undefined;
				if (childTab && visited.has(childTab.id)) continue;
				const childDone = done || child.status === "done";
				add(
					{
						key: child.tabId ? `tab:${child.tabId}` : `session:${child.key}`,
						kind: child.branch || childTab?.worktree ? "worktree" : "session",
						title: child.title,
						state: child.status ? CHILD_TOKEN[child.status] : null,
						depth: depth + 1,
						usage:
							usage[child.sessionPath ?? child.tabId ?? ""] ??
							closed.find(row => row.path === child.sessionPath) ??
							{},
						...(child.device ? { device: child.device } : {}),
						target: child.tabId
							? { kind: "tab", tabId: child.tabId }
							: child.sessionPath
								? {
										kind: "stored",
										sessionPath: child.sessionPath,
										...(child.cwd ? { cwd: child.cwd } : {}),
										...(child.deviceId ? { device: child.deviceId } : {}),
									}
								: null,
					},
					childDone,
				);
				if (childTab) {
					visited.add(childTab.id);
					visit(childTab, depth + 1, childDone);
				}
				if (child.branch) {
					add(
						{
							key: `branch:${child.key}`,
							kind: "branch",
							title: child.branch,
							state: null,
							depth: depth + 2,
							usage: {},
							base: child.base ?? null,
							...(child.merge ? { merge: child.merge } : {}),
							target: null,
						},
						childDone,
					);
				}
			}
		};
		visit(rootTab, 0, false);
		const opened = [...family.rows, ...family.finished].filter(
			node => node.kind === "session" || node.kind === "worktree",
		);
		family.cost = familySpend(usage[rootTab.sessionPath ?? rootTab.id], rootSummary?.agents ?? [], opened, billing);
		if (family.rows.length > 0 || family.finished.length > 0) families.push(family);
	}

	const shown = new Set(live.flatMap(tab => (tab.sessionPath ? [tab.sessionPath] : [])));
	for (const session of hosted) {
		if (shown.has(session.sessionPath)) continue;
		const state = runState(session);
		if (state === "idle") continue;
		families.push(
			makeFamily({
				key: `hosted:${session.sessionPath}`,
				kind: "session",
				title: session.title ?? "",
				state,
				depth: 0,
				usage: {},
				device: session.openFor ?? "",
				target: { kind: "stored", sessionPath: session.sessionPath, cwd: session.cwd },
			}),
		);
	}
	return families;
}

/** What the whole family has cost, kind by kind (metered charge vs subscription estimate). */
export function familySpend(
	root: ChildUsage | undefined,
	subagents: Iterable<Pick<SummaryAgent, "status" | "model" | "cost">>,
	opened: readonly { usage?: ChildUsage }[],
	billing: Readonly<Record<string, Billing>> | undefined,
): CostKinds {
	const add = (total: CostKinds, next: CostKinds): CostKinds => ({
		charged: total.charged + next.charged,
		estimate: total.estimate + next.estimate,
		unknown: total.unknown + next.unknown,
	});
	let total = costKinds(root, billing);
	for (const agent of subagents)
		if (isLiveSubagentStatus(agent.status))
			total = add(total, costKinds({ model: agent.model, cost: agent.cost }, billing));
	for (const child of opened) total = add(total, costKinds(child.usage, billing));
	return total;
}
