/**
 * Settings › Accounts (`계정`): dedicated Account-First 1:N multi-account registry.
 *
 * Hard invariants:
 * - Fresh install with 0 accounts renders a clean empty state with `+ 계정 추가` CTA
 *   (NEVER fabricates a `"System default"` row).
 * - Accounts are grouped by provider.
 * - When an OMP account is active here (or in legacy OMP-only test harnesses without
 *   the accounts API), OMP's credential controls stay scoped to that profile.
 */

import { Plus, RefreshCw, UserPlus } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { isClaudeKeyProvider } from "../../../../../resources/gui-bridge/claude-key-id";
import { parseAccountRotationPref } from "../../../../shared/account-rotation";
import {
	accountDisplayIdentity,
	accountListProvider,
	groupAccountsByProvider,
	type RegisteredAccount,
} from "../../../../shared/accounts";
import { ROTATION_STRATEGIES } from "../../../../shared/orchestration";
import type { UsageEntry } from "../../../../shared/usage-overview";
import { useUsageOverviewFeed } from "../../../hooks/use-usage-overview";
import { useT } from "../../../lib/i18n";
import { pollWhileVisible } from "../../../lib/visible-poll";
import * as accountOps from "../../../stores/account-ops";
import { hasAccountsApi, registerAccountOps } from "../../../stores/accounts";
import { useModelStore } from "../../../stores/model";
import { registerOrchestrationOps } from "../../../stores/orchestration";
import { refreshAccountModels } from "../../../stores/refresh-account-models";
import { useFocusedTabDevice } from "../../../stores/remote";
import { useRuntimeTabId } from "../../../stores/session-runtime-context";
import { useTabsStore } from "../../../stores/tabs";
import { toast, toastError } from "../../../stores/toast";
import { useUsageOverviewStore } from "../../../stores/usage-overview";
import { Button, EmptyState, IconButton, SegmentedChoice, SkeletonRows } from "../../common";
import { compareUsageAccounts } from "../../usage/usage-display";
import { AccountTargetNotice, type AccountTargetProps, useAccountTarget } from "../accounts/account-target";
import { OwnedSchemaSettings } from "../OwnedSchemaSettings";
import { ProviderMark } from "../providers/ProviderMark";
import { type CredentialRow, ProvidersSection } from "../providers/ProvidersSection";
import { accountProviderName, compareProviderNames } from "../providers/provider-marks";
import { SettingsRow, SettingsSection } from "../SettingsLayout";
import { AccountCard, accountCardIdentity } from "./AccountCard";
import { AddAccountModal } from "./AddAccountModal";
import { compareAccounts } from "./account-order";

registerAccountOps(accountOps);
registerOrchestrationOps(accountOps);

export function AccountsSection({ sub, device, deviceName }: AccountTargetProps) {
	const {
		accountsStore: useAccountsStore,
		orchestrationStore: useOrchestrationStore,
		api: targetApi,
		usageOverview,
		usageRefresh,
	} = useAccountTarget(device);
	const t = useT();
	const accountsApiAvailable = hasAccountsApi();
	const focusedDevice = useFocusedTabDevice();
	const shared = device === focusedDevice;
	const sharedEntries = useUsageOverviewStore(state =>
		state.device === device ? state.overview?.entries : undefined,
	);
	const [other, setOther] = useState<{ device?: string; entries: UsageEntry[] }>();
	const readOther = useRef<(force?: boolean) => Promise<void>>(undefined);
	const revision = useAccountsStore(state => (state.loaded ? state.revision : undefined));
	// The global usage feed follows the focused tab. Settings can independently
	// select another computer, including this computer while a paired tab is open.
	useEffect(() => {
		const overview = device ? usageOverview : window.omp?.usage?.overview;
		const refresh = device ? usageRefresh : window.omp?.usage?.refresh;
		if (shared || !overview || revision === undefined) return;
		let latest = 0;
		const read = async (force = false) => {
			const request = ++latest;
			try {
				const exclude = useUsageOverviewStore.getState().hidden;
				const result = refresh
					? await refresh({ exclude, ...(force && { force }) }).catch(() => overview())
					: await overview();
				if (request === latest) setOther({ device, entries: result.entries });
			} catch {
				// Keep the last successful measurement for this computer.
			}
		};
		readOther.current = read;
		void read();
		const stop = pollWhileVisible(() => void read(), 60_000);
		return () => {
			latest++;
			readOther.current = undefined;
			stop();
		};
	}, [device, shared, usageOverview, usageRefresh, revision]);
	const usage = shared ? sharedEntries : other?.device === device ? other?.entries : undefined;
	const accounts = useAccountsStore(state => state.accounts);
	const registeredProviders = new Map(
		accounts.flatMap(account => (account.ompProviders ? [[account.id, new Set(account.ompProviders)] as const] : [])),
	);
	const entries = usage?.filter(entry => registeredProviders.get(entry.accountId)?.has(entry.provider) ?? true);
	const loaded = useAccountsStore(state => state.loaded);
	const loading = useAccountsStore(state => state.loading);
	const error = useAccountsStore(state => state.error);
	const load = useAccountsStore(state => state.load);
	const updateAccount = useAccountsStore(state => state.updateAccount);
	const verifyAccount = useAccountsStore(state => state.verifyAccount);
	const removeAccount = useAccountsStore(state => state.removeAccount);
	const reloadOrchestration = useOrchestrationStore(state => state.load);
	const config = useOrchestrationStore(state => state.config);
	const save = useOrchestrationStore(state => state.save);
	const rotationLoaded = useOrchestrationStore(state => state.loaded);
	const rotationError = useOrchestrationStore(state => state.error);
	const rotationBusy = useOrchestrationStore(state => state.loading || state.saving);
	const canSave = loaded && !loading && !error && rotationLoaded && !rotationBusy && !rotationError;
	const retry = () => {
		if (error) void load(true);
		if (rotationError) void reloadOrchestration(true);
	};
	useUsageOverviewFeed(shared && accounts.length > 0 && Boolean(device ? usageOverview : window.omp?.usage?.overview));

	const [refreshing, setRefreshing] = useState(false);
	const [renew, setRenew] = useState<RegisteredAccount | null>(null);
	const [wizardOpen, setWizardOpen] = useState(sub === "add");
	const [busyId, setBusyId] = useState<string | null>(null);

	useEffect(() => {
		if (accountsApiAvailable) {
			void load(true, true);
			void reloadOrchestration();
		}
	}, [accountsApiAvailable, load, reloadOrchestration]);

	useEffect(() => {
		if (sub === "add") setWizardOpen(true);
	}, [sub]);

	const handleToggleEnabled = async (account: RegisteredAccount, enabled: boolean) => {
		setBusyId(account.id);
		try {
			const res = await updateAccount({ id: account.id, enabled });
			if (!res.ok) toastError({ title: t("accounts.error.updateFailed"), error: res.error ?? "" });
		} catch (error) {
			toastError({ title: t("accounts.error.updateFailed"), error });
		} finally {
			setBusyId(null);
		}
	};

	const handleVerify = async (account: RegisteredAccount) => {
		setBusyId(account.id);
		try {
			const res = await verifyAccount(account.id);
			if (res.ok) {
				toast({
					variant: "success",
					message: t("accounts.verified", { label: accountDisplayIdentity(account, accounts, t) }),
				});
			} else {
				toastError({ title: t("accounts.error.verifyFailed"), error: res.error ?? "" });
			}
		} catch (error) {
			toastError({ title: t("accounts.error.verifyFailed"), error });
		} finally {
			setBusyId(null);
		}
	};

	const handleRemove = async (account: RegisteredAccount) => {
		setBusyId(account.id);
		try {
			const res = await removeAccount(account.id);
			if (res.ok) {
				void reloadOrchestration(true);
				const clearedCount = res.clearedRoles?.length ?? 0;
				const removed = t("accounts.removed", { label: accountDisplayIdentity(account, accounts, t) });
				toast({
					variant: "info",
					title: clearedCount > 0 ? removed : undefined,
					message: clearedCount > 0 ? t("accounts.removedClearedRoles", { count: clearedCount }) : removed,
				});
			} else {
				toastError({ title: t("accounts.error.removeFailed"), error: res.error ?? "" });
			}
		} catch (error) {
			toastError({ title: t("accounts.error.removeFailed"), error });
		} finally {
			setBusyId(null);
		}
	};

	const tabId = useRuntimeTabId();
	const tabAccount = useTabsStore(state => state.tabs.find(tab => tab.id === tabId)?.accountId);
	const selectedAccountId = useModelStore(state => state.accountId) ?? tabAccount;
	// Provider reads and credential actions belong to the focused session. A profile on
	// another computer or a removed account must never donate its rows to this registry.
	const profile = accounts.find(
		account =>
			focusedDevice === device &&
			account.kind === "omp" &&
			(selectedAccountId
				? account.id === selectedAccountId
				: account.storage.kind === "omp_profile" && !account.storage.isolated),
	);

	// In legacy OMP-only test harnesses where `window.omp.accounts` is absent, show the OMP ProvidersSection directly.
	const showOmpProviders = profile || (!device && !accountsApiAvailable);

	if (device && (!window.omp.accountTarget || error || !loaded))
		return <AccountTargetNotice name={deviceName ?? device} error={error} retry={retry} />;

	const actions = (refreshProviders?: () => Promise<unknown>) => (
		<>
			{targetApi && (refreshProviders || accounts.some(a => a.enabled)) && (
				<IconButton
					icon={<RefreshCw />}
					label={t("modelPicker.refresh")}
					loading={refreshing}
					onClick={() => {
						setRefreshing(true);
						void Promise.all([
							refreshAccountModels(useAccountsStore.getState(), targetApi),
							refreshProviders?.(),
							shared ? useUsageOverviewStore.getState().refresh() : readOther.current?.(true),
						])
							.catch(error => toastError({ title: t("modelPicker.refresh"), error }))
							.finally(() => setRefreshing(false));
					}}
				/>
			)}
			<Button
				data-add-account-button
				icon={<Plus />}
				onClick={() => setWizardOpen(true)}
				size="sm"
				variant="secondary"
			>
				{t("accounts.add")}
			</Button>
		</>
	);
	const renderAccounts = (rowsFromTab: CredentialRow[]) => {
		const own = profile && registeredProviders.get(profile.id);
		// Stock groups the named Claude API keys under the Anthropic credential row.
		const credentials = own
			? rowsFromTab.filter(
					row =>
						own.has(row.providerId) ||
						(row.providerId === "anthropic" && profile?.ompProviders?.some(isClaudeKeyProvider)),
				)
			: rowsFromTab;
		const heading = (key: string) => (key === "omp" ? t("providers.other.title") : accountProviderName(key));
		const grouped = groupAccountsByProvider(
			accounts,
			entries,
			profile && {
				accountId: profile.id,
				providers: credentials.map(item => item.providerId),
			},
		);
		const rows = new Map<string, CredentialRow[]>();
		for (const credential of credentials) {
			const key = accountListProvider({ kind: "omp" }, credential.providerId);
			const existing = rows.get(key);
			if (existing) existing.push(credential);
			else rows.set(key, [credential]);
			if (!grouped.has(key)) grouped.set(key, new Map());
		}
		return (
			<div id="settings-accounts-list">
				{(error || rotationError) && (
					<AccountTargetNotice name={deviceName ?? device} error={error ?? rotationError} retry={retry} />
				)}

				<SettingsSection>
					<SettingsRow
						id="settings-account-rotation"
						label={t("accounts.rotation.label")}
						control={
							<SegmentedChoice
								aria-label={t("accounts.rotation.label")}
								disabled={!canSave}
								fit="content"
								onChange={async rotationStrategy => {
									const result = await save({
										...config,
										rotateOnUsageLimit: true,
										rotationStrategy,
									});
									if (!result.ok)
										toastError({
											title: t("orchestration.error.saveFailed"),
											error: result.error ?? "",
										});
								}}
								optionAttr="data-account-rotation-strategy"
								options={ROTATION_STRATEGIES.map(strategy => ({
									value: strategy,
									label: t(`providers.rotation.${strategy}`),
								}))}
								value={rotationLoaded ? parseAccountRotationPref(config.rotationStrategy) : null}
							/>
						}
					/>
				</SettingsSection>

				{!loaded && !error ? (
					<SkeletonRows className="py-2" label={t("accounts.loading")} widths={[60, 48, 56]} />
				) : grouped.size === 0 ? (
					!error && (
						<div>
							<EmptyState
								actions={
									<Button
										data-add-account-empty-cta
										icon={<UserPlus />}
										onClick={() => setWizardOpen(true)}
										variant="secondary"
									>
										{t("accounts.add")}
									</Button>
								}
								size="md"
								title={t("accounts.empty.title")}
							/>
						</div>
					)
				) : (
					<div className="settings-group-stack flex flex-col gap-3 py-2">
						{[...grouped]
							.sort(([a], [b]) => compareProviderNames(heading(a), heading(b)) || compareProviderNames(a, b))
							.map(([key, members]) => {
								const provider = {
									id: key,
									name: heading(key),
								};
								const scopedEntries = entries
									?.filter(entry => accountListProvider(entry.backend, entry.provider) === key)
									.sort(compareUsageAccounts);
								const cards = Array.from(members, ([account, routes]) => {
									const display = accountCardIdentity(account, routes, key, accounts, t);
									return { account, routes, display, name: display.name, id: account.id };
								}).sort(compareAccounts);
								return (
									<SettingsSection
										list
										groupId={key}
										title={
											<span className="flex items-center gap-2 font-medium text-(--sc-text-secondary)">
												<ProviderMark provider={provider} className="size-4" />
												{provider.name}
											</span>
										}
										key={key}
									>
										<div className="divide-y divide-(--sc-line)">
											{cards.map(({ account, routes, display }) => (
												<AccountCard
													display={display}
													account={account}
													provider={key}
													routes={routes}
													usage={{
														entries: scopedEntries,
														accounts,
														device,
														rotate: true,
													}}
													busy={busyId === account.id}
													key={account.id}
													onRemove={handleRemove}
													onToggleEnabled={handleToggleEnabled}
													onReauthenticate={account => {
														setRenew(account);
														setWizardOpen(true);
													}}
													onVerify={handleVerify}
												/>
											))}
											{rows.has(key) && (
												<ul
													aria-label={provider.name}
													className="[&_[data-provider-accounts]>li>div]:pl-0"
													data-provider-list
												>
													{rows.get(key)?.map(item => item.row)}
												</ul>
											)}
										</div>
									</SettingsSection>
								);
							})}
					</div>
				)}
			</div>
		);
	};
	return (
		<div className="settings-group-stack flex flex-col gap-6" data-accounts-section="true" id="settings-accounts">
			{showOmpProviders ? (
				<ProvidersSection
					key={profile?.id}
					accountList={accountsApiAvailable ? { actions, render: renderAccounts } : null}
					accountId={profile?.id}
					sub={sub}
					onChanged={() => load(true)}
				/>
			) : (
				<SettingsSection
					id="settings-models-accounts"
					actions={accounts.length > 0 ? actions() : undefined}
					title={t("accounts.section.title")}
				>
					{renderAccounts([])}
				</SettingsSection>
			)}

			{sub === "providers" && <OwnedSchemaSettings section="accounts" />}
			{sub === "reset-passes" && (
				<div id="settings-models-reset-passes">
					<OwnedSchemaSettings resetPolicies section="accounts" />
				</div>
			)}
			<AddAccountModal
				accountsStore={useAccountsStore}
				renew={renew}
				device={device}
				deviceName={device ? (deviceName ?? device) : undefined}
				onAdded={() => {
					void reloadOrchestration(true);
					// The tab that waited for this account starts on it now: its omp reads the account's live models.
					if (!device)
						void import("../../../lib/bind-waiting-tab")
							.then(({ bindWaitingTab }) => bindWaitingTab(useTabsStore.getState().activeTabId))
							.catch(() => undefined);
				}}
				onClose={() => {
					setWizardOpen(false);
					setRenew(null);
				}}
				open={wizardOpen}
			/>
		</div>
	);
}
