/**
 * Side panel › Work tree: every session of this window that has a family, as a tree (`work-tree.ts`),
 * followed by orphaned and saved worktrees (`WorktreeLists.tsx`).
 */

import { Bot, GitBranch, MessageSquare, Network } from "lucide-react";
import { memo, useEffect, useMemo, useState } from "react";
import { useStore } from "zustand";
import { createStore, type StoreApi } from "zustand/vanilla";
import type { Billing } from "../../../../../resources/gui-bridge/model-setup-contracts";
import type { SubagentSnapshot } from "../../../../shared/rpc-types";
import { hostedSummaries } from "../../../../shared/session-summary";
import { useSessionSpend } from "../../../hooks/use-session-spend";
import { cx } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { useProjectNames } from "../../../lib/project-origin";
import { costKinds, costWords } from "../../../lib/spend";
import { talkingWith } from "../../../lib/talking-with";
import { ensureAgentReviewSubscription, useAgentReviewStore } from "../../../stores/agent-review";
import { ensureClosedChildren, useClosedChildrenStore } from "../../../stores/closed-children";
import { summariesOf, tabSummary, useHostedSessionsStore } from "../../../stores/hosted-sessions";
import type { MessagesStore } from "../../../stores/messages";
import { useRemoteStore } from "../../../stores/remote";
import { onSessionRuntimesChange, sessionRuntimeStore } from "../../../stores/session-runtime-context";
import type { SubagentsStore } from "../../../stores/subagents";
import { useTabsStore } from "../../../stores/tabs";
import { useUiStore } from "../../../stores/ui";
import { CostAmount, DisclosureButton, EmptyState, hasCost, SettingInfo, Tooltip } from "../../common";
import { FamilyStatus } from "../../layout/sidebar/SidebarFamilyRow";
import { childUsageText } from "../../layout/sidebar/sidebar-family";
import { PANEL_ROW_SURFACE } from "../PanelChrome";
import { OrphanWorktrees, SavedWorktrees, TooltipLines } from "./WorktreeLists";
import { buildWorkTree, type WorkTreeFamily, type WorkTreeNode } from "./work-tree";

const KIND_ICON = { subagent: Bot, worktree: GitBranch, session: MessageSquare, branch: GitBranch } as const;
const INSET_PX = 12;
const STEP_PX = 16;
const NO_ROSTERS: ReadonlyMap<string, ReadonlyMap<string, SubagentSnapshot>> = new Map();
const NO_MESSAGES: StoreApi<Pick<MessagesStore, "messages">> = createStore(() => ({ messages: [] }));

function useRosters(tabIds: readonly string[]): ReadonlyMap<string, ReadonlyMap<string, SubagentSnapshot>> {
	const key = tabIds.join("\u0000");
	const [rosters, setRosters] = useState(NO_ROSTERS);
	useEffect(() => {
		const ids = key ? key.split("\u0000") : [];
		let unsubscribers: (() => void)[] = [];
		const read = () => {
			const next = new Map<string, ReadonlyMap<string, SubagentSnapshot>>();
			for (const id of ids) {
				const roster = sessionRuntimeStore<SubagentsStore>(id, "subagents")?.getState().subagents;
				if (roster && roster.size > 0) next.set(id, roster);
			}
			setRosters(prev =>
				prev.size === next.size && [...next].every(([id, roster]) => prev.get(id) === roster) ? prev : next,
			);
		};
		const attach = () => {
			for (const unsub of unsubscribers) unsub();
			unsubscribers = ids.flatMap(id => {
				const store = sessionRuntimeStore<SubagentsStore>(id, "subagents");
				return store ? [store.subscribe(read)] : [];
			});
			read();
		};
		attach();
		const offRegistry = onSessionRuntimesChange(attach);
		return () => {
			offRegistry();
			for (const unsub of unsubscribers) unsub();
		};
	}, [key]);
	return rosters;
}

function useWorkTree(billing: Readonly<Record<string, Billing>> | undefined): WorkTreeFamily[] {
	const tabs = useTabsStore(state => state.tabs);
	const review = useAgentReviewStore(state => state.byTab);
	const usage = useAgentReviewStore(state => state.usage);
	const closed = useClosedChildrenStore(state => state.rows);
	const allSummaries = useHostedSessionsStore(state => state.summaries);
	const hosted = useMemo(() => hostedSummaries(summariesOf({ summaries: allSummaries }, undefined)), [allSummaries]);
	const hosts = useRemoteStore(state => state.state?.hosts);
	const tabIds = useMemo(() => tabs.filter(tab => !tab.ghost).map(tab => tab.id), [tabs]);
	const rosters = useRosters(tabIds);
	useEffect(() => {
		ensureAgentReviewSubscription();
		ensureClosedChildren();
	}, []);
	return useMemo(
		() =>
			buildWorkTree({
				tabs,
				subagents: rosters,
				summaryOf: tab => tabSummary({ summaries: allSummaries }, tab),
				review,
				usage,
				closed,
				hosted,
				deviceName: id => hosts?.find(host => host.deviceId === id)?.name ?? id,
				billing,
			}),
		[tabs, rosters, allSummaries, review, usage, closed, hosted, hosts, billing],
	);
}

function open(node: WorkTreeNode): void {
	const { target } = node;
	if (!target) return;
	if (target.kind === "subagent")
		useUiStore.getState().openSubagentPanel({ tabId: target.tabId, agentId: target.agentId });
	else if (target.kind === "tab") void useTabsStore.getState().switchTab(target.tabId);
	else
		void useTabsStore.getState().openTab({
			cwd: target.cwd,
			sessionPath: target.sessionPath,
			kind: "agent",
			...(target.device ? { device: target.device } : {}),
		});
}

function TalkingWith({ tabId, family }: { tabId: string; family: ReadonlySet<string> }) {
	const t = useT();
	const store = sessionRuntimeStore<MessagesStore>(tabId, "messages") ?? NO_MESSAGES;
	const messages = useStore(store, state => state.messages);
	const names = useMemo(() => talkingWith(messages, family), [messages, family]);
	if (names.length === 0) return null;
	return (
		<span className="block" data-work-tree-talking>
			{t("workTree.talkingWith", { names: names.join(", ") })}
		</span>
	);
}

const TreeRow = memo(function TreeRow({
	node,
	billing,
	family,
}: {
	node: WorkTreeNode;
	billing?: Readonly<Record<string, Billing>>;
	family: ReadonlySet<string>;
}) {
	const t = useT();
	const Icon = KIND_ICON[node.kind];
	const title = node.title || t("workTree.untitled");
	const storedCwd = node.target?.kind === "stored" ? node.target.cwd : undefined;
	const projectName = useProjectNames(storedCwd ? [storedCwd] : []);
	const gone = storedCwd !== undefined && projectName(storedCwd).gone;
	const branchNote =
		node.kind === "branch"
			? [
					node.base && t("workTree.branchBase", { base: node.base }),
					node.merge && t(`workBoard.opened.merge.${node.merge}`),
				]
					.filter(Boolean)
					.join(" · ")
			: "";
	const kinds = costKinds(node.usage, billing);
	const details = [
		title,
		node.state ? t(`workTree.state.${node.state}`) : "",
		gone ? t("sessionFolder.goneTip") : "",
		node.device,
		childUsageText(node.usage.model, node.usage.role),
		costWords(t, kinds),
		branchNote,
	].filter((line): line is string => Boolean(line));
	return (
		<li>
			<Tooltip
				content={
					<>
						<TooltipLines lines={details} />
						{node.target?.kind === "tab" && node.kind !== "subagent" && (
							<TalkingWith family={family} tabId={node.target.tabId} />
						)}
					</>
				}
				describe={false}
			>
				{/* controls-ok: the omp-work-tree-row class draws the indented tree row (touch heights in mobile.css) */}
				<button
					aria-label={details.join(", ")}
					className={cx(
						PANEL_ROW_SURFACE,
						"omp-work-tree-row flex h-(--sc-control-sm) w-full items-center gap-1.5 rounded-none py-0",
						node.target === null && "cursor-default hover:bg-transparent",
					)}
					data-state={node.state ?? undefined}
					data-work-tree-depth={node.depth}
					data-work-tree-kind={node.kind}
					data-work-tree-row={node.key}
					disabled={node.target === null}
					onClick={() => open(node)}
					style={{ paddingLeft: INSET_PX + node.depth * STEP_PX }}
					type="button"
				>
					<Icon aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)" />
					<span className={cx("min-w-0 flex-1 truncate", node.kind === "branch" && "font-mono text-sc-xs")}>
						{title}
					</span>
					{gone && (
						<span className="shrink-0 text-sc-xs text-(--sc-warning)" data-session-folder-gone>
							{t("sessionFolder.gone")}
						</span>
					)}
					{node.device && (
						<span className="max-w-24 shrink-0 truncate text-sc-xs text-(--sc-text-subtle)" data-work-tree-device>
							{node.device}
						</span>
					)}
					{hasCost(kinds) && (
						<CostAmount
							className="shrink-0 text-sc-xs text-(--sc-text-muted) tabular-nums"
							data={{ "data-work-tree-cost": true }}
							kinds={kinds}
						/>
					)}
					{node.state && <FamilyStatus state={node.state} />}
				</button>
			</Tooltip>
		</li>
	);
});

function FamilyTree({ family, billing }: { family: WorkTreeFamily; billing?: Readonly<Record<string, Billing>> }) {
	const t = useT();
	const [finishedOpen, setFinishedOpen] = useState(false);
	const titles = useMemo(
		() => new Set([family.root, ...family.rows, ...family.finished].map(node => node.title)),
		[family],
	);
	const summary = [
		family.running > 0 ? t("sidebar.family.running", { count: family.running }) : "",
		family.waiting > 0 ? t("sidebar.family.waiting", { count: family.waiting }) : "",
		hasCost(family.cost) ? t("workTree.familyCost", { cost: costWords(t, family.cost) }) : "",
	]
		.filter(Boolean)
		.join(" · ");
	const summaryClass = "shrink-0 pr-3 text-sc-xs text-(--sc-text-muted) tabular-nums";
	return (
		<section aria-label={family.root.title || t("workTree.untitled")} data-work-tree-family={family.root.key}>
			<ul>
				<li className="flex items-center">
					<div className="min-w-0 flex-1">
						<ul>
							<TreeRow billing={billing} family={titles} node={family.root} />
						</ul>
					</div>
					{hasCost(family.cost) ? (
						<CostAmount className={summaryClass} data={{ "data-work-tree-summary": true }} kinds={family.cost} />
					) : summary ? (
						<span className={summaryClass} data-work-tree-summary title={summary}>
							{summary}
						</span>
					) : null}
				</li>
				{family.rows.map(node => (
					<TreeRow billing={billing} family={titles} key={node.key} node={node} />
				))}
			</ul>
			{family.finished.length > 0 && (
				<>
					<DisclosureButton
						chevronClassName="size-(--sc-icon-sm)"
						className={cx(
							PANEL_ROW_SURFACE,
							"omp-work-tree-row h-(--sc-control-sm) gap-1.5 rounded-none py-0 text-(--sc-text-muted)",
						)}
						data-work-tree-finished={family.finished.length}
						onToggle={() => setFinishedOpen(value => !value)}
						open={finishedOpen}
						style={{ paddingLeft: INSET_PX + STEP_PX }}
					>
						<span className="min-w-0 flex-1 truncate">
							{t("workTree.finished", { count: family.finished.length })}
						</span>
					</DisclosureButton>
					{finishedOpen && (
						<ul data-work-tree-finished-rows>
							{family.finished.map(node => (
								<TreeRow
									billing={billing}
									family={titles}
									key={node.key}
									node={{ ...node, depth: node.depth + 1 }}
								/>
							))}
						</ul>
					)}
				</>
			)}
		</section>
	);
}

export function WorkTreePanel() {
	const t = useT();
	const billing = useSessionSpend()?.billing;
	const families = useWorkTree(billing);
	return (
		<div className="flex min-h-0 flex-1 flex-col overflow-y-auto pb-3" data-work-tree>
			<h3 className="flex items-center gap-1 px-3 pt-3 pb-1 text-sc-xs font-medium text-(--sc-text-muted)">
				{t("workTree.sessions")}
				<SettingInfo text={t("workTree.sessionsInfo")} />
			</h3>
			{families.length === 0 ? (
				<EmptyState icon={<Network />} size="sm" title={t("workTree.empty")} />
			) : (
				<div className="flex flex-col gap-2">
					{families.map(family => (
						<FamilyTree billing={billing} family={family} key={family.root.key} />
					))}
				</div>
			)}
			<OrphanWorktrees />
			<SavedWorktrees />
		</div>
	);
}
