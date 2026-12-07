/**
 * Diff panel: latest edit-tool diffs from the tools store (unified/split), chronological
 * virtualized timeline grouped by file with activity sparkline, plus repository & commit history views.
 */
import { Columns2, FileCode2, Rows3 } from "lucide-react";
import { useMemo, useRef, useState } from "react";
import { useShellMode } from "../../hooks/use-shell-mode";
import { type DiffLine, DiffView, parseDiff } from "../../lib/diff";
import { formatClock, formatTimeAgo, resultDetails, resultText } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { PREVIEW_TEXT_CHARS } from "../../lib/preview";
import { useSessionStore } from "../../stores/session";
import { type ToolEntry, useToolsStore } from "../../stores/tools";
import { type ChangesMode, useUiStore } from "../../stores/ui";
import { Card, DisclosureButton, EmptyState, IconButton, Select } from "../common";
import { workspaceRelativePath } from "./FilesPanel";
import { ChangeCounts, PANEL_ROW_SURFACE, PanelToolbar } from "./PanelChrome";
import { toggleSetItem } from "./panel-hooks";
import { RepositoryChanges } from "./RepositoryChanges";
import { CommitHistory } from "./scm/CommitHistory";
import { VirtualRows } from "./scm/DiffLines";
import { countDiffLines } from "./scm/scm-ui";

const DIFF_TOOLS = new Set(["edit", "apply_patch", "ast_edit", "write"]);
const MODES: readonly ChangesMode[] = ["repository", "commits", "current", "timeline", "artifacts"];

export interface DiffCandidate {
	id: string;
	toolName: string;
	file: string;
	diff: string;
	timestamp: number;
	adds: number;
	removes: number;
	isError: boolean;
	isContent: boolean;
	isVirtual: boolean;
}

const asString = (value: unknown): string | null => (typeof value === "string" && value.length > 0 ? value : null);

/** Best-effort file name from tool args, result details, or hashline input header. */
function deriveFile(args: Record<string, unknown>, diff: string, details: Record<string, unknown> | undefined): string {
	const path =
		asString(args.path) ??
		asString(args.file_path) ??
		asString(args.file) ??
		asString(details?.path) ??
		asString(details?.resolvedPath);
	return path ?? diff.match(/^\[([^\]#]+)#/)?.[1] ?? "edit";
}

/** Parsed candidates per finished tool entry (cached by entry identity). */
const candidatesByEntry = new WeakMap<ToolEntry, { id: string; candidates: DiffCandidate[] }>();

function entryCandidates(id: string, entry: ToolEntry): DiffCandidate[] {
	const cached = candidatesByEntry.get(entry);
	if (cached?.id === id) return cached.candidates;
	const candidates: DiffCandidate[] = [];
	const details = resultDetails(entry.result);
	const files = Array.isArray(details?.perFileResults) ? details.perFileResults : [details ?? {}];
	for (const [index, raw] of files.entries()) {
		if (!raw || typeof raw !== "object") continue;
		const fileResult = raw as Record<string, unknown>;
		const isError = fileResult.error != null || fileResult.isError === true || (entry.isError && files.length === 1);
		const actualDiff = asString(fileResult.diff);
		const isContent = isError || !actualDiff;
		const diff = isError
			? (asString(fileResult.error) ?? resultText(entry.result))
			: (actualDiff ?? (entry.toolName === "write" ? asString(entry.args.content) : null));
		if (diff === null) continue;
		const file = asString(fileResult.path) ?? deriveFile(entry.args, diff, details);
		const counts = isContent ? { added: 0, removed: 0 } : countDiffLines(parseDiff(diff));
		candidates.push({
			id: `${id}:${index}`,
			toolName: entry.toolName,
			file,
			diff,
			timestamp: entry.endTime ?? entry.startTime,
			adds: counts.added,
			removes: counts.removed,
			isError,
			isContent,
			isVirtual: /^[a-z][a-z0-9+.-]*:\/\//i.test(file) && !file.startsWith("file://"),
		});
	}
	candidatesByEntry.set(entry, { id, candidates });
	return candidates;
}

const isFinishedDiff = (entry: ToolEntry): boolean =>
	DIFF_TOOLS.has(entry.toolName) && (entry.status === "done" || entry.status === "error");

/** Keep multi-file results distinct; failed or pending writes are never counted as applied changes. */
export function buildEditCandidates(tools: ReadonlyMap<string, ToolEntry>): DiffCandidate[] {
	const out: DiffCandidate[] = [];
	for (const [id, entry] of tools) if (isFinishedDiff(entry)) out.push(...entryCandidates(id, entry));
	return out.sort((a, b) => b.timestamp - a.timestamp);
}

interface CandidatesSnapshot {
	tools: ReadonlyMap<string, ToolEntry>;
	version: number;
	ids: string[];
	entries: ToolEntry[];
	candidates: DiffCandidate[];
}

/** Edit candidates that only recompute when a finished edit/write entry changes. */
function useEditCandidates(): DiffCandidate[] {
	const snapshot = useRef<CandidatesSnapshot | null>(null);
	return useToolsStore(state => {
		const previous = snapshot.current;
		const { finishedTools: tools, finishedVersion: version } = state;
		if (previous?.tools === tools && previous.version === version) return previous.candidates;
		const ids: string[] = [];
		const entries: ToolEntry[] = [];
		let same = previous !== null;
		for (const [id, entry] of tools) {
			if (!isFinishedDiff(entry)) continue;
			if (same && (previous?.entries[entries.length] !== entry || previous.ids[ids.length] !== id)) same = false;
			ids.push(id);
			entries.push(entry);
		}
		if (same && previous && entries.length === previous.entries.length) {
			snapshot.current = { ...previous, tools, version };
			return previous.candidates;
		}
		const candidates = buildEditCandidates(tools);
		snapshot.current = { tools, version, ids, entries, candidates };
		return candidates;
	});
}

function EditPreview({ entry }: { entry: DiffCandidate }) {
	const t = useT();
	if (!entry.isContent) return <DiffView diff={entry.diff} filePath={entry.file} />;
	return (
		<div>
			<p className={`text-sc-xs ${entry.isError ? "text-(--sc-danger)" : "text-(--sc-text-muted)"}`}>
				{t(entry.isError ? "diffPanel.failedEdit" : "diffPanel.writtenContent")}
			</p>
			<pre className="overflow-auto whitespace-pre-wrap break-words font-mono text-sc-sm">
				{entry.diff.slice(0, PREVIEW_TEXT_CHARS)}
			</pre>
			{entry.diff.length > PREVIEW_TEXT_CHARS && <p>{t("diffPanel.previewLimited")}</p>}
		</div>
	);
}

/** Pair remove/add runs into side-by-side rows for split view. */
function toSplitRows(lines: DiffLine[]): { left: DiffLine | null; right: DiffLine | null }[] {
	const rows: { left: DiffLine | null; right: DiffLine | null }[] = [];
	let removes: DiffLine[] = [];
	let adds: DiffLine[] = [];
	const flush = () => {
		const width = Math.max(removes.length, adds.length);
		for (let i = 0; i < width; i++) rows.push({ left: removes[i] ?? null, right: adds[i] ?? null });
		removes = [];
		adds = [];
	};
	for (const line of lines) {
		if (line.type === "remove") {
			if (adds.length > 0) flush();
			removes.push(line);
		} else if (line.type === "add") {
			adds.push(line);
		} else {
			if (removes.length > 0 || adds.length > 0) flush();
			rows.push({ left: line, right: line });
		}
	}
	if (removes.length > 0 || adds.length > 0) flush();
	return rows;
}

const LINE_CLASS: Record<DiffLine["type"], string> = {
	add: "bg-(--sc-success-soft) text-(--sc-success-on-soft)",
	remove: "bg-(--sc-danger-soft) text-(--sc-danger-on-soft)",
	context: "text-(--sc-text-muted)",
};

function SplitDiff({ diff }: { diff: string }) {
	const rows = useMemo(() => toSplitRows(parseDiff(diff)), [diff]);
	return (
		<Card
			className="grid grid-cols-2 gap-px overflow-x-auto bg-(--sc-line) font-mono text-sc-sm leading-(--sc-leading-normal)"
			padding="none"
		>
			{(["left", "right"] as const).map(side => (
				<div className="min-w-0 bg-(--sc-surface-elevated)" key={side}>
					{rows.map((row, index) => {
						const line = row[side];
						return (
							<div
								className={`px-2 whitespace-pre ${line ? LINE_CLASS[line.type] : "text-transparent"}`}
								key={index}
							>
								{line
									? `${line.type === "add" ? "+" : line.type === "remove" ? "-" : " "}${line.content}`
									: "·"}
							</div>
						);
					})}
				</div>
			))}
		</Card>
	);
}

interface FileGroup {
	file: string;
	edits: DiffCandidate[];
	adds: number;
	removes: number;
	latest: number;
}

function buildFileGroups(candidates: DiffCandidate[]): FileGroup[] {
	const byFile = new Map<string, FileGroup>();
	for (const candidate of candidates) {
		let group = byFile.get(candidate.file);
		if (!group) {
			group = { file: candidate.file, edits: [], adds: 0, removes: 0, latest: 0 };
			byFile.set(candidate.file, group);
		}
		group.edits.push(candidate);
		group.adds += candidate.adds;
		group.removes += candidate.removes;
		group.latest = Math.max(group.latest, candidate.timestamp);
	}
	return [...byFile.values()].sort((a, b) => b.latest - a.latest);
}

type TimelineRow = { kind: "file"; group: FileGroup } | { kind: "edit"; entry: DiffCandidate };

const ACTIVITY_BINS = 36;

/** Compact sparkline/heat strip of edit activity across the session time span. */
function EditActivityStrip({ edits }: { edits: DiffCandidate[] }) {
	const t = useT();
	const activity = useMemo(() => {
		const bins = Array.from({ length: ACTIVITY_BINS }, () => ({ adds: 0, removes: 0, edits: 0 }));
		const start = edits[edits.length - 1]?.timestamp ?? 0;
		const end = edits[0]?.timestamp ?? start;
		const span = Math.max(1, end - start);
		let peak = 1;
		for (const edit of edits) {
			const bin = bins[Math.min(ACTIVITY_BINS - 1, Math.floor(((edit.timestamp - start) / span) * ACTIVITY_BINS))];
			if (!bin) continue;
			bin.adds += edit.adds;
			bin.removes += edit.removes;
			bin.edits += 1;
			peak = Math.max(peak, bin.adds + bin.removes);
		}
		return { bins, peak, start, span };
	}, [edits]);

	return (
		<div aria-hidden className="flex h-7 items-stretch gap-px">
			{activity.bins.map((bin, index) => {
				const total = bin.adds + bin.removes;
				const binStart = activity.start + (activity.span * index) / ACTIVITY_BINS;
				const binEnd = activity.start + (activity.span * (index + 1)) / ACTIVITY_BINS;
				return (
					<div
						className="flex min-w-0 flex-1 flex-col justify-end"
						key={index}
						title={
							total === 0
								? undefined
								: t("diffPanel.activity", {
										edits: bin.edits,
										plural: bin.edits === 1 ? "" : "s",
										adds: bin.adds,
										removes: bin.removes,
										start: formatClock(binStart),
										end: formatClock(binEnd),
									})
						}
					>
						{total > 0 && (
							<div
								className="flex w-full flex-col overflow-hidden rounded-(--sc-radius-sm)"
								style={{ height: `${Math.max(15, (total / activity.peak) * 100)}%` }}
							>
								<div className="bg-(--sc-danger)" style={{ height: `${(bin.removes / total) * 100}%` }} />
								<div className="bg-(--sc-success)" style={{ height: `${(bin.adds / total) * 100}%` }} />
							</div>
						)}
					</div>
				);
			})}
		</div>
	);
}

/**
 * An edited file's path as the session sees it: relative to the session's folder,
 * with the folder part giving way to an ellipsis first so the file name is always shown.
 */
export function FilePath({ file, cwd }: { file: string; cwd: string | null }) {
	const shown = (cwd ? workspaceRelativePath(file, cwd) : null) || file;
	const slash = shown.lastIndexOf("/");
	const dirPrefix = shown.slice(0, slash + 1);
	return (
		<span className="flex min-w-0 font-mono" title={file}>
			{dirPrefix && <span className="min-w-0 truncate text-(--sc-text-muted)">{dirPrefix}</span>}
			<span className="max-w-full shrink-0 truncate">{shown.slice(slash + 1)}</span>
		</span>
	);
}

function FileGroupHeader({
	group,
	collapsed,
	onToggle,
}: {
	group: FileGroup;
	collapsed: boolean;
	onToggle: () => void;
}) {
	const cwd = useSessionStore(state => state.cwd);
	return (
		<DisclosureButton className={PANEL_ROW_SURFACE} onToggle={onToggle} open={!collapsed} title={group.file}>
			<FileCode2 className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)" />
			<span className="min-w-0 text-sc-sm text-(--sc-text)">
				<FilePath cwd={cwd} file={group.file} />
			</span>
			<span className="ml-auto flex shrink-0 items-center gap-1.5 font-mono text-sc-xs">
				<ChangeCounts added={group.adds} removed={group.removes} />
				<span className="px-1 py-px text-sc-2xs text-(--sc-text-muted)">×{group.edits.length}</span>
			</span>
		</DisclosureButton>
	);
}

function EditTimelineRow({
	entry,
	expanded,
	onToggle,
}: {
	entry: DiffCandidate;
	expanded: boolean;
	onToggle: () => void;
}) {
	const t = useT();
	return (
		<div className="pb-0.5 pl-4">
			<DisclosureButton className={PANEL_ROW_SURFACE} onToggle={onToggle} open={expanded}>
				<ChangeCounts added={entry.adds} className="gap-1 font-mono" removed={entry.removes} />
				<span className="shrink-0 px-1.5 py-px text-sc-2xs text-(--sc-text-muted)">{entry.toolName}</span>
				{entry.isError && (
					<span className="shrink-0 px-1 py-px text-sc-2xs text-(--sc-danger)">{t("diffPanel.error")}</span>
				)}
				<span className="ml-auto shrink-0 text-sc-xs text-(--sc-text-muted)" title={formatClock(entry.timestamp)}>
					{formatTimeAgo(entry.timestamp)}
				</span>
			</DisclosureButton>
			{expanded && (
				<Card className="mt-0.5 overflow-hidden py-1" padding="none" surface="code">
					<EditPreview entry={entry} />
				</Card>
			)}
		</div>
	);
}

function DiffTimeline({ candidates }: { candidates: DiffCandidate[] }) {
	const t = useT();
	const groups = useMemo(() => buildFileGroups(candidates), [candidates]);
	const totals = useMemo(
		() =>
			candidates.reduce(
				(sum, candidate) => ({ added: sum.added + candidate.adds, removed: sum.removed + candidate.removes }),
				{ added: 0, removed: 0 },
			),
		[candidates],
	);
	const [collapsedFiles, setCollapsedFiles] = useState<Set<string>>(() => new Set());
	const [expandedId, setExpandedId] = useState<string | null>(null);
	const [scroller, setScroller] = useState<HTMLDivElement | null>(null);

	const rows = useMemo<TimelineRow[]>(() => {
		const out: TimelineRow[] = [];
		for (const group of groups) {
			out.push({ kind: "file", group });
			if (collapsedFiles.has(group.file)) continue;
			for (const entry of group.edits) out.push({ kind: "edit", entry });
		}
		return out;
	}, [groups, collapsedFiles]);

	return (
		<div className="flex min-h-0 flex-1 flex-col">
			<div className="space-y-1.5 border-b border-(--sc-line) px-2.5 py-2">
				<div className="flex flex-wrap items-center gap-2 text-sc-xs text-(--sc-text-muted)">
					<span>
						{t("diffPanel.summary", {
							edits: candidates.length,
							editPlural: candidates.length === 1 ? "" : "s",
							files: groups.length,
							filePlural: groups.length === 1 ? "" : "s",
						})}
					</span>
					<ChangeCounts added={totals.added} className="ml-auto font-mono" removed={totals.removed} />
				</div>
				<EditActivityStrip edits={candidates} />
			</div>
			<div ref={setScroller} className="min-h-0 flex-1 overflow-y-auto overscroll-contain px-2 py-1.5">
				<VirtualRows
					estimate={index => {
						const row = rows[index];
						if (!row) return 28;
						return row.kind === "file" ? 30 : row.entry.id === expandedId ? 280 : 26;
					}}
					itemKey={row => (row.kind === "file" ? `file:${row.group.file}` : row.entry.id)}
					items={rows}
					measureRect
					overscan={10}
					remeasureKey={expandedId}
					scroller={scroller}
				>
					{row =>
						row.kind === "file" ? (
							<FileGroupHeader
								collapsed={collapsedFiles.has(row.group.file)}
								group={row.group}
								onToggle={() => setCollapsedFiles(previous => toggleSetItem(previous, row.group.file))}
							/>
						) : (
							<EditTimelineRow
								entry={row.entry}
								expanded={expandedId === row.entry.id}
								onToggle={() => setExpandedId(previous => (previous === row.entry.id ? null : row.entry.id))}
							/>
						)
					}
				</VirtualRows>
			</div>
		</div>
	);
}

export function DiffPanel() {
	const t = useT();
	const allCandidates = useEditCandidates();
	const [selectedId, setSelectedId] = useState<string | null>(null);
	const phone = useShellMode() === "phone";
	const [splitChosen, setSplit] = useState(false);
	const split = splitChosen && !phone;
	const mode = useUiStore(state => state.changesMode);
	const setMode = useUiStore(state => state.setChangesMode);
	const sessionId = useSessionStore(state => state.sessionId);
	const cwd = useSessionStore(state => state.cwd);
	const candidates = useMemo(
		() => allCandidates.filter(entry => (mode === "artifacts" ? entry.isVirtual : !entry.isVirtual)),
		[allCandidates, mode],
	);

	const selected = candidates.find(c => c.id === selectedId) ?? candidates[0] ?? null;
	const sourceSelector = (
		<Select
			aria-label={t("diffPanel.title")}
			controlSize="sm"
			value={mode}
			onChange={event => setMode(event.target.value as ChangesMode)}
			options={MODES.map(value => ({ value, label: t(`diffPanel.mode.${value}`) }))}
		/>
	);

	return (
		<div className="flex h-full min-h-0 min-w-0 flex-col">
			{mode !== "repository" && mode !== "commits" && (
				<PanelToolbar>
					{sourceSelector}
					{mode === "current" && !phone && (
						<div className="ml-auto flex shrink-0 items-center gap-1">
							<IconButton
								icon={<Rows3 />}
								label={t("diffPanel.unified")}
								onClick={() => setSplit(false)}
								pressed={!split}
								size="sm"
							/>
							<IconButton
								icon={<Columns2 />}
								label={t("diffPanel.split")}
								onClick={() => setSplit(true)}
								pressed={split}
								size="sm"
							/>
						</div>
					)}
				</PanelToolbar>
			)}
			{mode === "repository" ? (
				<RepositoryChanges key={sessionId} sourceSelector={sourceSelector} />
			) : mode === "commits" ? (
				<CommitHistory key={sessionId} sourceSelector={sourceSelector} />
			) : candidates.length === 0 ? (
				<div className="min-h-0 flex-1 overflow-y-auto px-3 pb-3">
					<EmptyState icon={<FileCode2 />} size="sm" title={t("diffPanel.empty")} />
				</div>
			) : mode === "timeline" || mode === "artifacts" ? (
				<DiffTimeline candidates={candidates} />
			) : (
				<>
					{candidates.length > 1 && (
						<div className="border-b border-(--sc-line) px-2.5 py-1.5">
							<Select
								aria-label={t("diffPanel.selectFile")}
								controlSize="sm"
								className="w-full"
								onChange={event => setSelectedId(event.target.value)}
								value={selected?.id ?? ""}
								options={candidates.map(candidate => ({
									value: candidate.id,
									label: `${workspaceRelativePath(candidate.file, cwd ?? "") || candidate.file} — ${candidate.toolName}`,
								}))}
							/>
						</div>
					)}
					<div className="min-h-0 flex-1 overflow-y-auto px-2.5 py-2">
						{selected && (
							<div className="space-y-1.5">
								<div className="flex min-h-(--sc-control-sm) min-w-0 items-center gap-1.5 text-sc-xs text-(--sc-text-muted)">
									<FileCode2 className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)" />
									<span className="min-w-0">
										<FilePath cwd={cwd} file={selected.file} />
									</span>
									<span className="ml-auto shrink-0 px-1.5 py-px text-sc-2xs text-(--sc-text-muted)">
										{selected.toolName}
									</span>
								</div>
								{split && !selected.isContent ? (
									<SplitDiff diff={selected.diff} />
								) : (
									<EditPreview entry={selected} />
								)}
							</div>
						)}
					</div>
				</>
			)}
		</div>
	);
}
