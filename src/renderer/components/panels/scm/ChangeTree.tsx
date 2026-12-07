/**
 * The Changes panel's files as a folder tree: folders start open, each file shows its status mark,
 * and a changed submodule expands on demand (`get_git_submodule`) into pointer-move and dirty worktree groups.
 */
import { FolderGit2, GitCommitHorizontal, PencilLine } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import type { RpcGitChanges, RpcGitSubmodule } from "../../../../shared/rpc-types";
import { errorDetail } from "../../../lib/error-detail";
import { useT } from "../../../lib/i18n";
import type { TabRpc } from "../../../lib/tab-rpc";
import { type ContextMenuAnchor, type TreeNode, TreeView } from "../../common";
import { ChangeStatus, type ChangeStatusName } from "../PanelChrome";
import { unwrapRpc } from "../panel-hooks";
import { FileIcon } from "../viewers/FileViewer";
import { SubmoduleBadges, shortSha, submoduleKey } from "./submodules";

type ChangedFile = RpcGitChanges["files"][number];
interface Folder {
	folders: Map<string, Folder>;
	files: ChangedFile[];
}
type Expansion = { phase: "loading" } | { phase: "ready"; data: RpcGitSubmodule } | { phase: "error"; message: string };

const groupId = (submodule: string, group: string) => `${submodule}\0${group}`;

export function ChangeTree({
	files,
	selected,
	statusOf,
	onSelect,
	onMenu,
	rpc,
	against,
	refresh = 0,
}: {
	files: readonly ChangedFile[];
	selected: string;
	statusOf: (file: { status: string; oldPath?: string }) => ChangeStatusName;
	onSelect: (path: string) => void;
	onMenu?: (anchor: ContextMenuAnchor, file: ChangedFile) => void;
	rpc?: TabRpc;
	against?: string;
	refresh?: number;
}) {
	const t = useT();
	const [openSubs, setOpenSubs] = useState<ReadonlySet<string>>(() => new Set());
	const [expansions, setExpansions] = useState<ReadonlyMap<string, Expansion>>(() => new Map());
	const listed = JSON.stringify(
		files.filter(file => file.submodule).map(file => [file.path, file.status, file.submodule]),
	);

	// biome-ignore lint/correctness/useExhaustiveDependencies: `listed` and `refresh` are the reread signals.
	useEffect(() => {
		if (!rpc || openSubs.size === 0) return;
		let active = true;
		const present = new Set(files.filter(file => file.submodule).map(file => file.path));
		const setOne = (path: string, entry: Expansion) => setExpansions(previous => new Map(previous).set(path, entry));
		for (const path of openSubs) {
			if (!present.has(path)) continue;
			setExpansions(previous =>
				previous.get(path)?.phase === "ready" ? previous : new Map(previous).set(path, { phase: "loading" }),
			);
			unwrapRpc<RpcGitSubmodule>(
				rpc.command({ type: "get_git_submodule", path, ...(against ? { against } : {}) }),
				t("rpc.failed"),
			).then(
				data => active && setOne(path, { phase: "ready", data }),
				cause => active && setOne(path, { phase: "error", message: errorDetail(cause) }),
			);
		}
		return () => {
			active = false;
		};
	}, [rpc, openSubs, listed, against, refresh, t]);

	const { nodes, folders, groups } = useMemo(() => {
		const root: Folder = { folders: new Map(), files: [] };
		for (const file of files) {
			let folder = root;
			for (const part of file.path.split("/").slice(0, -1)) {
				let next = folder.folders.get(part);
				if (!next) {
					next = { folders: new Map(), files: [] };
					folder.folders.set(part, next);
				}
				folder = next;
			}
			folder.files.push(file);
		}
		const ids: string[] = [];
		const groupIds: string[] = [];
		const note = (id: string, label: string): TreeNode => ({
			id,
			label: <span className="text-sc-xs text-(--sc-text-subtle)">{label}</span>,
		});
		const innerFile = (submodule: string, file: ChangedFile, pointer: boolean): TreeNode => {
			const id = submoduleKey({ submodule, path: file.path, pointer });
			return {
				id,
				label: file.path,
				icon: <FileIcon className="size-(--sc-icon-sm) shrink-0" path={file.path} />,
				trailing: <ChangeStatus status={statusOf(file)} />,
				onClick: () => onSelect(id),
			};
		};
		const submoduleChildren = (file: ChangedFile): TreeNode[] => {
			if (!file.submodule) return [];
			const state = expansions.get(file.path);
			if (!state || state.phase === "loading") return [note(groupId(file.path, "loading"), t("common.loading"))];
			if (state.phase === "error")
				return [note(groupId(file.path, "error"), t("scm.submodule.loadFailed", { error: state.message }))];
			const { data } = state;
			const children: TreeNode[] = [];
			if (!data.initialized)
				children.push(note(groupId(file.path, "uninitialized"), t("scm.submodule.uninitializedDetail")));
			if (data.from !== data.to) {
				const id = groupId(file.path, "pointer");
				groupIds.push(id);
				children.push({
					id,
					label: t("scm.submodule.pointerGroup", { from: shortSha(data.from), to: shortSha(data.to) }),
					icon: <GitCommitHorizontal aria-hidden className="size-(--sc-icon-sm) shrink-0" />,
					children: data.pointerUnavailable
						? [note(groupId(file.path, "unfetched"), t("scm.submodule.unfetched"))]
						: data.pointer.length === 0
							? [note(groupId(file.path, "pointer-empty"), t("scm.submodule.pointerEmpty"))]
							: data.pointer.map(inner => innerFile(file.path, inner, true)),
				});
			}
			if (data.files.length > 0) {
				const id = groupId(file.path, "worktree");
				groupIds.push(id);
				children.push({
					id,
					label: t("scm.submodule.dirtyGroup", { count: data.files.length }),
					icon: <PencilLine aria-hidden className="size-(--sc-icon-sm) shrink-0" />,
					children: data.files.map(inner => innerFile(file.path, inner, false)),
				});
			}
			return children.length > 0 ? children : [note(groupId(file.path, "clean"), t("scm.submodule.nothingInside"))];
		};
		const build = (folder: Folder, prefix: string): TreeNode[] => [
			...[...folder.folders.entries()]
				.sort(([a], [b]) => a.localeCompare(b))
				.map(([name, child]): TreeNode => {
					const id = `${prefix}${name}/`;
					ids.push(id);
					return { id, label: name, children: build(child, id) };
				}),
			...folder.files.map((file): TreeNode => {
				const name = file.path.slice(file.path.lastIndexOf("/") + 1);
				const expandable = Boolean(file.submodule && rpc);
				return {
					id: file.path,
					label:
						expandable && file.submodule ? (
							<span className="flex min-w-0 items-center gap-1.5" data-submodule={file.path}>
								<span className="truncate">{name}</span>
								<SubmoduleBadges mark={file.submodule} />
							</span>
						) : (
							name
						),
					icon: expandable ? (
						<FolderGit2 aria-hidden className="size-(--sc-icon-sm) shrink-0" />
					) : (
						<FileIcon className="size-(--sc-icon-sm) shrink-0" path={file.path} />
					),
					trailing: <ChangeStatus status={statusOf(file)} />,
					onClick: () => onSelect(file.path),
					...(expandable ? { children: submoduleChildren(file) } : {}),
					...(onMenu ? { onMenu: (anchor: ContextMenuAnchor) => onMenu(anchor, file) } : {}),
				};
			}),
		];
		return { nodes: build(root, ""), folders: ids, groups: groupIds };
	}, [files, statusOf, onSelect, onMenu, rpc, expansions, t]);

	const [closed, setClosed] = useState<ReadonlySet<string>>(() => new Set());
	const expanded = useMemo(
		() => new Set([...folders.filter(id => !closed.has(id)), ...openSubs, ...groups.filter(id => !closed.has(id))]),
		[folders, closed, openSubs, groups],
	);
	const submodules = useMemo(() => files.filter(file => file.submodule).map(file => file.path), [files]);
	return (
		<TreeView
			emptyMessage={t("diffPanel.noMatch")}
			expanded={expanded}
			nodes={nodes}
			onExpandedChange={next => {
				setClosed(new Set([...folders, ...groups].filter(id => !next.has(id))));
				setOpenSubs(new Set(submodules.filter(path => next.has(path))));
			}}
			selectedId={selected || null}
		/>
	);
}
