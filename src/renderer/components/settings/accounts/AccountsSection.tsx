/**
 * Settings › Accounts (`계정`): dedicated Account-First 1:N multi-account registry.
 *
 * Hard invariants:
 * - Fresh install with 0 accounts renders a clean empty state with `+ 계정 추가` CTA
 *   (NEVER fabricates a `"System default"` row).
 * - Accounts are grouped by provider.
 * - When an OMP account is registered (or in legacy OMP-only test harnesses without
 *   the accounts API), OMP's provider/quota/rotation/custom-endpoint tools stay accessible.
 */

import { Plus, RefreshCw, UserPlus } from "lucide-react";
import { useEffect, useState } from "react";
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
import { useTabsStore } from "../../../stores/tabs";
import { toast, toastError } from "../../../stores/toast";
import { useUsageOverviewStore } from "../../../stores/usage-overview";
import { Button, EmptyState, IconButton, SegmentedChoice, SkeletonRows } from "../../common";
import { AccountTargetNotice, type AccountTargetProps, useAccountTarget } from "../accounts/account-target";
import { OwnedSchemaSettings } from "../OwnedSchemaSettings";
import { ProviderMark } from "../providers/ProviderMark";
import { type CredentialRow, ProvidersSection } from "../providers/ProvidersSection";
import { compareProviderNames, providerBrand } from "../providers/provider-marks";
import { SettingsRow, SettingsSection } from "../SettingsLayout";
import { AccountCard } from "./AccountCard";
import { AddAccountModal } from "./AddAccountModal";

registerAccountOps(accountOps);
registerOrchestrationOps(accountOps);

function providerName(id: string): string {
	if (id === "google-vertex") return "Vertex AI";
	if (id === "antigravity-cli") return "Antigravity";
	if (id === "openai_compatible") return "OpenAI-Compatible";
	if (id === "generic_pty") return "PTY";
	const brand = providerBrand({ id, name: id });
	return brand.mark === id || ["google", "openai", "anthropic"].includes(id) ? brand.company : id;
}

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
	const localEntries = useUsageOverviewStore(state => state.overview?.entries);
	const [remote, setRemote] = useState<{ device: string; entries: UsageEntry[] }>();
	useEffect(() => {
		if (!device || !usageOverview) return;
		let live = true,
			pending = false;
		async function read() {
			if (pending) return;
			pending = true;
			try {
				// The paired computer's core reads its CLI accounts itself (paced per account), then answers; never one whose
				// usage was turned off here.
				const exclude = useUsageOverviewStore.getState().hidden;
				const result = usageRefresh
					? await usageRefresh({ exclude }).catch(() => usageOverview!())
					: await usageOverview!();
				if (live) setRemote({ device: device!, entries: result.entries });
			} catch {
				if (live) setRemote(undefined);
			} finally {
				pending = false;
			}
		}
		void read();
		const stop = pollWhileVisible(() => void read(), 60_000);
		return () => {
			live = false;
			stop();
		};
	}, [device, usageOverview, usageRefresh]);
	const entries = device ? (remote?.device === device ? remote.entries : undefined) : localEntries;
	const accounts = useAccountsStore(state => state.accounts);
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
	useUsageOverviewFeed(!device && accounts.length > 0 && Boolean(window.omp?.usage?.overview));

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

	const selectedAccountId = useModelStore(state => state.accountId);
	const profile = accounts.find(
		account =>
			account.kind === "omp" &&
			(selectedAccountId
				? account.id === selectedAccountId
				: account.storage.kind === "omp_profile" && !account.storage.isolated),
	);
	const hasOmpAccount = accounts.some(account => account.kind === "omp");
	// In legacy OMP-only test harnesses where `window.omp.accounts` is absent, show the OMP ProvidersSection directly.
	const showOmpProviders = hasOmpAccount || (!device && !accountsApiAvailable);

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
						void Promise.all([refreshAccountModels(useAccountsStore.getState(), targetApi), refreshProviders?.()])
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
	const renderAccounts = (credentials: CredentialRow[]) => {
		const heading = (key: string) => (key === "omp" ? t("providers.other.title") : providerName(key));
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
			if (!grouped.has(key)) grouped.set(key, []);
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
								const scopedEntries = entries?.filter(
									entry => accountListProvider(entry.backend, entry.provider) === key,
								);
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
											{members
												.sort(
													(a, b) =>
														compareProviderNames(
															accountDisplayIdentity(a, accounts, t),
															accountDisplayIdentity(b, accounts, t),
														) || compareProviderNames(a.id, b.id),
												)
												.map(account => (
													<AccountCard
														account={account}
														provider={key}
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
					accountList={accountsApiAvailable ? { actions, render: renderAccounts } : undefined}
					advancedSettings={
						<>
							<OwnedSchemaSettings section="accounts" />
							<div id="settings-models-reset-passes">
								<OwnedSchemaSettings resetPolicies section="accounts" />
							</div>
						</>
					}
				/>
			) : (
				<SettingsSection actions={accounts.length > 0 ? actions() : undefined} title={t("accounts.section.title")}>
					{renderAccounts([])}
				</SettingsSection>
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
