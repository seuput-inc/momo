/**
 * Workspace manager: lists every known workspace for jumping between projects
 * or starting a new session in a chosen directory.
 */

import { Check, Folder, FolderPlus } from "lucide-react";
import { useMemo, useState } from "react";
import { inForeignProject, profileScopedSessions } from "../../../shared/sidebar-projects";
import { useSessionList } from "../../hooks/use-session-list";
import { basename, shortenPath } from "../../lib/format";
import { pathMatcher } from "../../lib/fuzzy-score";
import { useT } from "../../lib/i18n";
import { useProjectNames } from "../../lib/project-origin";
import { pickWorkspaceDirectory, selectFocusedTabProject } from "../../lib/workspace-dirs";
import { useFocusedTabDevice } from "../../stores/remote";
import { useSessionStore } from "../../stores/session";
import { useSidebarPrefs } from "../../stores/sidebar-prefs";
import { useProjectList } from "../../stores/sidebar-projects";
import { useTabsStore } from "../../stores/tabs";
import { toast, toastError } from "../../stores/toast";
import { Button, EmptyState, Modal, OptionRow, SearchField } from "../common";
import { usePickerNav } from "./picker-shell";

interface WorkspaceRow {
	cwd: string;
	lastModified: number;
	sessionCount: number;
}

export function WorkspaceDialog({
	open,
	onClose,
	intent = "switch",
	thisDevice = false,
}: {
	open: boolean;
	onClose: () => void;
	intent?: "switch" | "new-session";
	thisDevice?: boolean;
}) {
	const t = useT();
	const focusedDevice = useFocusedTabDevice();
	const device = thisDevice ? undefined : focusedDevice;
	const { sessions: listed } = useSessionList("global", device);
	const projectList = useProjectList(device);
	const sessions = useMemo(() => profileScopedSessions(listed, projectList), [listed, projectList]);
	const cwd = useSessionStore(s => s.cwd);
	const workspaceLastUsed = useSidebarPrefs(s => s.workspaceLastUsed);
	const openTab = useTabsStore(s => s.openTab);

	const workspaces = useMemo<WorkspaceRow[]>(() => {
		const byCwd = new Map<string, WorkspaceRow>();
		for (const s of sessions) {
			const modified = Date.parse(s.modified) || 0;
			const row = byCwd.get(s.cwd);
			if (row) {
				row.sessionCount += 1;
				row.lastModified = Math.max(row.lastModified, modified);
			} else {
				byCwd.set(s.cwd, { cwd: s.cwd, lastModified: modified, sessionCount: 1 });
			}
		}
		if (cwd && !byCwd.has(cwd) && !inForeignProject(projectList, cwd))
			byCwd.set(cwd, { cwd, lastModified: 0, sessionCount: 0 });
		for (const ws of byCwd.values()) ws.lastModified = Math.max(ws.lastModified, workspaceLastUsed[ws.cwd] ?? 0);
		return [...byCwd.values()].sort((a, b) => b.lastModified - a.lastModified);
	}, [sessions, cwd, workspaceLastUsed, projectList]);

	const projectNameOf = useProjectNames(
		useMemo(() => (device === undefined ? workspaces.map(ws => ws.cwd) : []), [device, workspaces]),
	);
	const labeled = useMemo(
		() =>
			workspaces.map(ws => {
				const { name, botName } = projectNameOf(ws.cwd, undefined, device);
				// Keep a paired computer's ordinary folders verbatim, including old worktree names.
				return { ...ws, botName, name: device && !botName ? basename(ws.cwd) || ws.cwd : name };
			}),
		[workspaces, projectNameOf, device],
	);
	const [query, setQuery] = useState("");

	const shown = useMemo(() => {
		const text = query.trim().normalize("NFC");
		if (!text) return labeled;
		const match = pathMatcher(text);
		return labeled
			.flatMap((ws, order) => {
				const score = match(`${ws.cwd}/${ws.name}`.normalize("NFC"), false)?.score;
				return score === undefined ? [] : [{ ws, order, score }];
			})
			.sort((a, b) => b.score - a.score || a.order - b.order)
			.map(r => r.ws);
	}, [query, labeled]);

	const guardBusy = (): boolean => {
		const { isStreaming, isCompacting } = useSessionStore.getState();
		if (!isStreaming && !isCompacting) return false;
		toast({ variant: "warning", message: t("sessionSwitch.busyBlocked") });
		return true;
	};
	const newSessionHere = async (target: string) => {
		if (await openTab({ cwd: target, kind: "agent", device })) onClose();
	};

	const pick = async (target: string) => {
		if (intent === "new-session") return newSessionHere(target);
		if (target === cwd) return onClose();
		if (guardBusy()) return;
		try {
			if (await window.omp.sidecar.setProject(target)) onClose();
			else
				toast({
					variant: "error",
					title: t("workspaces.switchFailed"),
					message: projectNameOf(target, undefined, device).botName ?? target,
				});
		} catch (error) {
			toastError({ title: t("workspaces.switchFailed"), error });
		}
	};

	const nav = usePickerNav({
		open,
		count: shown.length,
		focusOnOpen: false,
		ignoreHomeEnd: true,
		onSelect: i => shown[i] && void pick(shown[i].cwd),
	});

	const addWorkspace = async () => {
		if (intent === "switch" && guardBusy()) return;
		if (device !== undefined) onClose();
		try {
			if (intent === "new-session") {
				const picked = await pickWorkspaceDirectory({ device });
				if (picked) await newSessionHere(picked);
			} else if (await selectFocusedTabProject()) {
				onClose();
			}
		} catch (error) {
			toastError({ title: t("titlebar.openProjectFailed"), error });
		}
	};

	return (
		<Modal
			onClose={onClose}
			open={open}
			size="md"
			title={t(intent === "new-session" ? "workspaces.newSessionTitle" : "workspaces.title")}
		>
			<div className="flex flex-col gap-2">
				<Button
					className="justify-start border-dashed"
					icon={<FolderPlus aria-hidden />}
					onClick={() => void addWorkspace()}
					size="lg"
				>
					{t("workspaces.add")}
				</Button>
				{workspaces.length > 0 && (
					<SearchField
						autoFocus
						{...nav.searchProps(query, setQuery, { label: t("workspaces.filter"), resetOnChange: true })}
						controlSize={undefined}
					/>
				)}
				<div
					aria-label={t("workspaces.title")}
					className="max-h-[46vh] overflow-y-auto"
					id={nav.listboxId}
					ref={nav.listRef}
					role={shown.length > 0 ? "listbox" : undefined}
				>
					{shown.length === 0 ? (
						<EmptyState
							size="sm"
							title={t(workspaces.length === 0 ? "workspaces.empty" : "workspaces.noMatch")}
						/>
					) : (
						shown.map((ws, index) => {
							const isCurrent = ws.cwd === cwd;
							return (
								<OptionRow
									active={index === nav.activeIndex}
									aria-current={isCurrent ? "true" : undefined}
									data-option-index={index}
									id={nav.optionId(index)}
									key={ws.cwd}
									onClick={() => void pick(ws.cwd)}
									onPointerMove={() => nav.setActiveIndex(index)}
									pointerMoves
								>
									<Folder aria-hidden className="size-(--sc-icon-md) shrink-0 text-(--sc-text-muted)" />
									<span className="min-w-0 flex-1">
										<span className="flex min-w-0 items-baseline gap-2">
											<span className="truncate text-sc-md text-(--sc-text)">{ws.name}</span>
											{ws.sessionCount > 0 && (
												<span className="shrink-0 text-sc-xs text-(--sc-text-muted)">
													{t("workspaces.sessionCount", { count: ws.sessionCount })}
												</span>
											)}
										</span>
										<span
											className="block truncate text-sc-sm text-(--sc-text-muted)"
											title={ws.botName ?? ws.cwd}
										>
											{ws.botName ? t("category.bots") : shortenPath(ws.cwd)}
										</span>
									</span>
									{isCurrent && (
										<span className="flex shrink-0 items-center gap-1 text-sc-xs font-medium text-(--sc-text-secondary)">
											<Check aria-hidden className="size-(--sc-icon-sm)" />
											{t("workspaces.current")}
										</span>
									)}
								</OptionRow>
							);
						})
					)}
				</div>
			</div>
		</Modal>
	);
}
