/**
 * An item's results from its worker on a paired computer (its own chunk; `BotItemPage` loads it lazily, so the item
 * page's first paint does not wait for it and the first screen carries none of it). Shows nothing for an item whose
 * worker runs here and that has no artifact.
 *
 * - The worker's computer and generation (`DeviceChip`), and a field to fetch a file of its worktree by path. The
 *   core checks the path on that computer, the dispatch, size and SHA-256 here, and keeps nothing it refused.
 * - Each artifact: its path, size, the computer and generation it came from, its SHA-256 (`ArtifactHashBadge`), whether
 *   that run still holds the item, a text preview, and Revoke: from then on every paired computer's read is refused.
 */
import { FileText } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import type { ItemArtifact, ItemArtifactsAnswer } from "../../../../shared/bots";
import type { ListedItem } from "../../../../shared/items-v2";
import { type InlineFailure, inlineFailure } from "../../../lib/error-detail";
import { formatBytes } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { isImeKeyEvent } from "../../../lib/ime";
import { Badge, Button, Card, ConfirmDialog, InlineNotice, Input, SectionLabel } from "../../common";
import { ArtifactHashBadge } from "../../remote/ArtifactHashBadge";
import { DeviceChip } from "../../remote/DeviceChip";

type Listing = ItemArtifactsAnswer<{ action: "artifacts"; id: string }>;
type Preview = ItemArtifactsAnswer<{ action: "artifactPreview"; artifact: string }>;

export default function ItemArtifacts({ item }: { item: ListedItem }) {
	const t = useT();
	const [listing, setListing] = useState<Listing | null>(null);
	const [path, setPath] = useState("");
	const [busy, setBusy] = useState<string | null>(null);
	const [failure, setFailure] = useState<InlineFailure | null>(null);
	const [preview, setPreview] = useState<Preview | null>(null);
	const [revoking, setRevoking] = useState<ItemArtifact | null>(null);
	const failed = useCallback(
		(error: unknown) => setFailure(inlineFailure(error, t("bots.items.artifacts.failed"))),
		[t],
	);
	const load = useCallback(
		() => window.omp.bots.artifacts({ action: "artifacts", id: item.id }).then(setListing, failed),
		[item.id, failed],
	);
	useEffect(() => {
		void load();
	}, [load]);
	const run = async (key: string, action: () => Promise<unknown>) => {
		setBusy(key);
		setFailure(null);
		try {
			await action();
			await load();
		} catch (error) {
			failed(error);
		} finally {
			setBusy(null);
		}
	};
	const fetchFile = () => {
		const wanted = path.trim();
		if (!wanted || busy) return;
		void run("fetch", async () => {
			await window.omp.bots.artifacts({ action: "artifactRecall", id: item.id, path: wanted });
			setPath("");
		});
	};
	const togglePreview = (artifact: ItemArtifact) => {
		if (preview?.artifact.id === artifact.id) return setPreview(null);
		void run(artifact.id, async () =>
			setPreview(await window.omp.bots.artifacts({ action: "artifactPreview", artifact: artifact.id })),
		);
	};
	if (!listing || (!listing.holder && listing.artifacts.length === 0)) {
		return failure ? <InlineNotice detail={failure.cause} title={failure.message} tone="danger" /> : null;
	}
	const { holder, artifacts } = listing;
	return (
		<section className="mt-4 px-4" data-item-artifacts>
			<SectionLabel count={artifacts.length || undefined}>{t("bots.items.artifacts.title")}</SectionLabel>
			{holder && (
				<div className="mt-2 flex flex-col gap-2" data-item-artifacts-holder={holder.device}>
					<div className="flex items-center gap-2 text-sc-xs text-(--sc-text-muted)">
						<DeviceChip deviceId={holder.device} />
						<span>{t("bots.items.artifacts.from", { generation: holder.generation })}</span>
					</div>
					<div className="flex items-end gap-2">
						<div className="min-w-0 flex-1">
							<Input
								controlSize="sm"
								label={t("bots.items.artifacts.path")}
								mono
								onChange={event => setPath(event.target.value)}
								onKeyDown={event => {
									if (isImeKeyEvent(event)) return;
									if (event.key === "Enter") fetchFile();
								}}
								placeholder={t("bots.items.artifacts.pathPlaceholder")}
								value={path}
							/>
						</div>
						<Button
							disabled={!path.trim()}
							loading={busy === "fetch"}
							onClick={fetchFile}
							size="sm"
							variant="secondary"
						>
							{t("bots.items.artifacts.fetch")}
						</Button>
					</div>
				</div>
			)}
			{failure && <InlineNotice className="mt-2" detail={failure.cause} title={failure.message} tone="danger" />}
			{artifacts.length > 0 && (
				<ul className="mt-2 flex flex-col gap-1.5">
					{artifacts.map(artifact => (
						<ArtifactRow
							artifact={artifact}
							busy={busy === artifact.id}
							key={artifact.id}
							onPreview={() => togglePreview(artifact)}
							onRevoke={() => setRevoking(artifact)}
							preview={preview?.artifact.id === artifact.id ? preview : null}
						/>
					))}
				</ul>
			)}
			<ConfirmDialog
				confirmLabel={t("bots.items.artifacts.revoke")}
				consequence={t("bots.items.artifacts.revokeMessage", { name: revoking?.name ?? "" })}
				onCancel={() => setRevoking(null)}
				onConfirm={() => {
					const artifact = revoking;
					setRevoking(null);
					if (!artifact) return;
					void run(artifact.id, async () => {
						await window.omp.bots.artifacts({ action: "artifactRevoke", artifact: artifact.id });
						if (preview?.artifact.id === artifact.id) setPreview(null);
					});
				}}
				open={revoking !== null}
				title={t("bots.items.artifacts.revokeTitle")}
			/>
		</section>
	);
}

function ArtifactRow({
	artifact,
	busy,
	preview,
	onPreview,
	onRevoke,
}: {
	artifact: ItemArtifact;
	busy: boolean;
	preview: Preview | null;
	onPreview: () => void;
	onRevoke: () => void;
}) {
	const t = useT();
	const state = artifact.dispatchState;
	return (
		<Card as="li" data-item-artifact={artifact.id} padding="row">
			<div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1 text-sc-xs">
				<FileText aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)" />
				<span className="min-w-0 truncate font-mono" title={artifact.name}>
					{artifact.name}
				</span>
				<span className="shrink-0 text-(--sc-text-muted)">{formatBytes(artifact.size)}</span>
				<ArtifactHashBadge sha256={artifact.sha256} />
				<DeviceChip deviceId={artifact.device} />
				<span className="shrink-0 text-(--sc-text-muted)">
					{t("bots.items.artifacts.from", { generation: artifact.generation })}
				</span>
				{artifact.revoked !== null ? (
					<Badge size="xs" variant="error">
						{t("bots.items.artifacts.revoked")}
					</Badge>
				) : state && typeof state === "object" ? (
					<Badge size="xs" variant="muted">
						{t("bots.items.artifacts.superseded", { generation: state.superseded })}
					</Badge>
				) : state === "cancelled" ? (
					<Badge size="xs" variant="muted">
						{t("bots.items.artifacts.cancelled")}
					</Badge>
				) : null}
				{artifact.revoked === null && (
					<span className="ml-auto flex shrink-0 items-center gap-1">
						<Button disabled={busy} onClick={onPreview} size="sm" variant="ghost">
							{preview ? t("bots.items.artifacts.hidePreview") : t("bots.items.artifacts.preview")}
						</Button>
						<Button loading={busy} onClick={onRevoke} size="sm" variant="danger-soft">
							{t("bots.items.artifacts.revoke")}
						</Button>
					</span>
				)}
			</div>
			{preview && (
				<div className="mt-2">
					{preview.text === null ? (
						<p className="text-sc-md text-(--sc-text-muted)">{t("bots.items.artifacts.noText")}</p>
					) : (
						<Card as="pre" className="max-h-64 overflow-auto whitespace-pre-wrap text-sc-xs" surface="code">
							{preview.text}
						</Card>
					)}
					{preview.truncated && (
						<p className="mt-1 text-sc-md text-(--sc-text-muted)">{t("bots.items.artifacts.truncated")}</p>
					)}
				</div>
			)}
		</Card>
	);
}
