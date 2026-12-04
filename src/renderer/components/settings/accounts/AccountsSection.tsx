/**
 * Settings › Accounts (`계정`): dedicated Account-First 1:N multi-account registry.
 *
 * Hard invariants:
 * - Fresh install with 0 accounts renders a clean empty state with `+ 계정 추가` CTA
 *   (NEVER fabricates a `"System default"` row).
 * - Accounts are grouped by runtime kind (`CLI 도구` / `직접 API` / `OMP`).
 * - When an OMP account is registered (or in legacy OMP-only test harnesses without
 *   the accounts API), OMP's provider/quota/rotation/custom-endpoint tools stay accessible.
 */

import { Plus, RefreshCw, UserPlus } from "lucide-react";
import { useEffect, useState } from "react";
import {
	groupAccountsByRuntimeKind,
	hasMultipleAccountsForBackend,
	type RegisteredAccount,
} from "../../../../shared/accounts";
import type { UsageEntry } from "../../../../shared/usage-overview";
import { useUsageOverviewFeed } from "../../../hooks/use-usage-overview";
import { useT } from "../../../lib/i18n";
import { pollWhileVisible } from "../../../lib/visible-poll";
import * as accountOps from "../../../stores/account-ops";
import { hasAccountsApi, registerAccountOps } from "../../../stores/accounts";
import { registerOrchestrationOps } from "../../../stores/orchestration";
import { refreshAccountModels } from "../../../stores/refresh-account-models";
import { useTabsStore } from "../../../stores/tabs";
import { toast, toastError } from "../../../stores/toast";
import { useUsageOverviewStore } from "../../../stores/usage-overview";
import { Banner, Button, Card, EmptyState, IconButton, SkeletonRows, Switch } from "../../common";
import { AccountTargetNotice, type AccountTargetProps, useAccountTarget } from "../accounts/account-target";
import { OwnedSchemaSettings } from "../OwnedSchemaSettings";
import { ProvidersSection } from "../providers/ProvidersSection";
import { SettingsSection } from "../SettingsLayout";
import { AccountCard } from "./AccountCard";
import { AddAccountModal } from "./AddAccountModal";
import { CliToolsBlock } from "./CliToolsBlock";

registerAccountOps(accountOps);
registerOrchestrationOps(accountOps);

const KIND_TITLE_KEY = {
	provider_cli: "accounts.kind.providerCli",
	direct_api: "accounts.kind.directApi",
	omp: "accounts.kind.omp",
} as const;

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
	const canSave = useOrchestrationStore(state => state.loaded && !state.saving);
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

	const handleRename = async (account: RegisteredAccount, label: string) => {
		setBusyId(account.id);
		try {
			const res = await updateAccount({ id: account.id, label });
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
				toast({ variant: "success", message: t("accounts.verified", { label: account.label }) });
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
				toast({
					variant: "info",
					title: t("accounts.removed", { label: account.label }),
					message:
						clearedCount > 0
							? t("accounts.removedClearedRoles", { count: clearedCount })
							: t("accounts.removed", { label: account.label }),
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

	const grouped = groupAccountsByRuntimeKind(accounts).filter(group => group.accounts.length > 0);
	const hasOmpAccount = accounts.some(account => account.kind === "omp");
	// In legacy OMP-only test harnesses where `window.omp.accounts` is absent, show the OMP ProvidersSection directly.
	const showOmpProviders = hasOmpAccount || (!device && !accountsApiAvailable);

	if (device && (!window.omp.accountTarget || error || !loaded))
		return <AccountTargetNotice name={deviceName ?? device} error={error} retry={() => void load(true)} />;

	return (
		<div className="flex flex-col gap-6" data-accounts-section="true" id="settings-accounts">
			{accountsApiAvailable && (
				<SettingsSection
					actions={
						<>
							{targetApi && accounts.some(a => a.enabled) && (
								<IconButton
									icon={<RefreshCw />}
									label={t("modelPicker.refresh")}
									loading={refreshing}
									onClick={() => {
										setRefreshing(true);
										void refreshAccountModels(useAccountsStore.getState(), targetApi)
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
								variant="primary"
							>
								{t("accounts.add")}
							</Button>
						</>
					}
					description={t("accounts.section.description")}
					id="settings-accounts-list"
					title={t("accounts.section.title")}
				>
					{error && (
						<Banner
							actions={
								<Button onClick={() => void load(true)} size="sm" variant="secondary">
									{t("common.retry")}
								</Button>
							}
							live
							variant="danger"
						>
							{error}
						</Banner>
					)}

					{loading && !loaded ? (
						<SkeletonRows className="py-2" label={t("accounts.loading")} widths={[60, 48, 56]} />
					) : accounts.length === 0 ? (
						<Card padding="md" radius="lg">
							<EmptyState
								actions={
									<Button
										data-add-account-empty-cta
										icon={<UserPlus />}
										onClick={() => setWizardOpen(true)}
										variant="primary"
									>
										{t("accounts.add")}
									</Button>
								}
								description={t("accounts.empty.description")}
								size="md"
								title={t("accounts.empty.title")}
							/>
						</Card>
					) : (
						<div className="flex flex-col gap-4">
							{accounts.some(account => hasMultipleAccountsForBackend(accounts, account.backend)) && (
								<label className="flex items-center justify-between gap-2">
									{t("accounts.rotation.onLimit")}
									<Switch
										checked={config.rotateOnUsageLimit === true}
										disabled={!canSave}
										aria-label={t("accounts.rotation.onLimit")}
										onCheckedChange={async rotateOnUsageLimit => {
											const result = await save({ ...config, rotateOnUsageLimit });
											if (!result.ok)
												toastError({
													title: t("orchestration.error.saveFailed"),
													error: result.error ?? "",
												});
										}}
									/>
								</label>
							)}
							{grouped.map(group => (
								<div className="flex flex-col gap-1.5" data-account-group={group.kind} key={group.kind}>
									<h3 className="px-1 text-sc-xs font-medium text-(--sc-text-subtle)">
										{t(KIND_TITLE_KEY[group.kind])}
									</h3>
									<Card className="divide-y divide-(--sc-divider)" padding="none" radius="lg">
										{group.accounts.map(account => (
											<AccountCard
												account={account}
												usage={{ entries, accounts, device, rotate: config.rotateOnUsageLimit === true }}
												busy={busyId === account.id}
												disambiguate={hasMultipleAccountsForBackend(accounts, account.backend)}
												key={account.id}
												onRemove={handleRemove}
												onRename={handleRename}
												onToggleEnabled={handleToggleEnabled}
												onReauthenticate={account => {
													setRenew(account);
													setWizardOpen(true);
												}}
												onVerify={handleVerify}
											/>
										))}
									</Card>
								</div>
							))}
						</div>
					)}
				</SettingsSection>
			)}

			{accountsApiAvailable && !device && window.omp?.cliTools && <CliToolsBlock />}

			{showOmpProviders && (
				<div data-omp-providers-section="true">
					<ProvidersSection
						advancedSettings={
							<>
								<OwnedSchemaSettings section="accounts" />
								<div id="settings-models-reset-passes">
									<OwnedSchemaSettings resetPolicies section="accounts" />
								</div>
							</>
						}
					/>
				</div>
			)}

			<AddAccountModal
				accountsStore={useAccountsStore}
				renew={renew}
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
