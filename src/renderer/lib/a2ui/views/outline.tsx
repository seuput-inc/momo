/**
 * Momo's dense report components (a2ui-catalog.json): Accordion, KeyValue, Steps and FileTree. They draw no frame of
 * their own, so several of them read as one report instead of boxes in boxes.
 */

import { Check, CircleDashed, CircleDot, File, Folder, FolderOpen, type LucideIcon, Minus, X } from "lucide-react";
import { useMemo, useState } from "react";
import { Badge, Collapse, DisclosureButton, type TreeNode, TreeView } from "../../../components/common";
import { ChangeStatus, type ChangeStatusName } from "../../../components/panels/PanelChrome";
import { cx } from "../../format";
import { useT } from "../../i18n";
import { PREVIEW_SCROLL_CODE } from "../../preview";
import { BADGE_TEXT, BADGE_VARIANT, tone } from "./display";
import { NodeView } from "./NodeView";
import { isNode, readText, type ViewProps } from "./props";

/** The object entries of a literal array prop, at most the schema's own limit (a replayed call may hold anything). */
function entries(raw: unknown, max: number): Record<string, unknown>[] {
	return (Array.isArray(raw) ? raw : []).slice(0, max).filter(item => typeof item === "object" && item !== null);
}

function Section({ item }: { item: Record<string, unknown> }) {
	const [open, setOpen] = useState(item.open === true);
	const badge = readText(item.badge);
	return (
		<div className="min-w-0 border-b border-(--sc-line) last:border-b-0">
			<DisclosureButton
				className="min-h-(--sc-control-sm) rounded-(--sc-radius-sm) py-0.5 text-sc-sm font-medium text-(--sc-text) hover:bg-(--sc-hover)"
				data-a2ui-action=""
				onToggle={() => setOpen(!open)}
				open={open}
			>
				<span className="min-w-0 flex-1 wrap-anywhere">{readText(item.title)}</span>
				{badge && (
					<Badge className={BADGE_TEXT} size="xs" truncate variant={BADGE_VARIANT[tone(item.tone, "neutral")]}>
						{badge}
					</Badge>
				)}
			</DisclosureButton>
			<Collapse open={open}>
				<div className="min-w-0 pt-0.5 pb-2 pl-[calc(var(--sc-icon-sm)+var(--sc-space-2))]">
					{isNode(item.child) ? <NodeView node={item.child} /> : null}
				</div>
			</Collapse>
		</div>
	);
}

export function AccordionView({ props }: ViewProps) {
	return (
		<div className="min-w-0" data-a2ui-accordion="">
			{entries(props.items, 20).map((item, index) => (
				<Section item={item} key={index} />
			))}
		</div>
	);
}

export function KeyValueView({ props }: ViewProps) {
	const items = entries(props.items, 60);
	return (
		<div className="@container min-w-0">
			<dl
				className={cx(
					"m-0 grid min-w-0 grid-cols-[fit-content(45%)_minmax(0,1fr)] items-baseline gap-x-3 gap-y-0.5 text-sc-sm",
					// A long list takes a second pair of columns where the reply is wide.
					items.length > 5 && "@lg:grid-cols-[fit-content(22%)_minmax(0,1fr)_fit-content(22%)_minmax(0,1fr)]",
				)}
				data-a2ui-keyvalue=""
			>
				{items.map((item, index) => {
					const value = readText(item.value);
					return (
						<div className="contents" key={index}>
							<dt className="m-0 font-normal wrap-anywhere text-(--sc-text-muted)">{readText(item.label)}</dt>
							<dd className="m-0 min-w-0 wrap-anywhere tabular-nums text-(--sc-text)">
								{typeof item.tone === "string" ? (
									<Badge
										className={BADGE_TEXT}
										size="xs"
										truncate
										variant={BADGE_VARIANT[tone(item.tone, "neutral")]}
									>
										{value}
									</Badge>
								) : item.code === true ? (
									<code className="font-mono text-sc-xs">{value}</code>
								) : (
									value
								)}
							</dd>
						</div>
					);
				})}
			</dl>
		</div>
	);
}

type StepStatus = "done" | "active" | "pending" | "error" | "skipped";

const STEP: Record<StepStatus, { Icon: LucideIcon; color: string }> = {
	done: { Icon: Check, color: "text-(--sc-success)" },
	active: { Icon: CircleDot, color: "text-(--sc-accent)" },
	pending: { Icon: CircleDashed, color: "text-(--sc-text-muted)" },
	error: { Icon: X, color: "text-(--sc-danger)" },
	skipped: { Icon: Minus, color: "text-(--sc-text-muted)" },
};

export function StepsView({ props }: ViewProps) {
	const t = useT();
	const items = entries(props.items, 50);
	return (
		<ol className="m-0 min-w-0 list-none p-0" data-a2ui-steps="">
			{items.map((item, index) => {
				const status: StepStatus =
					typeof item.status === "string" && Object.hasOwn(STEP, item.status)
						? (item.status as StepStatus)
						: "pending";
				const { Icon, color } = STEP[status];
				const detail = readText(item.detail);
				const time = readText(item.time);
				const quiet = status === "pending" || status === "skipped";
				return (
					<li
						aria-current={status === "active" ? "step" : undefined}
						className="m-0 flex min-w-0 gap-2 text-sc-sm"
						data-a2ui-step={status}
						key={index}
					>
						<span className="flex shrink-0 flex-col items-center">
							<span className="flex h-(--sc-icon-lg) items-center">
								<Icon aria-hidden className={cx("size-(--sc-icon-sm)", color)} />
							</span>
							{index < items.length - 1 && (
								<span aria-hidden className="-my-0.5 w-px flex-1 bg-(--sc-line-strong)" />
							)}
						</span>
						<span className="min-w-0 flex-1 pb-1.5">
							<span className="flex min-w-0 items-baseline gap-2">
								<span
									className={cx(
										"min-w-0 flex-1 wrap-anywhere",
										quiet ? "text-(--sc-text-muted)" : "text-(--sc-text)",
										status === "active" && "font-medium",
										status === "skipped" && "line-through",
									)}
								>
									{readText(item.title)}
									<span className="sr-only"> · {t(`a2ui.steps.${status}`)}</span>
								</span>
								{time && (
									<span className="shrink-0 text-sc-xs tabular-nums text-(--sc-text-muted)">{time}</span>
								)}
							</span>
							{detail && (
								<span
									className={cx(
										"block text-sc-xs wrap-anywhere whitespace-pre-line",
										status === "error" ? "text-(--sc-danger)" : "text-(--sc-text-muted)",
									)}
								>
									{detail}
								</span>
							)}
						</span>
					</li>
				);
			})}
		</ol>
	);
}

const CHANGES = new Set<string>(["added", "modified", "deleted", "renamed", "conflicted"] satisfies ChangeStatusName[]);

interface TreeFile {
	path: string;
	status?: ChangeStatusName;
	note: string;
}
interface TreeFolder {
	folders: Map<string, TreeFolder>;
	files: { name: string; file: TreeFile }[];
}

/** Folders by path; a folder that holds only one folder shares its row (`src/renderer/lib`), so depth costs no rows. */
export function fileTree(files: readonly TreeFile[]): TreeFolder {
	const root: TreeFolder = { folders: new Map(), files: [] };
	for (const file of files) {
		const parts = file.path.split("/").filter(part => part && part !== ".");
		const name = parts.pop();
		if (!name) continue;
		let folder = root;
		for (const part of parts) {
			let next = folder.folders.get(part);
			if (!next) {
				next = { folders: new Map(), files: [] };
				folder.folders.set(part, next);
			}
			folder = next;
		}
		folder.files.push({ name, file });
	}
	const joined = (folder: TreeFolder): TreeFolder => ({
		files: folder.files,
		folders: new Map(
			[...folder.folders].map(([name, child]) => {
				let label = name;
				let inner = child;
				while (inner.files.length === 0 && inner.folders.size === 1) {
					const [[next, only]] = inner.folders;
					label += `/${next}`;
					inner = only;
				}
				return [label, joined(inner)];
			}),
		),
	});
	return joined(root);
}

export function FileTreeView({ props }: ViewProps) {
	const files: TreeFile[] = entries(props.files, 300).flatMap(file =>
		typeof file.path === "string"
			? [
					{
						path: file.path.replaceAll("\\", "/"),
						status:
							typeof file.status === "string" && CHANGES.has(file.status)
								? (file.status as ChangeStatusName)
								: undefined,
						note: readText(file.note),
					},
				]
			: [],
	);
	const key = JSON.stringify(files);
	// biome-ignore lint/correctness/useExhaustiveDependencies: keyed by the files' content; the props object is new on every update.
	const root = useMemo(() => fileTree(files), [key]);
	// The folders the person turned from how the tree starts: a file that arrives later leaves them as they are.
	const [turned, setTurned] = useState<ReadonlySet<string>>(() => new Set());
	const folded = props.collapsed === true;
	const expanded = new Set<string>();
	const icon = "size-(--sc-icon-sm)";
	const nodesOf = (folder: TreeFolder, parent: string): TreeNode[] => [
		...[...folder.folders].map(([label, child]): TreeNode => {
			const id = `${parent}${label}/`;
			const open = turned.has(id) === folded;
			if (open) expanded.add(id);
			return {
				id,
				label,
				icon: open ? <FolderOpen className={icon} /> : <Folder className={icon} />,
				children: nodesOf(child, id),
			};
		}),
		...folder.files.map(
			({ name, file }, index): TreeNode => ({
				id: `${parent}${name}\0${index}`,
				label: name,
				icon: <File className={icon} />,
				trailing: (
					<>
						{file.note && (
							<span className="max-w-[45%] shrink-0 truncate text-sc-xs tabular-nums text-(--sc-text-muted)">
								{file.note}
							</span>
						)}
						{file.status && <ChangeStatus status={file.status} />}
					</>
				),
			}),
		),
	];
	const nodes = nodesOf(root, "");
	return (
		<div className={cx("min-w-0", PREVIEW_SCROLL_CODE)} data-a2ui-filetree="">
			<TreeView
				className="py-0!"
				expanded={expanded}
				nodes={nodes}
				onExpandedChange={next => {
					const changed = [...new Set([...next, ...expanded])].filter(id => next.has(id) !== expanded.has(id));
					setTurned(current => {
						const out = new Set(current);
						for (const id of changed) if (!out.delete(id)) out.add(id);
						return out;
					});
				}}
			/>
		</div>
	);
}
