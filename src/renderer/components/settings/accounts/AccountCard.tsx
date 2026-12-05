/**
 * Single registered account row/card for `Settings › Accounts` (Orca-inspired 1:N layout).
 */

import { LogIn, Pencil, RefreshCw, ShieldCheck, Trash2 } from "lucide-react";
import { useState } from "react";
import { ipcBackendDisplayName } from "../../../../shared/account-channels";
import { accountIdentitySubtitle, type RegisteredAccount } from "../../../../shared/accounts";
import { cx } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { isImeKeyEvent } from "../../../lib/ime";
import { BackendMark } from "../../agent-backends/BackendMark";
import { Badge, Button, ConfirmDialog, IconButton, Input, Modal, Switch } from "../../common";
import { AccountUsageLimits, type AccountUsageScope } from "./AccountUsageLimits";

export interface AccountCardProps {
	account: RegisteredAccount;
	disambiguate: boolean;
	busy?: boolean;
	usage?: AccountUsageScope;
	onToggleEnabled: (account: RegisteredAccount, enabled: boolean) => Promise<void>;
	onRename: (account: RegisteredAccount, label: string) => Promise<void>;
	onReauthenticate?: (account: RegisteredAccount) => void;
	onVerify: (account: RegisteredAccount) => Promise<void>;
	onRemove: (account: RegisteredAccount) => Promise<void>;
}

function statusBadgeMeta(
	account: RegisteredAccount,
	t: (key: string) => string,
): { variant: "success" | "warning" | "error" | "default"; label: string } {
	if (!account.enabled) {
		return { variant: "default", label: t("accounts.status.disabled") };
	}
	switch (account.status.state) {
		case "ready":
			return { variant: "success", label: t("accounts.status.ready") };
		case "needs_auth":
			return { variant: "warning", label: t("accounts.status.needsAuth") };
		case "binary_missing":
			return { variant: "warning", label: t("accounts.status.binaryMissing") };
		case "error":
			return { variant: "error", label: t("accounts.status.error") };
	}
}

export function AccountCard({
	account,
	disambiguate,
	busy = false,
	usage,
	onToggleEnabled,
	onRename,
	onReauthenticate,
	onVerify,
	onRemove,
}: AccountCardProps) {
	const t = useT();
	const [renameOpen, setRenameOpen] = useState(false);
	const [draftLabel, setDraftLabel] = useState(account.label);
	const [confirmRemoveOpen, setConfirmRemoveOpen] = useState(false);
	const [verifying, setVerifying] = useState(false);
	const [savingRename, setSavingRename] = useState(false);

	const plan = account.identity?.planTier?.trim();
	const status = statusBadgeMeta(account, t);
	const backendName = ipcBackendDisplayName(account.backend);
	const identity = accountIdentitySubtitle(account);
	const storageText =
		account.storage.kind === "managed_cli_home"
			? account.storage.isolated
				? t("accounts.storage.isolatedCli")
				: t("accounts.storage.importedCli")
			: account.storage.kind === "omp_profile"
				? account.storage.isolated
					? t("accounts.storage.isolatedOmp")
					: t("accounts.storage.existingOmp")
				: t("accounts.storage.encryptedKey");

	const subtitleParts = [
		identity,
		disambiguate || account.label !== backendName ? backendName : null,
		storageText,
		account.cachedModels.length > 0 ? t("accounts.modelCount", { count: account.cachedModels.length }) : null,
	].filter(Boolean);

	const submitRename = async () => {
		const trimmed = draftLabel.trim();
		if (!trimmed) return;
		setSavingRename(true);
		try {
			await onRename(account, trimmed);
			setRenameOpen(false);
		} finally {
			setSavingRename(false);
		}
	};

	return (
		<>
			<div
				className={cx(
					"flex flex-wrap items-center gap-x-3 gap-y-1.5 py-2 transition-colors",
					!account.enabled && "opacity-70",
				)}
				data-account-card={account.id}
				data-account-enabled={account.enabled ? "true" : "false"}
			>
				<span className="flex size-8 shrink-0 items-center justify-center rounded-(--sc-radius-md) border border-(--sc-line-strong) bg-(--sc-surface-sidebar)">
					<BackendMark backend={account.backend} className="size-4" />
				</span>
				<div className="min-w-0 flex-[1_1_14rem]" data-account-identity>
					<div className="flex flex-wrap items-center gap-1.5">
						<span className="truncate text-sc-md font-medium text-(--sc-text)">{account.label}</span>
						{plan && (
							<Badge data-account-plan title={plan} truncate variant="accent">
								{plan}
							</Badge>
						)}
						<Badge variant={status.variant}>{status.label}</Badge>
						{account.enabled && usage && <AccountUsageLimits accountId={account.id} scope={usage} />}
						{account.storage.kind !== "encrypted_secret" && account.storage.isolated && (
							<Badge variant="default">
								<ShieldCheck aria-hidden className="mr-0.5 inline size-(--sc-icon-sm)" />
								{t("accounts.badge.isolated")}
							</Badge>
						)}
					</div>
					<p className="mt-0.5 truncate text-sc-xs text-(--sc-text-muted)" title={identity ?? undefined}>
						{subtitleParts.join(" · ")}
					</p>
					{account.status.state === "error" && account.status.message && (
						<p className="mt-0.5 text-sc-md text-(--sc-danger)">{account.status.message}</p>
					)}
				</div>
				<div className="ml-auto flex max-w-full flex-wrap items-center gap-1.5">
					<Switch
						aria-label={t("accounts.action.toggleEnabled", { label: account.label })}
						checked={account.enabled}
						disabled={busy}
						onCheckedChange={checked => void onToggleEnabled(account, checked)}
						size="sm"
					/>
					<IconButton
						disabled={busy}
						icon={<Pencil />}
						label={t("accounts.action.rename")}
						onClick={() => {
							setDraftLabel(account.label);
							setRenameOpen(true);
						}}
						size="sm"
						variant="ghost"
					/>
					{onReauthenticate && account.kind !== "omp" && (
						<IconButton
							disabled={busy}
							icon={<LogIn />}
							label={t("accounts.reauthenticate")}
							onClick={() => onReauthenticate(account)}
							size="sm"
							variant="ghost"
						/>
					)}
					<IconButton
						disabled={busy || verifying}
						icon={<RefreshCw />}
						label={t("accounts.action.verify")}
						loading={verifying}
						onClick={() => {
							setVerifying(true);
							void onVerify(account).finally(() => setVerifying(false));
						}}
						size="sm"
						variant="ghost"
					/>
					<IconButton
						disabled={busy}
						icon={<Trash2 />}
						label={t("accounts.action.remove")}
						onClick={() => setConfirmRemoveOpen(true)}
						size="sm"
						tone="danger"
						variant="ghost"
					/>
				</div>
			</div>

			<Modal
				footer={
					<>
						<Button onClick={() => setRenameOpen(false)} variant="ghost">
							{t("common.cancel")}
						</Button>
						<Button
							disabled={!draftLabel.trim()}
							loading={savingRename}
							onClick={() => void submitRename()}
							variant="primary"
						>
							{t("common.save")}
						</Button>
					</>
				}
				onClose={() => setRenameOpen(false)}
				open={renameOpen}
				size="sm"
				title={t("accounts.rename.title")}
			>
				<div className="flex flex-col gap-2">
					<label className="text-sc-md font-medium text-(--sc-text-secondary)" htmlFor={`rename-${account.id}`}>
						{t("accounts.field.label")}
					</label>
					<Input
						autoFocus
						id={`rename-${account.id}`}
						onChange={event => setDraftLabel(event.target.value)}
						onKeyDown={event => {
							if (!isImeKeyEvent(event) && event.key === "Enter") {
								event.preventDefault();
								void submitRename();
							}
						}}
						value={draftLabel}
					/>
				</div>
			</Modal>

			<ConfirmDialog
				confirmLabel={t("accounts.action.remove")}
				consequence={t("accounts.remove.confirmDesc", { label: account.label })}
				onCancel={() => setConfirmRemoveOpen(false)}
				onConfirm={() => {
					setConfirmRemoveOpen(false);
					void onRemove(account);
				}}
				open={confirmRemoveOpen}
				title={t("accounts.remove.confirmTitle", { label: account.label })}
			/>
		</>
	);
}
