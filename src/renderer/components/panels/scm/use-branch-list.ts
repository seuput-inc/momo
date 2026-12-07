/**
 * The checkout's branches (`git_branches`), read while a picker is open: the list seen last time paints at once and the
 * read replaces it in place. Shared by the branch picker, base picker, and commit history.
 */
import type { RpcGitBranch } from "../../../../shared/rpc-types";
import { useFocusedScope } from "../../../lib/focused-scope";
import { useT } from "../../../lib/i18n";
import type { TabRpc } from "../../../lib/tab-rpc";
import { unwrapRpc, useCachedRpc } from "../panel-hooks";

export function useBranchList(rpc: TabRpc, open: boolean): { list: RpcGitBranch[] | null; error: string | null } {
	const t = useT();
	const { device, cwd } = useFocusedScope();
	const { data: list, error } = useCachedRpc<RpcGitBranch[]>({
		enabled: open,
		device,
		cacheKey: `scm:branches:${cwd}`,
		fetcher: () => unwrapRpc<RpcGitBranch[]>(rpc.command({ type: "git_branches" }), t("rpc.failed")),
		deps: [rpc],
	});
	return { list, error };
}
