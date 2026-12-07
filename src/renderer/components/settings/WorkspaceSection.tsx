/**
 * Settings › Project folders (TUI /dirs /add-dir /remove-dir /move parity):
 * lists the current session's folders with the primary (cwd) badge, adds
 * folders via the native directory picker, removes non-primary folders behind
 * a confirm, and moves the session file's cwd association to a picked folder
 * (move_session → toast + session rehydrate). Loads on mount and whenever the
 * tab or session changes. Mutations are blocked while streaming — the server
 * also refuses with the "busy" code.
 */
import { FolderGit2, FolderPlus, Trash2 } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import type { RpcWorkspaceDirectoriesResult } from "../../../shared/rpc-types";
import { useT } from "../../lib/i18n";
import { useTabRpc } from "../../lib/tab-rpc";
import {
	addWorkspaceDirectory,
	moveSessionTo,
	pickFocusedTabDirectory,
	type RpcWorkspaceDirectory,
	removeWorkspaceDirectory,
} from "../../lib/workspace-dirs";
import { useSessionStore } from "../../stores/session";
import { Badge, Button, ConfirmDialog, IconButton, ListRow } from "../common";
import { SettingsRow, SettingsSection } from "./SettingsLayout";
import { RpcSkeleton, SettingsErrorBanner, useAsyncAction, useConfirm } from "./shared";

export function WorkspaceSection() {
	const tabRpc = useTabRpc();
	const t = useT();
	const busy = useSessionStore(state => state.isStreaming || state.isCompacting);
	const sidecarReady = useSessionStore(state => state.status) === "ready";
	const sessionId = useSessionStore(state => state.sessionId);
	const [directories, setDirectories] = useState<RpcWorkspaceDirectory[]>([]);
	const [loading, setLoading] = useState(false);
	const [error, setError] = useState<string | null>(null);
	const mutation = useAsyncAction();
	const removeConfirm = useConfirm<string>();

	const reload = useCallback(async () => {
		setLoading(true);
		setError(null);
		if (!sidecarReady) {
			setError(t("sidecar.notResponding"));
			setLoading(false);
			return;
		}
		try {
			const response = await tabRpc.getDirectories();
			if (response.success) {
				setDirectories((response.data as RpcWorkspaceDirectoriesResult | undefined)?.directories ?? []);
			} else {
				setError(response.error);
			}
		} catch (cause) {
			setError(cause instanceof Error ? cause.message : String(cause));
		} finally {
			setLoading(false);
		}
	}, [sidecarReady, t, tabRpc.getDirectories]);

	// biome-ignore lint/correctness/useExhaustiveDependencies: a session switch re-scopes the folder list.
	useEffect(() => {
		removeConfirm.cancel();
		void reload();
	}, [reload, removeConfirm.cancel, sessionId]);

	const onAdd = async (): Promise<void> => {
		if (!sidecarReady) return;
		const path = await pickFocusedTabDirectory();
		if (!path) return;
		await mutation.run(async () => {
			const result = await addWorkspaceDirectory(path);
			if (result) setDirectories(result);
		});
	};

	const onRemove = async (path: string): Promise<void> => {
		if (!sidecarReady) return;
		await mutation.run(async () => {
			const result = await removeWorkspaceDirectory(path);
			if (result) setDirectories(result);
		});
	};

	const onMove = async (): Promise<void> => {
		if (!sidecarReady) return;
		const path = await pickFocusedTabDirectory();
		if (!path) return;
		await mutation.run(async () => {
			// move_session returns only the new cwd — refetch for the post-move list.
			if (await moveSessionTo(path)) await reload();
		});
	};

	const blockedReason = !sidecarReady ? t("sidecar.notResponding") : busy ? t("workspaceDirs.busy") : undefined;
	const mutationDisabled = mutation.busy || busy || loading || !sidecarReady;
	const addButton = (
		<Button
			disabled={mutationDisabled}
			icon={<FolderPlus />}
			onClick={() => void onAdd()}
			size="sm"
			disabledReason={blockedReason}
		>
			{t("workspaceDirs.add")}
		</Button>
	);

	const showEmpty = !loading && !error && directories.length === 0;

	return (
		<SettingsSection actions={showEmpty ? undefined : addButton} title={t("workspaceDirs.title")}>
			{error && (
				<SettingsErrorBanner
					className="my-3"
					error={error}
					live
					onRetry={() => void reload()}
					retryDisabled={loading}
					title={t("workspaceDirs.loadFailed")}
				/>
			)}
			{loading && directories.length === 0 ? (
				<RpcSkeleton />
			) : directories.length > 0 ? (
				<div className="py-2">
					{directories.map(directory => (
						<ListRow
							actions={
								directory.primary ? undefined : (
									<IconButton
										disabled={mutation.busy || busy || !sidecarReady}
										icon={<Trash2 />}
										label={t("workspaceDirs.removeFor", { folder: directory.path })}
										onClick={() => removeConfirm.ask(directory.path)}
										size="sm"
									/>
								)
							}
							key={directory.path}
							leading={<FolderGit2 />}
							meta={directory.primary ? <Badge variant="info">{t("workspaceDirs.primary")}</Badge> : undefined}
							title={<span className="font-mono">{directory.path}</span>}
							titleText={directory.path}
						/>
					))}
				</div>
			) : (
				showEmpty && (
					// One row like every other line here, not a centered empty card.
					<SettingsRow
						compactControl
						control={addButton}
						id="settings-workspace-empty"
						label={<span className="text-(--sc-text-muted)">{t("workspaceDirs.empty")}</span>}
					/>
				)
			)}
			{busy && sidecarReady && (
				<p className="pb-2 text-sc-sm text-(--sc-text-muted)" role="status">
					{t("workspaceDirs.busy")}
				</p>
			)}
			<SettingsRow
				compactControl
				control={
					<Button
						disabled={mutationDisabled}
						onClick={() => void onMove()}
						size="sm"
						disabledReason={blockedReason}
					>
						{t("workspaceDirs.moveChoose")}
					</Button>
				}
				label={t("workspaceDirs.moveTitle")}
			/>

			<ConfirmDialog
				busy={mutation.busy}
				confirmLabel={t("workspaceDirs.remove")}
				consequence={t("workspaceDirs.removeWarning")}
				onCancel={removeConfirm.cancel}
				onConfirm={() => removeConfirm.confirm(onRemove)}
				open={removeConfirm.target !== null}
				title={t("workspaceDirs.removeTitle")}
			>
				<span className="font-mono">{removeConfirm.target ?? ""}</span>
			</ConfirmDialog>
		</SettingsSection>
	);
}
