/**
 * Single registered account row/card for `Settings › Accounts` (Orca-inspired 1:N layout).
 */

import { LogIn, RefreshCw, ShieldCheck, Trash2 } from "lucide-react";
import { useState } from "react";
import { accountDisplayIdentity, type RegisteredAccount } from "../../../../shared/accounts";
import type { UsageEntry } from "../../../../shared/usage-overview";
import { cx } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { Badge, ConfirmDialog, IconButton, Switch } from "../../common";
import { AccountUsageLimits, type AccountUsageScope } from "./AccountUsageLimits";

export interface AccountCardProps {
	account: RegisteredAccount;
	busy?: boolean;
	usage?: AccountUsageScope;
	onToggleEnabled: (account: RegisteredAccount, enabled: boolean) => Promise<void>;
	onReauthenticate?: (account: RegisteredAccount) => void;
	onVerify: (account: RegisteredAccount) => Promise<void>;
	onRemove: (account: RegisteredAccount) => Promise<void>;
}

export function statusBadgeMeta(
	account: RegisteredAccount,
	t: (key: string) => string,
	entries?: readonly UsageEntry[],
): { variant: "success" | "warning" | "error" | "default"; label: string } {
	if (!account.enabled) {
		return { variant: "default", label: t("accounts.status.disabled") };
	}
	switch (account.status.state) {
		case "ready":
			// The provider refused the sign-in on the last usage read: never "Ready" beside "Sign-in expired". The core
			// marks the account itself on that read; this covers the moment before the registry snapshot catches up.
			if (entries?.some(entry => entry.accountId === account.id && entry.state.state === "auth_expired"))
				return { variant: "warning", label: t("accounts.status.signInExpired") };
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
	busy = false,
	usage,
	onToggleEnabled,
	onReauthenticate,
	onVerify,
	onRemove,
}: AccountCardProps) {
	const t = useT();
	const [confirmRemoveOpen, setConfirmRemoveOpen] = useState(false);
	const [verifying, setVerifying] = useState(false);

	const plan = account.identity?.planTier?.trim();
	const status = statusBadgeMeta(account, t, usage?.entries);
	const identity = accountDisplayIdentity(account, usage?.accounts ?? [], t);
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
		account.identity?.email && account.identity.orgName,
		account.storage.kind === "omp_profile" && !account.identity?.email?.trim() && !account.identity?.orgName?.trim()
			? null
			: storageText,
		account.cachedModels.length > 0 ? t("accounts.modelCount", { count: account.cachedModels.length }) : null,
	].filter(Boolean);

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
				<div className="min-w-0 flex-[1_1_14rem]" data-account-identity>
					<div className="flex flex-wrap items-center gap-1.5">
						<span className="truncate text-sc-md font-medium text-(--sc-text)">{identity}</span>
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
					<p className="mt-0.5 truncate text-sc-xs text-(--sc-text-muted)" title={subtitleParts.join(" · ")}>
						{subtitleParts.join(" · ")}
					</p>
					{account.status.state === "error" && account.status.message && (
						<p className="mt-0.5 text-sc-md text-(--sc-danger)">{account.status.message}</p>
					)}
				</div>
				<div className="ml-auto flex max-w-full flex-wrap items-center gap-1.5">
					<Switch
						aria-label={t("accounts.action.toggleEnabled", { label: identity })}
						checked={account.enabled}
						disabled={busy}
						onCheckedChange={checked => void onToggleEnabled(account, checked)}
						size="sm"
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

			<ConfirmDialog
				confirmLabel={t("accounts.action.remove")}
				consequence={t("accounts.remove.confirmDesc", { label: identity })}
				onCancel={() => setConfirmRemoveOpen(false)}
				onConfirm={() => {
					setConfirmRemoveOpen(false);
					void onRemove(account);
				}}
				open={confirmRemoveOpen}
				title={t("accounts.remove.confirmTitle", { label: identity })}
			/>
		</>
	);
}
