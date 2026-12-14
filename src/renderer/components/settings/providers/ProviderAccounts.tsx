import { Check, Copy, Pencil, Power, RefreshCw, Trash2, Users } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import type { CustomProviderView } from "../../../../shared/ipc-types";
import type { ProviderAccount, ProviderAccountsResult, UsageLimit } from "../../../../shared/rpc-types";
import { type InlineFailure, inlineFailure } from "../../../lib/error-detail";
import { useT } from "../../../lib/i18n";
import { useNowTick } from "../../../lib/now-tick";
import { openExternal } from "../../../lib/open-external";
import { useTabRpc } from "../../../lib/tab-rpc";
import { gaugeColumns } from "../../../lib/usage-windows";
import { useModelStore } from "../../../stores/model";
import { useSessionStore } from "../../../stores/session";
import { toast } from "../../../stores/toast";
import { Badge, Button, ConfirmDialog, type ContextMenuItem, InlineNotice, MAX_USAGE_COLUMNS } from "../../common";
import { KeyQueryFailure } from "../../common/KeyQueryFailure";
import { compareAccounts } from "../accounts/account-order";
import { useSettingsNavigate } from "../settings-navigation";
import { copyWithToast, RetryNotice, runTabRpc, useBusyAction, useConfirm } from "../shared";
import { AccountBadges, accountNames, CreditsFigure, QuotaCell, quotaLimits } from "./AccountQuota";
import { ConnectedRow, ProviderGroupItem } from "./ConnectedRow";
import type { ProviderGroup } from "./provider-groups";
import { ResetPassControl } from "./ResetPasses";

export interface AccountRowLayout {
	quotaColumns: number;
	credits: boolean;
	pass: boolean;
}

export function accountRowLayout(results: readonly (ProviderAccountsResult | null)[]): AccountRowLayout {
	const lists = results.map(result => result?.accounts ?? []);
	return {
		quotaColumns: Math.min(
			MAX_USAGE_COLUMNS,
			Math.max(0, ...lists.map(accounts => gaugeColumns(accounts.map(quotaLimits)).length)),
		),
		credits: lists.some(accounts => accounts.some(account => account.credits !== undefined)),
		pass: lists.some(accounts => accounts.some(account => account.resetPasses !== undefined)),
	};
}

export interface ProviderAccountsState {
	result: ProviderAccountsResult | null;
	error: InlineFailure | null;
	loading: boolean;
	load: (options?: { refresh?: boolean; quiet?: boolean }) => Promise<ProviderAccountsResult | null>;
}

export function useProviderAccounts(
	providerId: string,
	enabled: boolean,
	revision: number,
	usagePolls: number,
): ProviderAccountsState {
	const t = useT();
	const tabRpc = useTabRpc();
	const [result, setResult] = useState<ProviderAccountsResult | null>(null);
	const [error, setError] = useState<InlineFailure | null>(null);
	const [loading, setLoading] = useState(false);
	const requestVersion = useRef(0);

	const load = useCallback(
		async ({ refresh = false, quiet = false } = {}): Promise<ProviderAccountsResult | null> => {
			const version = ++requestVersion.current;
			if (!quiet) setLoading(true);
			try {
				const response = await tabRpc.getProviderAccounts(providerId, refresh);
				if (version !== requestVersion.current) return null;
				if (!response.success) {
					setError(inlineFailure(response, t("providers.accounts.loadFailed")));
					return null;
				}
				const next = response.data as ProviderAccountsResult;
				setError(null);
				setResult(next);
				return next;
			} catch (cause) {
				if (version === requestVersion.current) setError(inlineFailure(cause, t("providers.accounts.loadFailed")));
				return null;
			} finally {
				if (version === requestVersion.current) setLoading(false);
			}
		},
		[providerId, t, tabRpc],
	);

	// biome-ignore lint/correctness/useExhaustiveDependencies: `revision` is the re-read signal.
	useEffect(() => {
		if (enabled) void load();
	}, [enabled, load, revision]);
	const seenPolls = useRef(usagePolls);
	useEffect(() => {
		if (seenPolls.current === usagePolls) return;
		seenPolls.current = usagePolls;
		if (enabled) void load({ quiet: true });
	}, [usagePolls, enabled, load]);

	return { result, error, loading, load };
}

export function ClaudeApiBilling() {
	const t = useT();
	return (
		<div className="flex flex-wrap items-center gap-x-2 text-sc-sm text-(--sc-text-muted)">
			{t("providers.apiBalanceUnknown")}
			<Button onClick={() => openExternal("https://platform.claude.com/settings/billing")} size="sm" variant="ghost">
				{t("providers.consoleBilling")}
			</Button>
		</div>
	);
}

export function ProviderAccountRows(p: {
	group: ProviderGroup;
	embedded?: boolean;
	route?: string;
	state: ProviderAccountsState;
	layout: AccountRowLayout;
	keyName: (id: string) => string;
	onEdit: (config: CustomProviderView) => void;
	onDelete: (config: CustomProviderView) => void;
	sidecarReady: boolean;
	adding: boolean;
	onAdd: () => void;
	onChanged: () => Promise<unknown>;
	onSignOutAll: () => void;
}) {
	const t = useT();
	const tabRpc = useTabRpc();
	const providers = useModelStore(state => state.providers);
	const discovery = useModelStore(store => store.discoveryStates);
	const navigate = useSettingsNavigate();
	const sessionBusy = useSessionStore(state => state.isStreaming || state.isCompacting);
	const { provider, shortName, fullName, apiKeys = [] } = p.group;
	const { result, error, loading, load } = p.state;
	const removeConfirm = useConfirm<ProviderAccount>();
	const { busy: busyAccount, run: runAccount } = useBusyAction<number | string>();
	const accounts = provider.authenticated ? (result?.accounts ?? []) : [];
	const names = accountNames(accounts.map(account => account.label));
	const rows = [
		...accounts.map((account, index) => {
			const { address, suffix } = names[index] ?? { address: account.label };
			return {
				id: String(account.credentialId),
				name: suffix ? `${address} ${suffix}` : address,
				account,
				address,
				suffix,
			};
		}),
		...apiKeys.map(config => ({ id: config.id, name: p.keyName(config.id), config })),
	].sort(compareAccounts);
	const now = useNowTick(accounts.length > 0);
	const columns = gaugeColumns(accounts.map(quotaLimits));

	const remove = (account: ProviderAccount) => {
		removeConfirm.cancel();
		void runAccount(account.credentialId, async () => {
			const res = await runTabRpc(
				() => tabRpc.logout(provider.id, account.credentialId),
				t("providers.accounts.removeFailed"),
			);
			if (!res.ok) return;
			toast({
				variant: "success",
				message: t("providers.accounts.removed", { account: account.label, provider: shortName }),
			});
			await Promise.allSettled([p.onChanged(), load()]);
		});
	};

	const providerMenu: ContextMenuItem[] = [
		{
			id: "refresh",
			label: t("providers.accounts.refresh", { provider: shortName }),
			icon: RefreshCw,
			disabled: !p.sidecarReady,
			onSelect: () => void load({ refresh: true }),
		},
		...(accounts.length > 0
			? [
					{
						id: "sign-out-all",
						label: t("providers.logoutAll"),
						icon: Trash2,
						danger: true,
						separatorBefore: true,
						disabled: !p.sidecarReady,
						onSelect: p.onSignOutAll,
					},
				]
			: []),
	];
	const header = {
		group: p.group,
		embedded: p.embedded,
		count: accounts.length + apiKeys.length,
		menu: provider.authenticated ? providerMenu : undefined,
		onAdd: provider.loginAvailable ? p.onAdd : undefined,
		addDisabled: !p.sidecarReady || p.adding,
	};

	if (accounts.length === 0 && apiKeys.length === 0) {
		return (
			<ProviderGroupItem {...header} busy={loading && result === null} detail={error ? error.message : undefined} />
		);
	}
	return (
		<ProviderGroupItem
			{...header}
			after={
				<ConfirmDialog
					busy={removeConfirm.target !== null && busyAccount === removeConfirm.target.credentialId}
					confirmLabel={t("providers.accounts.removeConfirm")}
					consequence={t(
						accounts.length + apiKeys.length > 1
							? "providers.accounts.removeBody"
							: "providers.accounts.removeLastBody",
						{
							account: removeConfirm.target?.label ?? "",
							provider: shortName,
						},
					)}
					onCancel={removeConfirm.cancel}
					onConfirm={() => removeConfirm.confirm(remove)}
					open={removeConfirm.target !== null}
					title={t("providers.accounts.removeTitle")}
				/>
			}
		>
			{rows.map(row => {
				if ("account" in row) {
					const { account, address, suffix } = row;
					return (
						<ConnectedRow
							account={address}
							accountSuffix={suffix}
							accountTitle={account.label}
							actionName={`${fullName} ${row.name}`}
							badges={
								<>
									{p.route && <Badge data-account-route>{p.route}</Badge>}
									<Badge data-account-connection>{account.type === "api_key" ? "API" : "OMP"}</Badge>
									<AccountBadges account={account} />
								</>
							}
							busy={busyAccount === account.credentialId}
							credits={
								!p.layout.credits ? undefined : account.credits ? (
									<CreditsFigure credits={account.credits} />
								) : null
							}
							key={account.credentialId}
							menu={[
								...(account.type === "oauth"
									? [
											{
												id: "pin",
												label: t("accounts.action.useInSession"),
												icon: Check,
												disabled: account.inUse || sessionBusy || !p.sidecarReady || busyAccount !== null,
												onSelect: () =>
													void runAccount(account.credentialId, async () => {
														const res = await runTabRpc(
															() =>
																tabRpc.command({
																	type: "pin_provider_account",
																	providerId: provider.id,
																	credentialId: account.credentialId,
																}),
															t("accounts.error.updateFailed"),
														);
														if (res.ok) await load();
													}),
											},
										]
									: []),
								...(typeof account.identityKey === "string"
									? [
											{
												id: "copy-key",
												label: t("providers.accounts.copyKey", { account: account.label }),
												icon: Copy,
												onSelect: () =>
													copyWithToast(
														account.identityKey ?? "",
														t("common.copied"),
														t("common.copyFailed"),
													),
											},
											{
												id: "account-pools",
												label: t("providers.accounts.pools"),
												icon: Users,
												onSelect: () => navigate("accounts:account-pools", "settings-models-account-pools"),
											},
										]
									: []),
								{
									id: "remove",
									label: t("providers.accounts.remove", { account: account.label }),
									icon: Trash2,
									danger: true,
									separatorBefore: typeof account.identityKey === "string",
									disabled: !p.sidecarReady || busyAccount !== null,
									onSelect: () => removeConfirm.ask(account),
								},
							]}
							pass={
								!p.layout.pass ? undefined : account.resetPasses ? (
									<ResetPassControl
										account={account.label}
										credentialId={account.credentialId}
										disabled={!p.sidecarReady}
										expiry
										limits={account.limits}
										onRedeemed={async (): Promise<readonly UsageLimit[] | undefined> =>
											(await load())?.accounts.find(entry => entry.credentialId === account.credentialId)
												?.limits
										}
										passes={account.resetPasses}
										providerId={provider.id}
										providerName={shortName}
									/>
								) : null
							}
							quota={<QuotaCell account={account} columns={columns} now={now} tracks={p.layout.quotaColumns} />}
							quotaColumns={p.layout.quotaColumns}
							rowProps={{ "data-provider-account": account.credentialId }}
						/>
					);
				}
				const { config, name } = row;
				const disabled = providers.some(provider => provider.id === config.id && provider.disabled);
				const failure = discovery.find(s => s.provider === config.id && s.status === "unavailable");
				return (
					<ConnectedRow
						account={name}
						badges={
							<>
								<Badge data-account-connection>API</Badge>
								{disabled && <Badge variant="warning">{t("providers.badge.disabled")}</Badge>}
							</>
						}
						busy={busyAccount === config.id}
						detail={
							failure && (
								<KeyQueryFailure
									account={name}
									disabled={!p.sidecarReady}
									fetchedAt={failure.fetchedAt}
									lastConfirmedAt={failure.lastConfirmedAt}
									lastModels={failure.stale ? failure.models : undefined}
									provider={config.id}
								/>
							)
						}
						key={config.id}
						menu={[
							{
								id: "toggle",
								icon: Power,
								label: t(disabled ? "accounts.action.enableKey" : "accounts.action.disableKey"),
								disabled: !p.sidecarReady || busyAccount !== null,
								onSelect: () =>
									void runAccount(config.id, async () => {
										const res = await runTabRpc(
											() =>
												tabRpc.command({
													type: "set_claude_key_enabled",
													providerId: config.id,
													enabled: disabled,
												}),
											t("accounts.error.updateFailed"),
										);
										if (res.ok) await p.onChanged();
									}),
							},
							{
								id: "edit",
								icon: Pencil,
								label: t("providers.editFor", { provider: name }),
								onSelect: () => p.onEdit(config),
							},
							{
								id: "delete",
								icon: Trash2,
								danger: true,
								label: t("providerCfg.list.deleteFor", { provider: name }),
								onSelect: () => p.onDelete(config),
							},
						]}
						rowProps={{ "data-provider-account": config.id, "data-custom-provider": config.id }}
					/>
				);
			})}
			{apiKeys.length > 0 && (
				<li className="pl-[calc(0.625rem+1.25rem+0.625rem)]">
					<ClaudeApiBilling />
				</li>
			)}
			{provider.authenticated && result?.usageError && (
				<li>
					<InlineNotice title={t("providers.accounts.quotaUnavailable")} tone="info" />
				</li>
			)}
			{provider.authenticated && error && (
				<li>
					<RetryNotice
						detail={error.cause}
						disabled={!p.sidecarReady || loading}
						onRetry={() => void load()}
						title={error.message}
					/>
				</li>
			)}
		</ProviderGroupItem>
	);
}
