import { RefreshCw, Trash2 } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import type {
	RpcAgentWorktree,
	RpcAgentWorktreeClear,
	RpcAgentWorktreeList,
	RpcResponse,
} from "../../../shared/rpc-types";
import { type InlineFailure, inlineFailure } from "../../lib/error-detail";
import { useT } from "../../lib/i18n";
import { useTabRpc } from "../../lib/tab-rpc";
import { useSessionStore } from "../../stores/session";
import { Button, ErrorDetail } from "../common";
import { HostScoped } from "../remote/HostScope";
import { SettingsRow } from "./SettingsLayout";
import { useBusyAction } from "./shared";

export function AgentWorktreesRows() {
	const t = useT();
	const tabRpc = useTabRpc();
	const sidecarReady = useSessionStore(state => state.status) === "ready";
	const [entries, setEntries] = useState<RpcAgentWorktree[]>();
	const [cleared, setCleared] = useState<RpcAgentWorktreeClear>();
	const [error, setError] = useState<InlineFailure>();
	const { busy, run } = useBusyAction<"list" | "clear">();

	const runRpc = useCallback(
		<T,>(kind: "list" | "clear", call: () => Promise<RpcResponse>, failKey: string, onOk: (data: T) => void) =>
			run(kind, async () => {
				setError(undefined);
				try {
					const response = await call();
					if (response.success) onOk(response.data as T);
					else setError(inlineFailure(response, t(failKey)));
				} catch (cause) {
					setError(inlineFailure(cause, t(failKey)));
				}
			}),
		[run, t],
	);

	const load = useCallback(
		() =>
			runRpc<RpcAgentWorktreeList>(
				"list",
				() => tabRpc.getAgentWorktrees(),
				"settings.agentWorktrees.listFailed",
				list => setEntries(list.entries),
			),
		[runRpc, tabRpc],
	);

	useEffect(() => {
		if (sidecarReady) void load();
	}, [sidecarReady, load]);

	const clear = async () => {
		setCleared(undefined);
		await runRpc<RpcAgentWorktreeClear>(
			"clear",
			() => tabRpc.clearAgentWorktrees(),
			"settings.agentWorktrees.clearFailed",
			setCleared,
		);
		await load();
	};

	const orphaned = entries?.filter(entry => entry.orphanReason !== undefined) ?? [];
	const failures = cleared?.results.filter(result => !result.ok) ?? [];
	return (
		<HostScoped>
			<SettingsRow
				control={
					<div className="flex flex-wrap items-center justify-end gap-2">
						<Button
							aria-label={t("settings.agentWorktrees.refresh")}
							disabled={!sidecarReady || busy !== null}
							icon={<RefreshCw />}
							loading={busy === "list"}
							onClick={() => void load()}
							size="sm"
							variant="ghost"
						/>
						{(orphaned.length > 0 || busy === "clear") && (
							<Button
								disabled={!sidecarReady || busy !== null}
								icon={<Trash2 />}
								loading={busy === "clear"}
								onClick={() => void clear()}
								size="sm"
							>
								{t("settings.agentWorktrees.clear")}
							</Button>
						)}
					</div>
				}
				description={t("settings.agentWorktrees.desc")}
				footer={
					<div className="mt-2 flex flex-col gap-1" data-agent-worktrees>
						{error && (
							<div className="text-sc-md text-(--sc-danger)" role="alert">
								<span className="block">{error.message}</span>
								{error.cause !== undefined && <ErrorDetail error={error.cause} />}
							</div>
						)}
						{cleared && (
							<p className="text-sc-md text-(--sc-text-muted)" role="status">
								{failures.length > 0
									? t("settings.agentWorktrees.clearedSome", {
											removed: cleared.removed,
											failed: cleared.failed,
										})
									: t("settings.agentWorktrees.cleared", { count: cleared.removed })}
							</p>
						)}
						{failures.map(result => (
							<p className="font-mono text-sc-xs break-all text-(--sc-danger)" key={result.path}>
								{result.path}
								{result.error ? ` — ${result.error}` : ""}
							</p>
						))}
						{entries && (
							<p className="text-sc-md text-(--sc-text-muted)">
								{entries.length === 0
									? t("settings.agentWorktrees.none")
									: t("settings.agentWorktrees.summary", {
											total: entries.length,
											orphaned: orphaned.length,
										})}
							</p>
						)}
						{orphaned.length > 0 && (
							<ul className="flex flex-col gap-1">
								{orphaned.map(entry => (
									<li className="flex min-w-0 flex-col text-sc-xs" data-orphan={entry.path} key={entry.path}>
										<span className="min-w-0 font-mono break-all text-(--sc-text)">{entry.path}</span>
										<span className="min-w-0 break-words text-(--sc-text-muted)">{entry.orphanReason}</span>
									</li>
								))}
							</ul>
						)}
					</div>
				}
				id="setting-agent-worktrees"
				label={t("settings.agentWorktrees")}
			/>
		</HostScoped>
	);
}
