/**
 * Single registered account row/card for `Settings › Accounts` (Orca-inspired 1:N layout).
 */

import { LogIn, RefreshCw, Trash2 } from "lucide-react";
import { useState } from "react";
import { accountDisplayIdentity, accountListProvider, type RegisteredAccount } from "../../../../shared/accounts";
import type { UsageEntry } from "../../../../shared/usage-overview";
import { cx } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { BackendMark } from "../../agent-backends/BackendMark";
import { Badge, ConfirmDialog, IconButton, Switch } from "../../common";
import { accountProviderName, accountRouteLabel, compareProviderNames } from "../providers/provider-marks";
import { AccountUsageNotes, type AccountUsageScope, AccountUsageWindows } from "./AccountUsageLimits";

export interface AccountCardProps {
	account: RegisteredAccount;
	busy?: boolean;
	provider: string;
	routes: ReadonlySet<string>;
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

const CONNECTION_BADGES = { provider_cli: "CLI", omp: "OMP", direct_api: "API" } as const;

export function AccountCard({
	account,
	busy = false,
	provider,
	routes,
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
	// Who it is and what it serves; how the sign-in is stored is Momo's own business and is not said here.
	const labels = new Set(Array.from(routes, route => accountRouteLabel(account.backend, route)));
	labels.delete(accountProviderName(provider));
	const modelCount =
		account.backend.kind === "omp"
			? account.cachedModels.filter(
					model => accountListProvider(account.backend, model.subProvider || model.provider) === provider,
				).length
			: account.cachedModels.length;
	const meta = [
		account.identity?.email && account.identity.orgName,
		modelCount > 0 ? t("accounts.modelCount", { count: modelCount }) : null,
	]
		.filter(Boolean)
		.join(" · ");
	const showUsage = account.enabled && usage;

	return (
		<>
			{/*
			 * One line where the row has room: who, plan and state, what it serves, the actions; its windows in a grid
			 * under it. On a phone the name leads alone, the windows follow, and the actions close the row.
			 */}
			<div
				className={cx("@container py-1.5 transition-colors", !account.enabled && "opacity-70")}
				data-account-card={account.id}
				data-account-enabled={account.enabled ? "true" : "false"}
			>
				<div className="grid grid-cols-[minmax(0,1fr)_auto] items-center gap-x-3 [grid-template-areas:'id_id'_'more_more'_'meta_actions'] @lg:grid-cols-[minmax(0,auto)_minmax(0,1fr)_auto] @lg:[grid-template-areas:'id_meta_actions'_'more_more_more']">
					<div
						className="flex min-w-0 flex-wrap items-center gap-x-1.5 gap-y-1 [grid-area:id]"
						data-account-identity
					>
						{(account.backend.kind === "omp" || account.backend.provider === "antigravity") && (
							<BackendMark backend={account.backend} className="size-3.5" />
						)}
						<span className="truncate text-sc-md font-medium text-(--sc-text)">{identity}</span>
						{[...labels].sort(compareProviderNames).map(label => (
							<Badge data-account-route key={label}>
								{label}
							</Badge>
						))}
						<Badge data-account-connection>{CONNECTION_BADGES[account.kind]}</Badge>
						{plan && (
							<Badge data-account-plan title={plan} truncate variant="accent">
								{plan}
							</Badge>
						)}
						<Badge variant={status.variant}>{status.label}</Badge>
						{showUsage && <AccountUsageNotes accountId={account.id} scope={usage} />}
					</div>
					<p
						className="truncate text-sc-xs text-(--sc-text-muted) [grid-area:meta]"
						data-account-meta
						title={meta}
					>
						{meta}
					</p>
					<div className="flex min-w-0 flex-col gap-1 empty:hidden [grid-area:more] not-empty:mt-1 @lg:not-empty:mb-0.5">
						{account.status.state === "error" && account.status.message && (
							<p className="text-sc-xs text-(--sc-danger)">{account.status.message}</p>
						)}
						{showUsage && <AccountUsageWindows accountId={account.id} scope={usage} />}
					</div>
					<div className="flex items-center justify-self-end gap-1.5 [grid-area:actions]">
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
