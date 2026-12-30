import { FolderOpen, Inbox, RefreshCw, Trash2 } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { formatBytes } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { Button, ConfirmDialog, EmptyState, IconButton, InlineNotice, Modal, SkeletonRows } from "../common";
import { FolderList } from "./FolderList";

const groups = ["complete", "incomplete", "pending"] as const;

/** Presentation only. Actions close over a single receipt on this computer, never the active tab. */
export interface ReceivedRow {
	id: string;
	label: string;
	group: (typeof groups)[number];
	disk: number;
	detail?: string;
	reveal?: () => void;
	remove: () => Promise<void>;
}

const rowName = (row: ReceivedRow) => row.label;

export function ReceivedFiles({ load, close }: { load: () => Promise<ReceivedRow[]>; close: () => void }) {
	const t = useT();
	const [rows, setRows] = useState<ReceivedRow[]>();
	const [chosen, choose] = useState<ReceivedRow>();
	const [busy, setBusy] = useState(false);
	const [failed, setFailed] = useState(false);
	const [retry, setRetry] = useState<string>();
	const request = useRef(0);
	const refresh = useCallback(async () => {
		const id = ++request.current;
		setBusy(true);
		setFailed(false);
		try {
			const fresh = await load();
			if (request.current === id) setRows(fresh);
		} catch {
			if (request.current === id) setFailed(true);
		} finally {
			if (request.current === id) setBusy(false);
		}
	}, [load]);
	useEffect(() => {
		void refresh();
		return () => {
			request.current++;
		};
	}, [refresh]);
	const remove = async (row: ReceivedRow) => {
		setBusy(true);
		setRetry(undefined);
		try {
			await row.remove();
			setRows(previous => previous?.filter(item => item.id !== row.id));
		} catch {
			setRetry(row.id);
		}
		choose(undefined);
		await refresh();
	};
	if (chosen)
		return (
			<ConfirmDialog
				open
				busy={busy}
				onCancel={busy ? null : () => choose(undefined)}
				onConfirm={() => void remove(chosen)}
				title={t("folders.cleanupTitle")}
				consequence={t("folders.consequence")}
			>
				<p className="wrap-anywhere font-medium text-(--sc-text)">
					<bdi>{chosen.label}</bdi> · {formatBytes(chosen.disk)}
				</p>
			</ConfirmDialog>
		);
	return (
		<Modal
			open
			onClose={close}
			title={t("folders.inbox")}
			size="md"
			footer={
				<>
					<Button variant="ghost" icon={<RefreshCw aria-hidden />} disabled={busy} onClick={() => void refresh()}>
						{t("common.refresh")}
					</Button>
					<Button onClick={close}>{t("common.close")}</Button>
				</>
			}
		>
			<div className="space-y-3" data-received-files="">
				{failed && <InlineNotice live title={t("folders.loadFailed")} tone="danger" />}
				{retry && <InlineNotice live title={t("folders.cleanupFailed")} tone="danger" />}
				{!rows && busy && <SkeletonRows label={t("common.loading")} widths={[68, 54, 73]} />}
				{rows && (
					<>
						<dl className="grid grid-cols-3 gap-2 border-b border-(--sc-line) pb-3">
							{groups.map(group => (
								<div key={group}>
									<dt className="text-sc-xs text-(--sc-text-muted)">{t(`folders.${group}`)}</dt>
									<dd className="font-medium text-sc-lg tabular-nums">
										{formatBytes(rows.reduce((sum, row) => sum + (row.group === group ? row.disk : 0), 0))}
									</dd>
								</div>
							))}
						</dl>
						{rows.length === 0 ? (
							<EmptyState size="sm" title={t("folders.empty")} icon={<Inbox />} />
						) : (
							<FolderList
								rows={rows}
								name={rowName}
								render={row => {
									const again = row.group === "pending" || retry === row.id;
									return (
										<li key={row.id} className="flex items-center gap-2 py-2">
											<div className="min-w-0 flex-1">
												<div className="wrap-anywhere">
													<bdi>{row.label}</bdi>
												</div>
												<div className="text-(--sc-text-muted) text-sc-xs">
													{[t(`folders.${row.group}`), formatBytes(row.disk), row.detail]
														.filter(Boolean)
														.join(" · ")}
												</div>
											</div>
											{row.reveal && (
												<IconButton
													label={t("folders.show", { name: row.label })}
													icon={<FolderOpen />}
													onClick={row.reveal}
												/>
											)}
											{again ? (
												<Button
													disabled={busy || failed}
													size="sm"
													variant="danger-soft"
													onClick={() => choose(row)}
												>
													{t("folders.retryCleanup")}
												</Button>
											) : (
												<IconButton
													disabled={busy || failed}
													label={t("folders.remove", { name: row.label })}
													icon={<Trash2 />}
													onClick={() => choose(row)}
												/>
											)}
										</li>
									);
								}}
							/>
						)}
					</>
				)}
			</div>
		</Modal>
	);
}
