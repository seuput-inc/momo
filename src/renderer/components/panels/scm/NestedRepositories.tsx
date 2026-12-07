/**
 * The Changes panel of a folder that holds several repositories but is none itself: lists discovered
 * nested repositories (`get_nested_repos`), opens per-repo source control, and imports picked repos as projects.
 */
import { FolderGit2, FolderPlus } from "lucide-react";
import { type ReactNode, useState } from "react";
import type { RpcNestedRepos } from "../../../../shared/rpc-types";
import { useFocusedScope } from "../../../lib/focused-scope";
import { useT } from "../../../lib/i18n";
import type { TabRpc } from "../../../lib/tab-rpc";
import { toast, toastError } from "../../../stores/toast";
import { Button, Checkbox, DisclosureButton, EmptyState, InlineNotice, SkeletonRows } from "../../common";
import { joinPath, toggleSetItem, unwrapRpc, useCachedRpc } from "../panel-hooks";
import { PanelRetryNotice } from "../panel-primitives";

export function NestedRepositories({ rpc, section }: { rpc: TabRpc; section: (repo: string) => ReactNode }) {
	const t = useT();
	const { cwd, device } = useFocusedScope();
	const [open, setOpen] = useState<string | null>(null);
	const [picked, setPicked] = useState<Set<string>>(() => new Set());
	const { data: nested, error } = useCachedRpc<RpcNestedRepos>({
		fetcher: () => unwrapRpc<RpcNestedRepos>(rpc.command({ type: "get_nested_repos" }), t("rpc.failed")),
		deps: [rpc],
	});
	if (error) return <PanelRetryNotice className="px-3" detail={error} title={t("scm.nested.loadFailed")} />;
	if (!nested) return <SkeletonRows className="px-3 py-2" label={t("common.loading")} widths={[50, 64, 44]} />;
	if (nested.repos.length === 0)
		return <EmptyState icon={<FolderGit2 />} size="sm" title={t("diffPanel.notRepoTitle")} />;
	const addPicked = async () => {
		try {
			for (const repo of picked)
				await window.omp.sidebarProjects.command({ action: "add", path: joinPath(cwd, repo) }, device);
			toast({ variant: "success", message: t("scm.nested.added", { count: picked.size }) });
			setPicked(new Set());
		} catch (cause) {
			toastError({ title: t("scm.nested.addFailed"), error: cause });
		}
	};
	return (
		<div className="flex min-h-0 flex-1 flex-col" data-nested-repos>
			<div className="flex shrink-0 flex-wrap items-center gap-2 border-b border-(--sc-line) px-3 py-1.5">
				<span className="min-w-0 flex-1 text-sc-xs text-(--sc-text-muted)">
					{t("scm.nested.summary", { count: nested.repos.length })}
				</span>
				<Button
					disabled={picked.size === 0}
					icon={<FolderPlus />}
					onClick={() => void addPicked()}
					size="sm"
					variant="secondary"
				>
					{t("scm.nested.add", { count: picked.size })}
				</Button>
			</div>
			{nested.truncated && (
				<InlineNotice
					className="px-3"
					detail={t("scm.nested.truncatedDetail")}
					title={t("scm.nested.truncated")}
					tone="info"
				/>
			)}
			<div className="flex min-h-0 flex-1 flex-col overflow-y-auto">
				{nested.repos.map(repo => (
					<div
						className={open === repo ? "flex min-h-[24rem] flex-1 flex-col" : "shrink-0"}
						data-nested-repo={repo}
						key={repo}
					>
						<div className="flex items-center gap-2 border-b border-(--sc-line) px-2 py-1">
							<Checkbox
								aria-label={t("scm.nested.pick", { name: repo })}
								checked={picked.has(repo)}
								onChange={() => setPicked(previous => toggleSetItem(previous, repo))}
							/>
							<DisclosureButton
								className="min-w-0 flex-1"
								onToggle={() => setOpen(current => (current === repo ? null : repo))}
								open={open === repo}
							>
								<span className="truncate text-sc-sm">{repo}</span>
							</DisclosureButton>
						</div>
						{open === repo && section(repo)}
					</div>
				))}
			</div>
		</div>
	);
}
