/**
 * Agents destination: full page with four tabs — Live, Definitions, Pull requests and GitHub
 * (GitHub over gh, GitLab over glab, Linear and Jira over their APIs).
 */

import { useState } from "react";
import { useT } from "../../lib/i18n";
import { useSubagentsStore } from "../../stores/subagents";
import { type AgentsTab, useUiStore } from "../../stores/ui";
import { PageLayout, SegmentedChoice, Tabs } from "../common";
import { isLiveSubagentStatus } from "../panels/subagent-graph";
import { AgentDefinitions } from "./AgentDefinitions";
import { GithubCenter } from "./github/GithubCenter";
import { LiveAgents } from "./LiveAgents";
import { PullRequests } from "./PullRequests";
import { tOptions } from "./shared";
import { GitlabCenter, TrackerCenter } from "./sources/TrackerCenter";

const TABS: readonly AgentsTab[] = ["live", "definitions", "prs", "github"];
const SOURCES = ["github", "gitlab", "linear", "jira"] as const;
type Source = (typeof SOURCES)[number];

let lastSource: Source = "github";

function WorkSources() {
	const t = useT();
	const [source, setSource] = useState<Source>(lastSource);
	return (
		<div className="flex min-h-0 flex-1 flex-col" data-work-sources={source}>
			<div className="flex shrink-0 items-center border-b border-(--sc-line) px-6 pt-3 pb-2 min-[1280px]:px-10">
				<SegmentedChoice
					aria-label={t("workSources.label")}
					fit="content"
					onChange={next => {
						lastSource = next;
						setSource(next);
					}}
					optionAttr="data-work-source"
					options={tOptions(t, "workSources", SOURCES)}
					value={source}
				/>
			</div>
			{source === "github" ? (
				<GithubCenter />
			) : source === "gitlab" ? (
				<GitlabCenter />
			) : (
				<TrackerCenter key={source} provider={source} />
			)}
		</div>
	);
}

export function AgentsPage() {
	const t = useT();
	const tab = useUiStore(s => s.agentsTab);
	const openAgents = useUiStore(s => s.openAgents);
	const runningCount = useSubagentsStore(s => {
		let count = 0;
		for (const agent of s.subagents.values()) if (isLiveSubagentStatus(agent.status)) count += 1;
		return count;
	});

	return (
		<PageLayout
			body={tab === "prs" || tab === "github" ? "fill" : "scroll"}
			panelLabel={t(`agents.tabs.${tab}`)}
			tabs={
				<Tabs
					activeId={tab}
					ariaLabel={t("agents.title")}
					onChange={id => openAgents(id as AgentsTab)}
					tabs={TABS.map(id => ({
						id,
						label: t(`agents.tabs.${id}`),
						badge: id === "live" && runningCount > 0 ? runningCount : undefined,
					}))}
				/>
			}
			title={t("agents.title")}
		>
			{tab === "live" && <LiveAgents />}
			{tab === "definitions" && <AgentDefinitions />}
			{tab === "prs" && <PullRequests />}
			{tab === "github" && <WorkSources />}
		</PageLayout>
	);
}
