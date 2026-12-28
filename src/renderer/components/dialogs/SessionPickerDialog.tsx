/**
 * Resume-session picker: searchable list of on-disk sessions with scope, sort,
 * path toggle, status/project filter chips, and debounced transcript grep.
 */

import { ArrowDownAZ, Check, Clock, Folder, FolderTree, Globe, History, MessageCircle, Plus } from "lucide-react";
import { Suspense, useEffect, useMemo, useRef, useState } from "react";
import { botRowOwners, orphanBotRow } from "../../../shared/bot-row-owners";
import type { SessionInfo } from "../../../shared/ipc-types";
import { indexSessionTabs } from "../../../shared/session-path-match";
import { useOverlayPresence } from "../../hooks/use-overlay-presence";
import { opensInOwnTab, requestSessionSwitch, switchSessionNow } from "../../hooks/use-session-switch";
import { replacementChat } from "../../lib/bot-session";
import { lazyChunk } from "../../lib/chunk-load";
import { type InlineFailure, inlineFailure } from "../../lib/error-detail";
import { formatTimeAgo, shortenPath } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { useProjectNames } from "../../lib/project-origin";
import { laneState } from "../../lib/session-lane";
import { sessionRun } from "../../lib/session-run";
import {
	matchesSessionOperators,
	mergeContentMatches,
	partitionSessions,
	rankSessions,
	type SessionSortMode,
	splitSessionQuery,
} from "../../lib/session-search";
import { sessionDisplayParts, sessionHasContent } from "../../lib/session-title";
import { LOCAL_DEVICE } from "../../lib/sidebar-memory";
import { useBotsStore } from "../../stores/bots";
import { useSummaryMap } from "../../stores/hosted-sessions";
import { sessionPathOptionsForDevice } from "../../stores/remote";
import { useSessionStore } from "../../stores/session";
import { sessionListFeed } from "../../stores/session-list";
import { useSidebarProjects } from "../../stores/sidebar-projects";
import { focusSessionTab, useTabsStore } from "../../stores/tabs";
import { useUiStore } from "../../stores/ui";
import {
	Badge,
	Chip,
	EmptyState,
	IconButton,
	OptionGroup,
	OptionRow,
	SearchField,
	SessionTitle,
	Spinner,
	Tooltip,
} from "../common";
import { SessionStatusLane } from "../layout/sidebar/SessionStatusLane";
import { PickerBodyState, PickerModal, usePickerNav } from "./picker-shell";
import { VirtualPickerRows } from "./VirtualPickerRows";

const SessionPeekSheet = lazyChunk(() =>
	import("../board/SessionPeekSheet").then(m => ({ default: m.SessionPeekSheet })),
);

type SessionScope = "local" | "global";
type StateChip = "needs" | "working" | "open";

const CONTENT_SEARCH_DEBOUNCE_MS = 200;
const CONTENT_SEARCH_MIN_QUERY = 2;
const PROJECT_CHIPS = 6;
const sessionPath = (session: SessionInfo) => session.path;
const toggleValue = <T extends string>(values: readonly T[], value: T): T[] =>
	values.includes(value) ? values.filter(c => c !== value) : [...values, value];

export function SessionPickerDialog() {
	const open = useUiStore(s => s.sessionPickerOpen);
	// Keep the modal through the phone sheet's exit, then release the result list and its store subscriptions.
	const { mounted } = useOverlayPresence(open, "med");
	return mounted ? <SessionPicker open={open} /> : null;
}

function SessionPicker({ open }: { open: boolean }) {
	const t = useT();
	const close = useUiStore(s => s.closeSessionPicker);
	const sessionId = useSessionStore(s => s.sessionId);

	const [preview, setPreview] = useState<SessionInfo | null>(null);
	const [query, setQuery] = useState("");
	const [candidates, setSessions] = useState<SessionInfo[]>([]);
	const bots = useBotsStore(s => s.state.bots);
	const root = useSidebarProjects(s => s.lists[LOCAL_DEVICE]?.botsRoot);
	const owners = useMemo(() => botRowOwners(bots.filter(b => !b.device)), [bots]);
	const sessions = useMemo(
		() =>
			candidates
				.filter(row => !orphanBotRow(owners, row, root))
				.map(row =>
					!row.device && owners.isHome(row.path)
						? {
								...row,
								title: t("bots.chats.homeOf", { name: owners.homeName(row.path) ?? "" }),
								autoTitle: undefined,
							}
						: row,
				),
		[candidates, owners, root, t],
	);
	const [scope, setScope] = useState<SessionScope>("global");
	const [sortMode, setSortMode] = useState<SessionSortMode>("recent");
	const [showPath, setShowPath] = useState<boolean | null>(null);
	const [loading, setLoading] = useState(false);
	const [switching, setSwitching] = useState<string | null>(null);
	const [error, setError] = useState<InlineFailure | null>(null);
	const [contentHits, setContentHits] = useState<ReadonlyMap<string, string | undefined>>(new Map());
	const [contentPending, setContentPending] = useState(false);
	const [stateChips, setStateChips] = useState<readonly StateChip[]>([]);
	const [projectChips, setProjectChips] = useState<readonly string[]>([]);
	const [attempt, setAttempt] = useState(0);
	const listsRef = useRef<{ local?: SessionInfo[]; global?: SessionInfo[] }>({});
	const searchGenerationRef = useRef(0);
	const effectiveShowPath = showPath ?? scope === "global";

	const fetchScope = async (target: SessionScope, useCache: boolean) => {
		const list =
			(useCache && listsRef.current[target]) || (await window.omp.sessions.list(target)).filter(sessionHasContent);
		listsRef.current[target] = list;
		return list;
	};

	// biome-ignore lint/correctness/useExhaustiveDependencies: retry re-reads by bump.
	useEffect(() => {
		if (!open) return;
		setQuery("");
		setScope("global");
		setSortMode("recent");
		setShowPath(null);
		setStateChips([]);
		setProjectChips([]);
		const known = sessionListFeed("global").store.getState().sessions.filter(sessionHasContent);
		setSessions(known);
		setLoading(known.length === 0);
		setError(null);
		setSwitching(null);
		nav.setActiveIndex(0);
		setContentHits(new Map());
		setContentPending(false);
		searchGenerationRef.current++;
		listsRef.current = {};
		let cancelled = false;
		void fetchScope("global", false)
			.then(global => {
				if (cancelled) return;
				setSessions(global);
				setScope("global");
			})
			.catch(cause => !cancelled && setError(inlineFailure(cause, t("sessionPicker.loadFailed"))))
			.finally(() => !cancelled && setLoading(false));
		return () => {
			cancelled = true;
		};
	}, [attempt, open]);

	const switchScope = async (target: SessionScope) => {
		if (target === scope || loading) return;
		setLoading(true);
		setError(null);
		nav.setActiveIndex(0);
		try {
			setSessions(await fetchScope(target, true));
			setScope(target);
		} catch (cause) {
			setError(inlineFailure(cause, t("sessionPicker.loadFailed")));
		} finally {
			setLoading(false);
		}
	};

	const split = useMemo(() => splitSessionQuery(query), [query]);
	const contentQuery = split.text.trim();
	useEffect(() => {
		const generation = ++searchGenerationRef.current;
		if (!open) return;
		if (contentQuery.length < CONTENT_SEARCH_MIN_QUERY) {
			setContentHits(new Map());
			setContentPending(false);
			return;
		}
		const timer = setTimeout(() => {
			setContentPending(true);
			window.omp.sessions
				.search(contentQuery, scope)
				.then(
					hits =>
						searchGenerationRef.current === generation &&
						setContentHits(new Map(hits.map(h => [h.path, h.snippet]))),
				)
				.catch(() => {})
				.finally(() => searchGenerationRef.current === generation && setContentPending(false));
		}, CONTENT_SEARCH_DEBOUNCE_MS);
		return () => clearTimeout(timer);
	}, [contentQuery, scope, open]);

	const projectNameOf = useProjectNames(
		useMemo(() => (open ? sessions.filter(s => !s.device).map(s => s.cwd) : []), [open, sessions]),
	);
	const tabs = useTabsStore(s => s.tabs);
	const tabFor = useMemo(() => indexSessionTabs(tabs), [tabs]);
	const summaries = useSummaryMap(undefined);
	const projects = useMemo(() => {
		const counts = new Map<string, number>();
		for (const s of sessions) {
			const name = projectNameOf(s.cwd, undefined, s.device).name;
			counts.set(name, (counts.get(name) ?? 0) + 1);
		}
		return [...counts]
			.sort((a, b) => b[1] - a[1])
			.slice(0, PROJECT_CHIPS)
			.map(([name]) => name);
	}, [sessions, projectNameOf]);

	const { merged, contentOnly } = useMemo(() => {
		const repoOf = ({ cwd, device }: Pick<SessionInfo, "cwd" | "device">) => {
			const p = projectNameOf(cwd, undefined, device);
			return `${p.name} ${p.root}`;
		};
		const ranked = rankSessions(
			sessions,
			query,
			sortMode,
			repoOf,
			s => projectNameOf(s.cwd, undefined, s.device).botName,
		);
		const merged = contentHits.size
			? mergeContentMatches(
					ranked,
					split.repo.length || split.path.length
						? sessions.filter(s => matchesSessionOperators(s, split, repoOf))
						: sessions,
					contentHits,
				)
			: ranked;
		return { merged, contentOnly: new Set(merged.slice(ranked.length).map(s => s.path)) };
	}, [sessions, query, split, sortMode, contentHits, projectNameOf]);

	const { held, rest } = useMemo(
		() =>
			partitionSessions(merged, tabFor, (s, tab) => {
				if (projectChips.length > 0 && !projectChips.includes(projectNameOf(s.cwd, undefined, s.device).name))
					return false;
				if (stateChips.length === 0) return true;
				const run = sessionRun(summaries.get(s.path), tab?.unreadDone === true);
				return stateChips.some(chip => (chip === "needs" ? run.waiting : chip === "working" ? run.running : !!tab));
			}),
		[merged, projectNameOf, tabFor, summaries, stateChips, projectChips],
	);

	const listed = useMemo(() => [...held, ...rest], [held, rest]);
	const createName = contentQuery;
	const optionCount = listed.length + (createName ? 1 : 0);

	const select = async (session: SessionInfo) => {
		if (switching !== null) return;
		const options = sessionPathOptionsForDevice(session.device);
		if (
			bots.some(
				bot =>
					bot.device === session.device &&
					(replacementChat(bot, session.path, options) ||
						(session.viewPath && replacementChat(bot, session.viewPath, options))),
			)
		) {
			setPreview(session);
			return;
		}
		const existing = tabFor(session.path);
		if (existing) {
			close();
			await focusSessionTab(existing.id);
			return;
		}
		const { isStreaming, isCompacting } = useSessionStore.getState();
		if ((isStreaming || isCompacting) && !opensInOwnTab(session)) {
			close();
			requestSessionSwitch(session);
			return;
		}
		setSwitching(session.path);
		try {
			if (await switchSessionNow(session)) close();
		} finally {
			setSwitching(null);
		}
	};
	const createWorktree = () => {
		close();
		useUiStore.getState().openWorktreeDialog({ name: createName });
	};

	const nav = usePickerNav({
		open,
		count: optionCount,
		onSelect: index => {
			const session = listed[index];
			if (session) void select(session);
			else if (createName && index === listed.length) createWorktree();
		},
	});

	const renderRow = (session: SessionInfo, index: number) => {
		const snippet = contentOnly.has(session.path) ? contentHits.get(session.path) : undefined;
		const isCurrent = session.id === sessionId;
		const tab = tabFor(session.path);
		const run = sessionRun(summaries.get(session.path), tab?.unreadDone === true);
		const projectInfo = projectNameOf(session.cwd, session.title, session.device);
		return (
			<OptionRow
				{...nav.rowProps(index)}
				aria-posinset={index + 1}
				aria-setsize={optionCount}
				disabled={switching !== null}
				key={session.path}
				onClick={() => void select(session)}
				selected={isCurrent}
			>
				{run.signal ? (
					<span className="shrink-0" title={t(run.signal.labelKey)}>
						<SessionStatusLane
							state={laneState({
								run,
								attention: run.ask,
								live: run.running ? "turn" : null,
								stopped: false,
								pullRequest: false,
								open: tab !== undefined,
							})}
						/>
					</span>
				) : (
					<History aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)" />
				)}
				{session.kind === "chat" && (
					<MessageCircle
						aria-label={t("tabs.kind.chat")}
						className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)"
					/>
				)}
				<span className="min-w-0 flex-1">
					<SessionTitle
						className="text-sc-md"
						parts={sessionDisplayParts(session, t("sessionPicker.untitled"))}
						titleClassName={`text-(--sc-text) ${isCurrent ? "font-semibold" : "font-medium"}`}
					/>
					<span className="block truncate text-sc-xs text-(--sc-text-muted)">
						{run.signal && <span className="sr-only">{t(run.signal.labelKey)}, </span>}
						{effectiveShowPath && session.cwd && (!projectInfo.botName || showPath === true)
							? shortenPath(session.cwd)
							: projectInfo.name}{" "}
						· {t("sessionPicker.messageCount", { count: session.messageCount })} ·{" "}
						{formatTimeAgo(session.modified)}
					</span>
					{snippet && (
						<span className="mt-0.5 block truncate text-sc-xs text-(--sc-text-secondary)">{snippet}</span>
					)}
				</span>
				{projectInfo.gone && (
					<Tooltip content={t("sessionFolder.goneTip")}>
						<span className="shrink-0" data-session-folder-gone>
							<Badge variant="warning">{t("sessionFolder.gone")}</Badge>
						</span>
					</Tooltip>
				)}
				{contentOnly.has(session.path) && (
					<Badge className="shrink-0" variant="info">
						{t("sessionPicker.contentMatch")}
					</Badge>
				)}
				{switching === session.path && <Spinner size="sm" spin />}
				{isCurrent && <Check aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-secondary)" />}
			</OptionRow>
		);
	};

	const renderGroup = (rows: SessionInfo[], offset: number) => (
		<VirtualPickerRows
			active={nav.activeIndex - offset}
			estimate={48}
			itemKey={sessionPath}
			render={(session, index) => renderRow(session, index + offset)}
			rows={rows}
		/>
	);

	if (preview)
		return (
			<Suspense fallback={null}>
				<SessionPeekSheet
					card={{ sessionPath: preview.path, device: preview.device }}
					title={sessionDisplayParts(preview, t("sessionPicker.untitled"))}
					onClose={() => setPreview(null)}
				/>
			</Suspense>
		);
	return (
		<PickerModal
			ariaLabel={t("sessionPicker.searchLabel")}
			listClassName="relative min-h-0 flex-1 overflow-y-auto p-1.5"
			header={
				<SearchField
					{...nav.searchProps(query, setQuery, {
						label: t("sessionPicker.searchLabel"),
						placeholder: t("sessionPicker.placeholder"),
					})}
				/>
			}
			headerTrailing={
				<>
					<IconButton
						icon={scope === "local" ? <Folder /> : <Globe />}
						label={t(scope === "local" ? "sessionPicker.scopeToGlobal" : "sessionPicker.scopeToLocal")}
						onClick={() => void switchScope(scope === "local" ? "global" : "local")}
						pressed={scope === "global"}
					/>
					<IconButton
						icon={sortMode === "recent" ? <Clock /> : <ArrowDownAZ />}
						label={t(sortMode === "recent" ? "sessionPicker.sortAlpha" : "sessionPicker.sortRecent")}
						onClick={() => setSortMode(m => (m === "recent" ? "alpha" : "recent"))}
					/>
					<IconButton
						icon={<FolderTree />}
						label={t(effectiveShowPath ? "sessionPicker.hidePaths" : "sessionPicker.showPaths")}
						onClick={() => setShowPath(!effectiveShowPath)}
						pressed={effectiveShowPath}
					/>
				</>
			}
			nav={nav}
			onClose={close}
			open={open}
			showOptions={!error && !loading && optionCount > 0}
			subHeader={
				<div
					className="flex flex-wrap items-center gap-1 border-b border-(--sc-line) px-4 py-2 [--hit-gap-x:2px] [--hit-gap-y:2px]"
					data-session-picker-chips
				>
					{(["needs", "working", "open"] as const).map(chip => (
						<Chip
							data-session-picker-chip={chip}
							key={chip}
							onPressedChange={() => setStateChips(c => toggleValue(c, chip))}
							pressed={stateChips.includes(chip)}
						>
							{t(`sessionPicker.chip.${chip}`)}
						</Chip>
					))}
					{projects.map(name => (
						<Chip
							data-session-picker-chip="project"
							key={`project:${name}`}
							onPressedChange={() => setProjectChips(c => toggleValue(c, name))}
							pressed={projectChips.includes(name)}
						>
							{name}
						</Chip>
					))}
				</div>
			}
		>
			<PickerBodyState
				error={error}
				loading={loading}
				loadingLabel={t("sessionPicker.loading")}
				onRetry={() => setAttempt(c => c + 1)}
				skeletonClassName="py-3"
				skeletonWidths={[70, 52, 64, 46, 58]}
			>
				{listed.length === 0 && !contentPending && (
					<EmptyState
						size="sm"
						title={
							sessions.length === 0
								? t(scope === "local" ? "sessionPicker.emptyLocal" : "sessionPicker.empty")
								: t("sessionPicker.noMatch", { query })
						}
					/>
				)}
				{held.length > 0 ? (
					<>
						<OptionGroup count={held.length} data-session-picker-open label={t("sessionPicker.group.open")}>
							{renderGroup(held, 0)}
						</OptionGroup>
						{rest.length > 0 && (
							<OptionGroup count={rest.length} label={t("sessionPicker.group.other")}>
								{renderGroup(rest, held.length)}
							</OptionGroup>
						)}
					</>
				) : (
					renderGroup(rest, 0)
				)}
				{createName && (
					<OptionRow
						{...nav.rowProps(listed.length)}
						aria-posinset={optionCount}
						aria-setsize={optionCount}
						data-session-picker-create
						onClick={createWorktree}
					>
						<Plus aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)" />
						<span className="min-w-0 flex-1 truncate text-sc-md">
							{t("sessionPicker.createWorktree", { name: createName })}
						</span>
					</OptionRow>
				)}
			</PickerBodyState>
			{contentPending && !error && !loading && (
				<Spinner className="w-full justify-center py-3" label={t("sessionPicker.searchingContent")} size="sm" />
			)}
		</PickerModal>
	);
}
