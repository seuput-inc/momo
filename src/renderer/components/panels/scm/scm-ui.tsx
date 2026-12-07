/**
 * Shared SCM presentation pieces and helpers: sticky bar surface, back-button subview header,
 * changed-file row, git status classification, and diff line counting.
 */
import { ArrowLeft, FolderGit2 } from "lucide-react";
import type { ReactNode } from "react";
import { isConflictStatus } from "../../../../shared/git-status";
import type { RpcGitSubmoduleMark } from "../../../../shared/rpc-types";
import { cx } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { IconButton, ListRow } from "../../common";
import { ChangeCounts, ChangeStatus, type ChangeStatusName } from "../PanelChrome";
import { FileIcon } from "../viewers/FileViewer";
import { SubmoduleBadges } from "./submodules";

export const STICKY_PANEL_BAR =
	"sticky top-0 z-(--sc-z-sticky) bg-(--sc-surface-sidebar) [[data-sheet-panel]_&]:bg-(--sc-surface-popover)";

export function statusName(file: { status: string; oldPath?: string }): ChangeStatusName {
	if (isConflictStatus(file.status)) return "conflicted";
	if (file.status === "??") return "untracked";
	if (file.oldPath || file.status.includes("R")) return "renamed";
	if (file.status.includes("D")) return "deleted";
	if (file.status.includes("A") || file.status === "C") return "added";
	return "modified";
}

export const sumDiffCounts = (items: readonly { added?: number; removed?: number }[]) =>
	items.reduce<{ added: number; removed: number }>(
		(acc, item) => ({ added: acc.added + (item.added ?? 0), removed: acc.removed + (item.removed ?? 0) }),
		{ added: 0, removed: 0 },
	);

export const countDiffLines = (lines: readonly { type: string }[]) =>
	lines.reduce(
		(acc, line) => ({
			added: acc.added + (line.type === "add" ? 1 : 0),
			removed: acc.removed + (line.type === "remove" ? 1 : 0),
		}),
		{ added: 0, removed: 0 },
	);

export function SubViewHeader(props: {
	title: ReactNode;
	titleText?: string;
	backLabel: string;
	onBack: () => void;
	sticky?: boolean;
	className?: string;
	children?: ReactNode;
}) {
	return (
		<div
			className={cx(
				"flex min-h-(--sc-control-md) items-center gap-1 px-2 py-1",
				props.sticky && STICKY_PANEL_BAR,
				props.className,
			)}
		>
			<IconButton icon={<ArrowLeft />} label={props.backLabel} onClick={props.onBack} size="sm" />
			<span className="min-w-0 flex-1 truncate text-sc-sm" title={props.titleText}>
				{props.title}
			</span>
			{props.children}
		</div>
	);
}

export interface ChangedFileEntry {
	path: string;
	status: string;
	oldPath?: string;
	added?: number;
	removed?: number;
	submodule?: RpcGitSubmoduleMark;
}

export function ChangedFileRow(props: {
	file: ChangedFileEntry;
	selected?: boolean;
	inlineDir?: boolean;
	className?: string;
	onSelect: () => void;
}) {
	const t = useT();
	const { file, inlineDir } = props;
	const slash = file.path.lastIndexOf("/");
	const dir = slash >= 0 ? file.path.slice(0, slash) : "";
	const status = statusName(file);
	const iconCls = "size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)";
	return (
		<ListRow
			className={props.className}
			leading={
				file.submodule ? (
					<FolderGit2 aria-hidden className={iconCls} />
				) : (
					<FileIcon className={iconCls} path={file.path} />
				)
			}
			meta={
				<>
					{file.submodule && <SubmoduleBadges mark={file.submodule} />}
					<ChangeCounts added={file.added} removed={file.removed} />
				</>
			}
			onClick={props.onSelect}
			secondary={
				!inlineDir && dir ? (
					<span className="min-w-0 flex-1 truncate text-left text-(--sc-text-subtle)" dir="rtl">
						{`\u200E${dir}`}
					</span>
				) : undefined
			}
			selected={props.selected}
			size="sm"
			title={
				<>
					{file.path.slice(slash + 1)}
					{inlineDir && dir && <span className="ml-2 text-sc-xs text-(--sc-text-subtle)">{dir}</span>}
					<span className="sr-only">, {t(`diffPanel.status.${status}`)}</span>
				</>
			}
			titleText={file.oldPath ? `${file.oldPath} → ${file.path}` : file.path}
			trailing={<ChangeStatus status={status} />}
		/>
	);
}
