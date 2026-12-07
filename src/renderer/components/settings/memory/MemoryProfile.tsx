/**
 * Memory › Profile: the cross-project profile (how you usually work) that every session starts with, read-only.
 * Editing an entry opens its page in Pages.
 */
import { useMemo } from "react";
import type { AiMemoryProfile } from "../../../../shared/ai-memory";
import { formatBytes } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { useMemoryPageStore } from "../../../stores/memory-page";
import { Badge, Button } from "../../common";
import { SettingsRow } from "../SettingsLayout";
import { groupByKey } from "../shared";
import { knownLabel, MemoryReadState } from "./memory-ui";
import { useMemoryRead } from "./use-memory-read";

const CATEGORIES = new Set(["stack", "architecture", "workflow", "testing", "tools", "style", "habits"]);

export function MemoryProfile() {
	const t = useT();
	const read = useMemoryRead<AiMemoryProfile>("profile", () => window.omp.aiMemory.profile());
	const profile = read.data;
	const groups = useMemo(() => [...groupByKey(profile?.entries ?? [], entry => entry.category)], [profile]);

	return (
		<div className="flex flex-col" data-memory-profile>
			<MemoryReadState
				empty={Boolean(profile && profile.entries.length === 0)}
				emptyText={t("memory.profile.empty")}
				read={read}
				widths={[70, 55, 62]}
			/>
			{profile && (
				<SettingsRow id="setting-memory-profile" label={t("memory.profile.status")}>
					<span className="block text-sc-sm text-(--sc-text-secondary)" data-memory-profile-status>
						{t(profile.enabled && profile.injected ? "memory.profile.on" : "memory.profile.off", {
							count: profile.entries.length,
							size: formatBytes(profile.digestBytes),
						})}
					</span>
				</SettingsRow>
			)}
			{groups.map(([category, entries]) => (
				<section data-memory-profile-group={category} key={category}>
					<h3 className="px-1 pt-3 pb-1 text-sc-sm font-semibold text-(--sc-text-muted)">
						{!category
							? t("memory.profile.general")
							: knownLabel(t, "memory.profile.category", CATEGORIES, category)}
					</h3>
					{entries.map(entry => (
						<div
							className="flex min-w-0 items-center gap-2 border-b border-(--sc-line) px-1 py-1.5 text-sc-sm"
							data-memory-profile-entry={entry.path}
							key={entry.path}
						>
							<span className="min-w-0 flex-1 truncate" title={entry.statement}>
								{entry.statement}
							</span>
							{entry.appliesTo.map(tag => (
								<Badge key={tag} variant="muted">
									{tag}
								</Badge>
							))}
							{profile?.scope && (
								<Button
									onClick={() => {
										if (profile.scope)
											useMemoryPageStore.getState().openPage({ ...profile.scope, path: entry.path });
									}}
									size="sm"
									variant="ghost"
								>
									{t("memory.profile.edit")}
								</Button>
							)}
						</div>
					))}
				</section>
			))}
		</div>
	);
}
