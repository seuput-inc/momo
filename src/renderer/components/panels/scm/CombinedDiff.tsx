/**
 * Every changed file's diff in one scroll: a section per file with its name, counts and a fold,
 * diffs read a few at a time, review notes on their lines, pictures side by side, and a file's own view one click away.
 */
import { useEffect, useState } from "react";
import type { RpcGitChanges, RpcGitDiff } from "../../../../shared/rpc-types";
import { cx } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import type { TabRpc } from "../../../lib/tab-rpc";
import { Collapse, DisclosureButton, LinkButton } from "../../common";
import { ChangeCounts } from "../PanelChrome";
import { causeMessage, toggleSetItem, unwrapRpc } from "../panel-hooks";
import { viewerKind } from "../viewers/file-kind";
import { DiffBody } from "./DiffLines";
import { STICKY_PANEL_BAR } from "./scm-ui";

/** Files whose diffs the view reads; a larger change lists the rest by name. */
const COMBINED_MAX = 60;
/** Diffs read at once. */
const READS_AT_ONCE = 4;

type ChangedFile = RpcGitChanges["files"][number];

export function CombinedDiff({
	rpc,
	files,
	root,
	against,
	notesOwner,
	scroller,
	onOpen,
	refresh,
}: {
	rpc: TabRpc;
	files: readonly ChangedFile[];
	root: string;
	against?: string;
	notesOwner: string | null;
	scroller: HTMLElement | null;
	onOpen: (path: string) => void;
	refresh: number;
}) {
	const t = useT();
	const shown = files.slice(0, COMBINED_MAX);
	// Scope only the results. Folding follows the path, but even the first frame of a new range needs fresh diffs.
	const scope = JSON.stringify([root, against]);
	const [diffs, setDiffs] = useState(() => new Map<string, RpcGitDiff | string>());
	const [folded, setFolded] = useState<Set<string>>(() => new Set());
	const paths = shown.map(file => file.path).join("\0");
	// biome-ignore lint/correctness/useExhaustiveDependencies: `paths` names the files; `refresh` asks again.
	useEffect(() => {
		let active = true;
		const queue = paths ? paths.split("\0") : [];
		// Keep visible diffs through a refresh, but release text and errors that left the first page.
		const visible = new Set(queue.map(path => scope + path));
		setDiffs(previous => {
			let kept: typeof previous | undefined;
			for (const key of previous.keys()) {
				if (visible.has(key)) continue;
				kept ??= new Map(previous);
				kept.delete(key);
			}
			return kept ?? previous;
		});
		const next = async () => {
			const path = queue.shift();
			if (path === undefined || !active) return;
			const answer = await unwrapRpc<RpcGitDiff>(rpc.getGitDiff(path, against), t("rpc.failed")).catch(causeMessage);
			if (active) setDiffs(previous => new Map(previous).set(scope + path, answer));
			await next();
		};
		void Promise.all(Array.from({ length: READS_AT_ONCE }, next));
		return () => {
			active = false;
		};
	}, [rpc, paths, scope, against, refresh]);
	return (
		<div className="flex flex-col pb-3" data-combined-diff>
			{shown.map(file => {
				const open = !folded.has(file.path);
				const entry = diffs.get(scope + file.path);
				const diff = typeof entry === "object" ? entry : null;
				const error = typeof entry === "string" ? entry : null;
				return (
					<section className="border-b border-(--sc-line)" data-combined-file={file.path} key={file.path}>
						<div
							className={cx(
								STICKY_PANEL_BAR,
								"flex min-h-(--sc-control-md) items-center gap-1.5 border-b border-(--sc-line) px-2 py-1",
							)}
						>
							<DisclosureButton
								className="min-w-0 flex-1"
								onToggle={() => setFolded(previous => toggleSetItem(previous, file.path))}
								open={open}
							>
								<span className="truncate text-sc-sm" title={file.path}>
									{file.path}
								</span>
							</DisclosureButton>
							<ChangeCounts added={file.added} removed={file.removed} />
							<LinkButton onClick={() => onOpen(file.path)} tone="muted">
								{t("scm.combined.openFile")}
							</LinkButton>
						</div>
						<Collapse open={open}>
							<DiffBody
								diff={diff}
								error={error}
								image={
									viewerKind(file.path) === "image"
										? { against, oldPath: file.oldPath, path: file.path, root, rpc }
										: undefined
								}
								inFlow
								notes={notesOwner ? { owner: notesOwner } : undefined}
								path={file.path}
								scroller={scroller}
							/>
						</Collapse>
					</section>
				);
			})}
			{files.length > COMBINED_MAX && (
				<p className="px-3 py-2 text-sc-xs text-(--sc-text-muted)">
					{t("scm.combined.more", { count: files.length - COMBINED_MAX })}
				</p>
			)}
		</div>
	);
}
