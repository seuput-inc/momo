/**
 * The small picture before an item's project name, the one the sidebar has for that project: the emoji the person chose
 * for it, else its repository's image, else its letter mark in the color they chose (`ProjectGlyph`, `ProjectArtwork`).
 * It is read on the computer that has the folder: the worker's own when the item names one (`projectDevice`), else the
 * bot's. `stores/session-targets.ts` resolves the folder under its own path, as it does a session's, so rows of one
 * project share one ask and the last pictures paint at the first frame. A row from an older host, which sends no
 * folder, and a folder on a computer this one is not paired with keep the letter mark.
 */
import { useEffect } from "react";
import type { ListedItem } from "../../../../shared/items-v2";
import { useRemoteStore } from "../../../stores/remote";
import { requestSessionTargets, useSessionTargetOf } from "../../../stores/session-targets";
import { useSidebarEntry } from "../../../stores/sidebar-entries";
import { useSidebarProjects } from "../../../stores/sidebar-projects";
import { ProjectArtwork } from "../../common";
import { ProjectGlyph } from "../../layout/sidebar/ProjectGlyph";
import { resolveRowTarget } from "../../layout/sidebar/session-row-target";

/** It stands in a 16 px line, so the line keeps its height. */
const MARK_PX = 14;

export function ItemProjectMark({
	item,
	name,
}: {
	item: Pick<ListedItem, "device" | "projectFolder" | "projectDevice">;
	/** The project's name as the row writes it. */
	name: string;
}) {
	const folder = item.projectFolder;
	const device = item.projectDevice ?? item.device;
	const reachable = useRemoteStore(
		s => !device || !!s.state?.hosts.some(host => host.deviceId === device && host.state === "online"),
	);
	useEffect(() => {
		if (!folder) return;
		// The host's kept list names its emoji and colors; the sidebar reads it live.
		if (device) useSidebarProjects.getState().load(device, false);
		// While that computer is away only its kept answers are read.
		return requestSessionTargets(device, reachable ? [{ sessionPath: folder, cwd: folder }] : []);
	}, [device, folder, reachable]);
	const target = resolveRowTarget(useSessionTargetOf(device, folder), device, folder ?? "", {
		name,
		artwork: null,
		head: null,
	});
	const emojis = useSidebarEntry("projectEmoji", device);
	const colors = useSidebarEntry("projectColors", device);
	const chosen = (entries: Readonly<Record<string, string>>) =>
		(folder && entries[folder]) || (target.root && entries[target.root]) || undefined;
	const emoji = chosen(emojis);
	return (
		<span aria-hidden className="inline-flex shrink-0" data-item-project-mark>
			{emoji ? (
				<ProjectGlyph emoji={emoji} />
			) : (
				<ProjectArtwork hue={chosen(colors)} name={target.name} size={MARK_PX} src={target.artwork} />
			)}
		</span>
	);
}
