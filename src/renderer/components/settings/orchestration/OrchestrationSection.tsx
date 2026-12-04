/**
 * Settings › Orchestration (`오케스트레이션`): dedicated multi-account Role Assignment
 * and Cross-Account / Cross-Runtime Failover page.
 *
 * When an OMP account is registered (or in legacy OMP-only tests), OMP's specialty
 * role / fallback / thinking / compare sections remain accessible under Advanced.
 */

import { ChevronDown } from "lucide-react";
import { useEffect, useId, useState } from "react";
import { cx } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import * as accountOps from "../../../stores/account-ops";
import { hasAccountsApi, registerAccountOps } from "../../../stores/accounts";
import { registerOrchestrationOps } from "../../../stores/orchestration";
import { toastError } from "../../../stores/toast";
import { useUiStore } from "../../../stores/ui";
import { Banner, Button, SkeletonRows } from "../../common";
import { AccountTargetNotice, type AccountTargetProps, useAccountTarget } from "../accounts/account-target";
import { FallbackModelsSection } from "../FallbackModelsSection";
import { ModelCompareSection } from "../ModelCompareSection";
import { ModelRolesSection } from "../ModelRolesSection";
import { ModelSetupEntry } from "../model-setup/ModelSetupEntry";
import { SchemaSection } from "../SchemaField";
import { SettingsAdvanced, SettingsSection } from "../SettingsLayout";
import { OrchestrationFallbackCard } from "./OrchestrationFallbackCard";
import { OrchestrationRolesCard } from "./OrchestrationRolesCard";

registerAccountOps(accountOps);
registerOrchestrationOps(accountOps);

const DEFAULT_PATHS = ["defaultThinkingLevel"] as const;

export function OrchestrationSection({ sub, device, deviceName }: AccountTargetProps) {
	const { accountsStore: useAccountsStore, orchestrationStore: useOrchestrationStore } = useAccountTarget(device);
	const t = useT();
	const accountsApiAvailable = hasAccountsApi();
	const accountsLoaded = useAccountsStore(state => state.loaded);
	const accountsError = useAccountsStore(state => state.error);
	const accounts = useAccountsStore(state => state.accounts);
	const loadAccounts = useAccountsStore(state => state.load);
	const config = useOrchestrationStore(state => state.config);
	const loaded = useOrchestrationStore(state => state.loaded);
	const loading = useOrchestrationStore(state => state.loading);
	const saving = useOrchestrationStore(state => state.saving);
	const error = useOrchestrationStore(state => state.error);
	const loadOrchestration = useOrchestrationStore(state => state.load);
	const setRole = useOrchestrationStore(state => state.setRole);
	const setFallbackEnabled = useOrchestrationStore(state => state.setFallbackEnabled);
	const toggleFallbackTrigger = useOrchestrationStore(state => state.toggleFallbackTrigger);
	const setDefaultFallbackChain = useOrchestrationStore(state => state.setDefaultFallbackChain);
	const setRoleFallbackChain = useOrchestrationStore(state => state.setRoleFallbackChain);

	const compareId = useId();
	const [compareOpen, setCompareOpen] = useState(sub === "compare");

	useEffect(() => {
		if (accountsApiAvailable) {
			void loadAccounts(true, true);
			void loadOrchestration();
		}
	}, [accountsApiAvailable, loadAccounts, loadOrchestration]);

	useEffect(() => {
		if (sub === "compare") setCompareOpen(true);
	}, [sub]);

	const hasOmpAccount = accounts.some(account => account.kind === "omp");
	const showOmpAdvanced = !device && (!accountsApiAvailable || hasOmpAccount);

	const runSave = async (action: Promise<{ ok: boolean; error?: string | null }>) => {
		const res = await action;
		if (!res.ok) {
			toastError({ title: t("orchestration.error.saveFailed"), error: res.error ?? "" });
		}
	};

	if (device && (!window.omp.accountTarget || error || accountsError || !loaded || !accountsLoaded))
		return (
			<AccountTargetNotice
				name={deviceName ?? device}
				error={error || accountsError}
				retry={() => {
					void loadAccounts(true);
					void loadOrchestration(true);
				}}
			/>
		);

	return (
		<div className="flex flex-col gap-6" data-orchestration-section="true" id="settings-orchestration">
			{accountsApiAvailable && (
				<>
					{error && (
						<Banner
							actions={
								<Button onClick={() => void loadOrchestration(true)} size="sm" variant="secondary">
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
						<SkeletonRows className="py-2" label={t("orchestration.loading")} widths={[60, 52, 64]} />
					) : (
						<>
							<SettingsSection
								description={t("orchestration.roles.description")}
								id="settings-orchestration-roles"
								title={t("orchestration.roles.title")}
							>
								<OrchestrationRolesCard
									accounts={accounts}
									config={config}
									onChangeRole={(role, ref) => runSave(setRole(role, ref))}
									saving={saving || !loaded || Boolean(error)}
								/>
							</SettingsSection>

							<SettingsSection
								description={t("orchestration.fallback.description")}
								id="settings-orchestration-fallback"
								title={t("orchestration.fallback.title")}
							>
								{/* The label is a whole sentence: it wraps inside the column (a phone's 358 px) instead of a
								    nowrap line running 455 px past the page. */}
								<Button
									className="h-auto! min-h-(--sc-control-sm) max-w-full py-1 text-left whitespace-normal!"
									onClick={() => useUiStore.getState().openAccounts()}
									size="sm"
									variant="ghost"
								>
									{t("accounts.rotation.onLimit")}
								</Button>
								<OrchestrationFallbackCard
									accounts={accounts}
									fallback={config.fallback}
									onChangeDefaultChain={chain => runSave(setDefaultFallbackChain(chain))}
									onChangeRoleChain={(role, chain) => runSave(setRoleFallbackChain(role, chain))}
									onToggleEnabled={enabled => runSave(setFallbackEnabled(enabled))}
									onToggleTrigger={trigger => runSave(toggleFallbackTrigger(trigger))}
									saving={saving || !loaded || Boolean(error)}
								/>
							</SettingsSection>
						</>
					)}
				</>
			)}

			{showOmpAdvanced &&
				(accountsApiAvailable ? (
					<SettingsAdvanced>
						<ModelSetupEntry />
						<ModelRolesSection />
						<FallbackModelsSection />
						<SchemaSection
							id="settings-models-defaults"
							paths={DEFAULT_PATHS}
							title={t("settings.models.defaults")}
						/>
						<SettingsSection
							actions={
								<Button
									aria-controls={compareId}
									aria-expanded={compareOpen}
									icon={<ChevronDown className={cx("omp-disclosure-chevron", compareOpen && "rotate-180")} />}
									onClick={() => setCompareOpen(open => !open)}
									size="sm"
									variant="ghost"
								>
									{compareOpen ? t("settings.models.compareHide") : t("settings.models.compareShow")}
								</Button>
							}
							description={t("settings.models.compareDesc")}
							id="settings-models-compare"
							title={t("settings.models.compare")}
						>
							<div id={compareId}>
								{compareOpen && (
									<ModelCompareSection onOpenBenchmark={() => useUiStore.getState().openBenchmark()} />
								)}
							</div>
						</SettingsSection>
					</SettingsAdvanced>
				) : (
					<>
						<ModelSetupEntry />
						<ModelRolesSection />
						<FallbackModelsSection />
						<SchemaSection
							id="settings-models-defaults"
							paths={DEFAULT_PATHS}
							title={t("settings.models.defaults")}
						/>
						<SettingsSection
							actions={
								<Button
									aria-controls={compareId}
									aria-expanded={compareOpen}
									icon={<ChevronDown className={cx("omp-disclosure-chevron", compareOpen && "rotate-180")} />}
									onClick={() => setCompareOpen(open => !open)}
									size="sm"
									variant="ghost"
								>
									{compareOpen ? t("settings.models.compareHide") : t("settings.models.compareShow")}
								</Button>
							}
							description={t("settings.models.compareDesc")}
							id="settings-models-compare"
							title={t("settings.models.compare")}
						>
							<div id={compareId}>
								{compareOpen && (
									<ModelCompareSection onOpenBenchmark={() => useUiStore.getState().openBenchmark()} />
								)}
							</div>
						</SettingsSection>
					</>
				))}
		</div>
	);
}
