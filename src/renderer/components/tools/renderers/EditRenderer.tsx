import { ArrowRightLeft, FilePlus2, Pencil, Trash2 } from "lucide-react";
import { useState } from "react";
import { DiffView } from "../../../lib/diff";
import { cx, headLines, resultDetails, resultText } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { PREVIEW_SCROLL_LG } from "../../../lib/preview";
import { Collapse, CopyButton, DisclosureButton, ErrorDetail } from "../../common";
import { unifiedDiffStats } from "../diff-stats";
import {
	asOp,
	asPerFileResults,
	type EditOp,
	type EditPerFileResult,
	editArgumentPaths,
	editInputSections,
	editRawInput,
	editRecordDiff,
	replacementEdit,
} from "../edit-args";
import { PathLink } from "../media/PathLink";
import { BodyPathLink, DiffStatChip, ToolPathTarget, type ToolRendererProps } from "../ToolCard";
import { DiagnosticsSection, diagnosticsCount, resultDiagnostics } from "./Diagnostics";
import { GenericRenderer, ToolArgumentPath } from "./GenericRenderer";
import { liveDiffProps } from "./live-diff";
import { ToolSurface } from "./ToolTextPreview";
import { asNonEmptyString, asNumber, asRecords, asString, ToolMutedNote } from "./tool-frame";

/** Ceiling for error bodies (hashline mismatches embed source context). */
const EDIT_ERROR_LINES = 100;

interface EditHeaderProps {
	op?: EditOp;
	/** Title override — set by move-only rows, which also take the move icon. */
	title?: string;
	path: string;
	/** Destination of a move/rename — rendered as `path → moveTo`. */
	moveTo?: string;
	firstChangedLine?: number;
	/** Diff whose +added/-removed stats ride the header; omitted when absent. */
	diff?: string;
	isError?: boolean;
	/** Live multi-file block: the card names the operation, so only the file and its stats remain. */
	bare?: boolean;
	/**
	 * The row above shows this file with its `+N −M`: only what it lacks stays (a create, delete or move, the move's
	 * target) beside an "Open file" link.
	 */
	rowShowsTarget?: boolean;
}

function EditHeader({
	op,
	title,
	path,
	moveTo,
	firstChangedLine,
	diff,
	isError,
	bare,
	rowShowsTarget,
}: EditHeaderProps) {
	const t = useT();
	const Icon = op === "delete" ? Trash2 : op === "create" ? FilePlus2 : title != null ? ArrowRightLeft : Pencil;
	const label =
		title ??
		(op === "create"
			? t("tools.edit.op.create")
			: op === "delete"
				? t("tools.edit.op.delete")
				: t("tools.edit.op.edit"));
	const stats = diff && !rowShowsTarget ? unifiedDiffStats(diff) : null;
	// Under a row that shows the file, a plain edit's label and icon only repeat the row's pencil.
	const plainEdit = rowShowsTarget && title == null && op !== "create" && op !== "delete";
	return (
		<div className="omp-tool-edit-heading flex items-center gap-1.5 font-mono text-sc-xs">
			{bare || plainEdit ? null : (
				<>
					<Icon
						className={cx(
							"size-(--sc-icon-sm) shrink-0",
							isError ? "text-(--sc-danger)" : "text-(--sc-text-subtle)",
						)}
					/>
					<span
						className={cx("shrink-0 font-semibold", isError ? "text-(--sc-danger)" : "text-(--sc-text-muted)")}
					>
						{label}
					</span>
				</>
			)}
			{path && (
				<BodyPathLink
					path={path}
					rowShowsTarget={rowShowsTarget}
					suffix={firstChangedLine ? `:${firstChangedLine}` : undefined}
				/>
			)}
			{moveTo && (
				<>
					<span className="shrink-0 text-(--sc-text-subtle)">→</span>
					<PathLink path={moveTo} className="truncate">
						<ToolPathTarget path={moveTo} />
					</PathLink>
				</>
			)}
			{stats && (stats.added > 0 || stats.removed > 0) && <DiffStatChip stats={stats} />}
		</div>
	);
}

/** A file's diff: the newest changed region on the live surface, the whole diff in the transcript. */
function EditDiff({ diff, path, livePreview }: { diff: string; path: string; livePreview?: boolean }) {
	return (
		<ToolSurface className="omp-tool-diff-well overflow-hidden rounded-(--sc-radius-lg) border border-(--sc-line) p-0 font-sans">
			<DiffView
				{...(livePreview ? liveDiffProps(diff) : { diff })}
				className={PREVIEW_SCROLL_LG}
				filePath={path}
				variant="chat"
			/>
		</ToolSurface>
	);
}

/** Keep the complete path and provider result, but show the pair together as one change. */
export function ReplacementRenderer(props: ToolRendererProps) {
	const t = useT();
	const [open, setOpen] = useState(true);
	const edit = replacementEdit(props.args);
	if (!edit) return <GenericRenderer {...props} />;
	const diff = editRecordDiff({ old_text: edit.target, new_text: edit.replacement });
	const rest = Object.fromEntries(Object.entries(props.args).filter(([name]) => !edit.keys.includes(name)));
	return (
		<div className="omp-tool-editor omp-tool-edit flex min-w-0 flex-col gap-1">
			{!props.livePreview && (
				<div className="flex min-w-0 items-center gap-1 pe-2">
					<DisclosureButton
						chevron="end"
						className="omp-tool-field min-w-0 flex-1 rounded-(--sc-radius-sm) text-sc-xs hover:bg-(--sc-hover)"
						open={open}
						onToggle={() => setOpen(!open)}
					>
						<ToolArgumentPath path={edit.path} />
						{diff && <DiffStatChip stats={unifiedDiffStats(diff)} />}
					</DisclosureButton>
					<CopyButton label={t("tools.generic.copyPath")} text={edit.path} />
				</div>
			)}
			{diff &&
				(props.livePreview ? (
					<EditDiff diff={diff} path={edit.path} livePreview />
				) : (
					<Collapse open={open}>
						<EditDiff diff={diff} path={edit.path} />
					</Collapse>
				))}
			<GenericRenderer {...props} args={rest} />
		</div>
	);
}

function EditErrorBox({ error, omitted = 0, scroll }: { error?: string; omitted?: number; scroll?: boolean }) {
	const t = useT();
	return (
		<div
			className={cx(
				"rounded bg-(--sc-tool-error-bg) px-2 py-1.5 text-omp-sm text-(--sc-danger)",
				scroll && "max-h-72 overflow-y-auto",
			)}
		>
			{t("tools.edit.failed")}
			<ErrorDetail className="mt-1 whitespace-pre-wrap" error={error} />
			{omitted > 0 && <div className="mt-1 text-omp-xs opacity-70">{t("tools.read.more", { count: omitted })}</div>}
		</div>
	);
}

function PendingNotice({ label }: { label: string }) {
	return (
		<div className="flex items-center gap-1.5 text-omp-sm text-(--sc-text-subtle)">
			<span aria-hidden className="size-[7px] shrink-0 rounded-full bg-(--sc-accent)" />
			{label}
		</div>
	);
}

/** One file of a multi-file edit result: header + diff, or an inline op row. */
function PerFileEditBlock({ file, livePreview }: { file: EditPerFileResult; livePreview?: boolean }) {
	const t = useT();
	const displayPath = file.sourcePath ?? file.path;

	if (file.isError) {
		return (
			<div className="flex flex-col gap-1.5">
				<EditHeader op={file.op} path={displayPath} moveTo={file.move} isError />
				<EditErrorBox error={file.displayErrorText ?? file.errorText} />
			</div>
		);
	}

	// Delete and move-only results carry no diff — inline status rows.
	if (!file.diff) {
		if (file.op === "delete") return <EditHeader op="delete" path={displayPath} moveTo={file.move} />;
		if (file.move || file.sourcePath) {
			return <EditHeader title={t("tools.edit.op.move")} path={displayPath} moveTo={file.move ?? file.path} />;
		}
		return (
			<div className="flex flex-col gap-1.5">
				<EditHeader op={file.op} path={displayPath} />
				{file.op !== "create" && <ToolMutedNote>{t("tools.edit.noChangesTo", { path: file.path })}</ToolMutedNote>}
			</div>
		);
	}

	// Live, the card names the operation: each file keeps only its name and stats.
	return (
		<div className="flex flex-col gap-1.5">
			<EditHeader
				op={file.op}
				path={displayPath}
				moveTo={file.move}
				firstChangedLine={file.firstChangedLine}
				diff={file.diff}
				bare={livePreview}
			/>
			<EditDiff diff={file.diff} path={displayPath} livePreview={livePreview} />
		</div>
	);
}

/**
 * File edit: op/path/stats header + unified diff from `details.diff` (or
 * `details.perFileResults` for multi-file batches), rendered via DiffView.
 * Delete/move-only ops render as inline rows. Falls back to the args
 * (edits[] pairs, patch diff, apply_patch input, legacy old/new strings)
 * while streaming or for history entries without details.
 */
export function EditRenderer(props: ToolRendererProps) {
	if (!props.livePreview) {
		const diagnostics = props.isError ? [] : resultDiagnostics(resultDetails(props.result));
		if (diagnosticsCount(diagnostics) === 0) return <EditContent {...props} />;
		return (
			<div className="flex flex-col gap-2">
				<EditContent {...props} />
				<DiagnosticsSection files={diagnostics} />
			</div>
		);
	}
	return (
		<div className="omp-tool-editor omp-tool-edit">
			<EditContent {...props} />
		</div>
	);
}

function EditContent({
	args,
	result,
	isError,
	isPartial,
	partialResult,
	livePreview,
	rowShowsTarget,
}: ToolRendererProps) {
	const t = useT();
	const details = resultDetails(result) ?? resultDetails(partialResult);
	const perFileResults = asPerFileResults(details?.perFileResults);

	// Args drive the header and the no-details fallback (streaming previews,
	// legacy history). Replace mode: edits[] of old_text/new_text; patch mode:
	// edits[] of op/rename/diff; hashline: edits[] with per-entry paths.
	const argEdits = asRecords(args.edits);
	const firstEdit = argEdits[0];
	const argPaths = editArgumentPaths(args);
	const totalFiles = argPaths.length;

	const op = asOp(args.op) ?? asOp(firstEdit?.op) ?? asOp(details?.op);
	const rawPath = asNonEmptyString(details?.sourcePath) ?? argPaths[0] ?? asNonEmptyString(details?.path) ?? "";
	const rename =
		asNonEmptyString(args.rename) ??
		asNonEmptyString(firstEdit?.rename) ??
		asNonEmptyString(firstEdit?.move) ??
		asNonEmptyString(details?.move);
	const detailDiff = asString(details?.diff) ?? "";
	const firstChangedLine = asNumber(details?.firstChangedLine);

	// Multi-file batch: one block per file result, plus a pending indicator
	// for files still being processed.
	if (perFileResults.length > 1 || (perFileResults.length > 0 && totalFiles > 1)) {
		const remaining = Math.max(0, totalFiles - perFileResults.length);
		return (
			<div className="flex flex-col gap-3">
				{perFileResults.map((file, index) => (
					<PerFileEditBlock key={`${index}:${file.path}`} file={file} livePreview={livePreview} />
				))}
				{remaining > 0 && isPartial && <PendingNotice label={t("tools.edit.morePending", { count: remaining })} />}
			</div>
		);
	}

	if (isError) {
		const bodyText = (resultText(result) || resultText(partialResult)).trim();
		const rawError = asNonEmptyString(details?.displayErrorText) ?? asNonEmptyString(details?.errorText) ?? bodyText;
		const { head: cappedError, omitted } = headLines(rawError, EDIT_ERROR_LINES);
		return (
			<div className="flex flex-col gap-1.5">
				<EditHeader op={op} path={rawPath} moveTo={rename} isError rowShowsTarget={rowShowsTarget} />
				<EditErrorBox error={cappedError} omitted={omitted} scroll />
			</div>
		);
	}

	// Delete / move-only results: no diff to box — an inline status row, kept on the live surface too.
	if (details && !detailDiff && (op === "delete" || rename)) {
		return (
			<EditHeader
				op={op}
				title={op === "delete" ? undefined : t("tools.edit.op.move")}
				path={rawPath}
				moveTo={rename}
				rowShowsTarget={rowShowsTarget}
			/>
		);
	}

	// apply_patch mode: the raw input is a patch document, not a unified diff.
	const patchInput = asNonEmptyString(editRawInput(args));
	// One diff for the whole call: the authoritative result, else (streaming or
	// legacy history) the args' patch, else a top-level legacy old/new pair.
	const singleDiff = details
		? detailDiff
		: (asNonEmptyString(args.diff) ??
			asNonEmptyString(args.previewDiff) ??
			(argEdits.length === 0 && !patchInput ? editRecordDiff(args) : undefined));
	if (singleDiff) {
		return (
			<div className="flex flex-col gap-1.5">
				{livePreview ? null : (
					<EditHeader
						op={op}
						path={rawPath}
						moveTo={rename}
						firstChangedLine={firstChangedLine}
						diff={singleDiff}
						rowShowsTarget={rowShowsTarget}
					/>
				)}
				<EditDiff diff={singleDiff} path={rawPath} livePreview={livePreview} />
			</div>
		);
	}

	if (details) {
		return (
			<div className="flex flex-col gap-1.5">
				<EditHeader op={op} path={rawPath} moveTo={rename} rowShowsTarget={rowShowsTarget} />
				{op !== "create" && (
					<ToolMutedNote>
						{rawPath ? t("tools.edit.noChangesTo", { path: rawPath }) : t("tools.edit.noChanges")}
					</ToolMutedNote>
				)}
			</div>
		);
	}

	if (argEdits.length > 0) {
		// Hashline-style batches span files: no single header path, every
		// entry gets its own path label. A single entry's diff also feeds the
		// header stats.
		const multiFileArgs = totalFiles > 1;
		return (
			<div className="flex flex-col gap-1.5">
				{livePreview ? null : (
					<EditHeader
						op={op}
						path={multiFileArgs ? "" : rawPath}
						moveTo={rename}
						diff={argEdits.length === 1 ? editRecordDiff(argEdits[0]) : undefined}
						rowShowsTarget={rowShowsTarget && !multiFileArgs}
					/>
				)}
				{argEdits.map((entry, index) => {
					const entryPath = asNonEmptyString(entry.path);
					const entryDiff = editRecordDiff(entry);
					const entryOp = asOp(entry.op);
					const entryRename = asNonEmptyString(entry.rename) ?? asNonEmptyString(entry.move);
					const key = `${index}:${entryPath ?? ""}`;
					if (entryDiff) {
						return (
							<div key={key} className="flex flex-col gap-1">
								{entryPath !== undefined && (multiFileArgs || entryPath !== rawPath) && (
									<div className="truncate font-mono text-omp-xs text-[var(--sc-text-subtle)]">
										{entryPath}
									</div>
								)}
								<EditDiff diff={entryDiff} path={entryPath ?? rawPath} livePreview={livePreview} />
							</div>
						);
					}
					if (entryOp === "delete" || entryRename) {
						return (
							<EditHeader
								key={key}
								op={entryOp}
								title={entryOp === "delete" ? undefined : t("tools.edit.op.move")}
								path={entryPath ?? rawPath}
								moveTo={entryRename}
							/>
						);
					}
					return null;
				})}
			</div>
		);
	}

	// Like stock's streaming edit call, the hashline/apply_patch DSL is never shown: until a diff
	// exists, each target file with its operation. Live, the card heading already names the first.
	const inputFiles = patchInput ? editInputSections(patchInput).slice(livePreview ? 1 : 0) : [];
	const pending = isPartial ? <PendingNotice label={t("tools.edit.applying")} /> : null;
	if (inputFiles.length > 0) {
		return (
			<div className="flex flex-col gap-1.5">
				{inputFiles.map((file, index) => (
					<EditHeader
						key={`${index}:${file.path}`}
						op={file.op}
						title={file.rename && file.op !== "delete" ? t("tools.edit.op.move") : undefined}
						path={file.path}
						moveTo={file.rename}
					/>
				))}
				{pending}
			</div>
		);
	}

	if (pending) return pending;
	return (
		<div className="flex flex-col gap-1.5">
			<EditHeader op={op} path={rawPath} moveTo={rename} rowShowsTarget={rowShowsTarget} />
			<ToolMutedNote>{t("tools.edit.applied")}</ToolMutedNote>
		</div>
	);
}
