/**
 * Branch and base-ref pickers for the Changes panel: `BranchPicker` switches, creates, merges, renames,
 * deletes or copies branches (opening another worktree's session when held there); `BasePicker` pins
 * the base ref for the "Against base" scope (`git_set_base`) or resets to automatic.
 */
import {
	Copy,
	FolderOpen,
	GitBranch,
	GitCompareArrows,
	GitMerge,
	MoreHorizontal,
	Pencil,
	Plus,
	RotateCcw,
	Trash2,
} from "lucide-react";
import {
	Fragment,
	type KeyboardEvent as ReactKeyboardEvent,
	type ReactNode,
	type RefObject,
	useMemo,
	useRef,
	useState,
} from "react";
import type { RpcCommand, RpcGitBranch, RpcGitCompare } from "../../../../shared/rpc-types";
import { useFocusedScope } from "../../../lib/focused-scope";
import { useT } from "../../../lib/i18n";
import { isImeKeyEvent } from "../../../lib/ime";
import type { TabRpc } from "../../../lib/tab-rpc";
import { useTabsStore } from "../../../stores/tabs";
import { toast, toastError } from "../../../stores/toast";
import {
	Button,
	type ContextMenuItem,
	EmptyState,
	ListRow,
	MenuButton,
	Popover,
	SearchField,
	SectionLabel,
	SkeletonRows,
} from "../../common";
import { PanelRetryNotice, useConfirmDialog } from "../panel-primitives";
import type { NameRequest } from "./NameDialog";
import { useBranchList } from "./use-branch-list";
import type { ScmRunner } from "./use-scm-action";

/** Shows the session working in `folder` on this computer or the tab's device, or opens one there. */
export async function openWorktreeSession(folder: string, device: string | undefined): Promise<void> {
	const tabs = useTabsStore.getState();
	const open = tabs.tabs.find(tab => tab.cwd === folder && (tab.device ?? undefined) === device);
	if (open) await tabs.switchTab(open.id);
	else await tabs.openTab({ cwd: folder, kind: "agent", ...(device ? { device } : {}) });
}

type BranchCmd = Extract<RpcCommand, { type: "git_branch" }>;
const branchCmd = (
	action: BranchCmd["action"],
	name: string,
	extra?: Partial<Pick<BranchCmd, "newName" | "force">>,
): BranchCmd => ({ type: "git_branch", action, name, ...extra });

const SECTIONS = [
	{ remote: false, key: "scm.branch.local", pad: "pt-1" },
	{ remote: true, key: "scm.branch.remote", pad: "pt-2" },
] as const;

function useBranchPopover(rpc: TabRpc, excludeCurrent = false) {
	const anchorRef = useRef<HTMLButtonElement>(null);
	const [open, setOpen] = useState(false);
	const [query, setQuery] = useState("");
	const { list, error } = useBranchList(rpc, open);
	const trimmed = query.trim();
	const needle = trimmed.toLocaleLowerCase();
	const shown = useMemo(
		() =>
			(list ?? []).filter(
				item => (!excludeCurrent || !item.current) && item.name.toLocaleLowerCase().includes(needle),
			),
		[list, needle, excludeCurrent],
	);
	const close = () => {
		setOpen(false);
		setQuery("");
	};
	return { anchorRef, open, toggle: () => setOpen(v => !v), close, query, setQuery, trimmed, list, error, shown };
}

interface BranchPickerShellProps {
	state: ReturnType<typeof useBranchPopover>;
	trigger: {
		icon: ReactNode;
		label: string;
		title: string;
		ariaLabel?: string;
		disabled?: boolean;
		dataBase?: boolean;
	};
	ariaLabel: string;
	filterLabel: string;
	skeletonWidths: readonly number[];
	fieldRef?: RefObject<HTMLInputElement | null>;
	listRef?: RefObject<HTMLDivElement | null>;
	onKeyDown?: (event: ReactKeyboardEvent<HTMLInputElement>) => void;
	header?: ReactNode;
	empty?: ReactNode;
	renderRow: (item: RpcGitBranch) => ReactNode;
}

function BranchListPopover(p: BranchPickerShellProps) {
	const t = useT();
	const { state, trigger } = p;
	return (
		<>
			<Button
				aria-expanded={state.open}
				aria-haspopup="dialog"
				aria-label={trigger.ariaLabel}
				className="min-w-0 max-w-[16rem]"
				data-base-picker={trigger.dataBase || undefined}
				disabled={trigger.disabled}
				icon={trigger.icon}
				onClick={state.toggle}
				ref={state.anchorRef}
				size="sm"
				title={trigger.title}
				variant="ghost"
			>
				<span className="truncate">{trigger.label}</span>
			</Button>
			<Popover anchorRef={state.anchorRef} ariaLabel={p.ariaLabel} onClose={state.close} open={state.open}>
				<div className="flex w-[min(22rem,calc(100vw-2rem))] flex-col gap-2 p-2">
					<SearchField
						autoFocus
						controlSize="sm"
						label={p.filterLabel}
						onKeyDown={p.onKeyDown}
						onValueChange={state.setQuery}
						placeholder={p.filterLabel}
						ref={p.fieldRef}
						value={state.query}
					/>
					<div className="max-h-[min(24rem,60dvh)] overflow-y-auto" ref={p.listRef}>
						{p.header}
						{state.error ? (
							<PanelRetryNotice detail={state.error} title={t("scm.branch.loadFailed")} />
						) : state.list === null ? (
							<SkeletonRows className="py-1" label={t("common.loading")} widths={p.skeletonWidths} />
						) : (
							<>
								{SECTIONS.map(({ remote, key, pad }) => {
									const group = state.shown.filter(item => item.remote === remote);
									return group.length > 0 ? (
										<Fragment key={key}>
											<SectionLabel as="h4" className={`px-2 ${pad} pb-0.5`}>
												{t(key)}
											</SectionLabel>
											{group.map(p.renderRow)}
										</Fragment>
									) : null;
								})}
								{p.empty}
							</>
						)}
					</div>
				</div>
			</Popover>
		</>
	);
}

export function BranchPicker({
	rpc,
	branch,
	disabled,
	runner,
	requestName,
}: {
	rpc: TabRpc;
	branch: string | null;
	disabled?: boolean;
	runner: ScmRunner;
	requestName: (request: NameRequest) => void;
}) {
	const t = useT();
	const { device } = useFocusedScope();
	const state = useBranchPopover(rpc);
	const { confirm, dialog } = useConfirmDialog();
	const listRef = useRef<HTMLDivElement>(null);
	const fieldRef = useRef<HTMLInputElement>(null);

	const canCreate = Boolean(state.trimmed) && !(state.list ?? []).some(b => !b.remote && b.name === state.trimmed);
	const act = (key: string, command: RpcCommand, failure: string, success?: string) => {
		state.close();
		void runner.run(key, command, { failure, success });
	};
	const createBranch = () => act("create", branchCmd("create", state.trimmed), t("scm.branch.createFailed"));

	const askDelete = (name: string, force: boolean) =>
		confirm({
			title: t("scm.branch.deleteTitle", { name }),
			confirmLabel: t(force ? "scm.branch.forceDelete" : "scm.branch.delete"),
			consequence: t(force ? "scm.branch.forceDeleteBody" : "scm.branch.deleteBody", { name }),
			onConfirm: () =>
				void runner
					.run("delete", branchCmd("delete", name, { force }), { failure: t("scm.branch.deleteFailed") })
					.then(result => {
						if (result === undefined && !force) askDelete(name, true);
					}),
		});

	const rows = () =>
		Array.from(listRef.current?.querySelectorAll<HTMLButtonElement>("button[data-branch-row]") ?? []).filter(
			row => !row.disabled,
		);
	const moveBetweenRows = (event: ReactKeyboardEvent<HTMLButtonElement>) => {
		if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
		const all = rows();
		const index = all.indexOf(event.currentTarget);
		if (index < 0) return;
		event.preventDefault();
		const next = index + (event.key === "ArrowDown" ? 1 : -1);
		if (next < 0) fieldRef.current?.focus();
		else all[Math.min(next, all.length - 1)]?.focus();
	};

	const renderRow = (item: RpcGitBranch) => {
		const held = item.worktree !== null;
		const localOther = !item.remote && !item.current;
		const items: ContextMenuItem[] = [];
		if (held && item.worktree)
			items.push({
				id: "open",
				label: t("scm.branch.openWorktree"),
				icon: FolderOpen,
				onSelect: () => {
					state.close();
					openWorktreeSession(item.worktree ?? "", device).catch(err =>
						toastError({ title: t("scm.branch.openWorktreeFailed"), error: err }),
					);
				},
			});
		if (localOther)
			items.push(
				{
					id: "merge",
					label: t("scm.branch.merge", { name: item.name, into: branch ?? "HEAD" }),
					icon: GitMerge,
					disabled: !branch,
					onSelect: () =>
						act(
							"merge",
							branchCmd("merge", item.name),
							t("scm.branch.mergeFailed"),
							t("scm.branch.merged", { name: item.name }),
						),
				},
				{
					id: "rename",
					label: t("scm.branch.rename"),
					icon: Pencil,
					onSelect: () => {
						state.close();
						requestName({
							title: t("scm.branch.renameTitle", { name: item.name }),
							label: t("scm.branch.nameLabel"),
							submitLabel: t("scm.branch.rename"),
							initial: item.name,
							onSubmit: newName =>
								void runner.run("rename", branchCmd("rename", item.name, { newName }), {
									failure: t("scm.branch.renameFailed"),
								}),
						});
					},
				},
			);
		items.push({
			id: "copy",
			label: t("scm.branch.copyName"),
			icon: Copy,
			onSelect: () => {
				state.close();
				navigator.clipboard.writeText(item.name).then(
					() => toast({ variant: "success", message: t("scm.branch.copied", { name: item.name }) }),
					err => toastError({ title: t("scm.branch.copyFailed"), error: err }),
				);
			},
		});
		if (localOther)
			items.push({
				id: "delete",
				label: t("scm.branch.delete"),
				icon: Trash2,
				danger: true,
				disabled: held,
				separatorBefore: true,
				onSelect: () => {
					state.close();
					askDelete(item.name, false);
				},
			});
		return (
			<div className="flex items-center gap-1" key={`${item.remote ? "r" : "l"}:${item.name}`}>
				<ListRow
					buttonProps={{ "data-branch-row": true, onKeyDown: moveBetweenRows }}
					className="min-w-0 flex-1"
					description={held ? t("scm.branch.heldBy", { path: item.worktree ?? "" }) : undefined}
					disabled={item.current || held}
					leading={<GitBranch aria-hidden className="size-(--sc-icon-sm)" />}
					meta={item.current ? t("scm.branch.current") : undefined}
					onClick={() => act("switch", branchCmd("switch", item.name), t("scm.branch.switchFailed"))}
					selected={item.current}
					size="sm"
					title={item.name}
					titleText={item.name}
				/>
				<MenuButton
					align="end"
					icon={<MoreHorizontal />}
					items={items}
					label={t("scm.branch.actions", { name: item.name })}
					size="sm"
				/>
			</div>
		);
	};

	const title = branch ? t("scm.branch.switchTitle", { name: branch }) : t("scm.branch.detached");
	return (
		<>
			<BranchListPopover
				ariaLabel={t("scm.branch.pickerLabel")}
				empty={state.shown.length === 0 && !state.trimmed && <EmptyState size="sm" title={t("scm.branch.none")} />}
				fieldRef={fieldRef}
				filterLabel={t("scm.branch.filter")}
				header={
					canCreate && (
						<ListRow
							leading={<Plus aria-hidden className="size-(--sc-icon-sm)" />}
							onClick={createBranch}
							size="sm"
							title={t("scm.branch.create", { name: state.trimmed })}
						/>
					)
				}
				listRef={listRef}
				onKeyDown={event => {
					if (isImeKeyEvent(event)) return;
					const first = rows()[0];
					if ((event.key === "ArrowDown" || event.key === "Enter") && first) {
						event.preventDefault();
						first.focus();
						return;
					}
					if (event.key === "Enter" && canCreate) {
						event.preventDefault();
						createBranch();
					}
				}}
				renderRow={renderRow}
				skeletonWidths={[60, 44, 70, 52]}
				state={state}
				trigger={{
					icon: <GitBranch />,
					label: branch ?? t("scm.branch.detached"),
					title,
					ariaLabel: title,
					disabled,
				}}
			/>
			{dialog}
		</>
	);
}

export function BasePicker({
	rpc,
	compare,
	disabled,
	runner,
}: {
	rpc: TabRpc;
	compare: Pick<RpcGitCompare, "baseRef" | "source" | "pinned"> | null;
	disabled?: boolean;
	runner: ScmRunner;
}) {
	const t = useT();
	const state = useBranchPopover(rpc, true);
	const pick = (base: string | null) => {
		state.close();
		void runner.run("base", { type: "git_set_base", base }, { failure: t("scm.base.setFailed") });
	};
	return (
		<BranchListPopover
			ariaLabel={t("scm.base.pickerLabel")}
			filterLabel={t("scm.base.filter")}
			header={
				<ListRow
					description={t("scm.base.automaticHint")}
					leading={<RotateCcw aria-hidden className="size-(--sc-icon-sm)" />}
					onClick={() => pick(null)}
					selected={compare !== null && compare.pinned === undefined}
					size="sm"
					title={t("scm.base.automatic")}
				/>
			}
			renderRow={item => (
				<ListRow
					key={`${item.remote ? "r" : "l"}:${item.name}`}
					meta={compare?.pinned === item.name ? t("scm.base.pinned") : undefined}
					onClick={() => pick(item.name)}
					selected={compare?.baseRef === item.name}
					size="sm"
					title={item.name}
					titleText={item.name}
				/>
			)}
			skeletonWidths={[60, 44, 70]}
			state={state}
			trigger={{
				icon: <GitCompareArrows />,
				label: compare ? compare.baseRef : t("scm.base.none"),
				title: compare
					? t("scm.base.title", { base: compare.baseRef, why: t(`scm.base.source.${compare.source}`) })
					: t("scm.base.none"),
				disabled,
				dataBase: true,
			}}
		/>
	);
}
