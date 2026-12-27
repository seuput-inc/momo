import { ChevronDown, ChevronRight, Plus, Trash2 } from "lucide-react";
import { useEffect, useId, useMemo, useState } from "react";
import {
	accountDisplayIdentity,
	enabledAccounts,
	type RegisteredAccount,
	roleModelEffort,
	roleModelKey,
	uniqueRoleModels,
} from "../../../../shared/accounts";
import {
	type AccountModelRef,
	accountModelRefKey,
	FALLBACK_TRIGGERS,
	type FallbackConfig,
	type FallbackTrigger,
} from "../../../../shared/orchestration";
import { useShellMode } from "../../../hooks/use-shell-mode";
import { cx } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { effortLabel } from "../../../lib/thinking-label";
import * as accountOps from "../../../stores/account-ops";
import { hasAccountsApi, registerAccountOps } from "../../../stores/accounts";
import { registerOrchestrationOps } from "../../../stores/orchestration";
import { useFocusedTabDevice } from "../../../stores/remote";
import { toastError } from "../../../stores/toast";
import { useUiStore } from "../../../stores/ui";
import { pageMayUse } from "../../../web/runtime";
import { BackendMark } from "../../agent-backends/BackendMark";
import { Badge, Button, Collapse, DisclosureButton, LinkButton, SkeletonRows, Switch } from "../../common";
import { AccountModelSelect } from "../accounts/AccountModelSelect";
import { AccountTargetNotice, type AccountTargetProps, useAccountTarget } from "../accounts/account-target";
import { FallbackModelsSection } from "../FallbackModelsSection";
import { ModelCompareSection } from "../ModelCompareSection";
import { ModelRolesSection } from "../ModelRolesSection";
import { ModelSetupEntry } from "../model-setup/ModelSetupEntry";
import { SchemaSection } from "../SchemaField";
import { SettingsAdvanced, SettingsSection } from "../SettingsLayout";
import { moveListItem, OrderedItemControls } from "../shared";
import { OrchestrationRolesCard } from "./OrchestrationRolesCard";

registerAccountOps(accountOps);
registerOrchestrationOps(accountOps);

const DEFAULT_PATHS = ["defaultThinkingLevel"] as const;
const TRIGGER_LABEL_KEYS: Readonly<Record<FallbackTrigger, string>> = {
	rate_limit: "orchestration.fallback.trigger.rateLimit",
	quota_exhausted: "orchestration.fallback.trigger.quotaExhausted",
	auth_error: "orchestration.fallback.trigger.authError",
	overloaded: "orchestration.fallback.trigger.overloaded",
	unavailable: "orchestration.fallback.trigger.unavailable",
};
// The home repo curator uses its own pool and falls back to local rules. No failover chain can opt it into AI.
const OVERRIDE_ROLES = [
	{ key: "defaultCoordinator", labelKey: "orchestration.role.coordinator.title" },
	{ key: "worker", labelKey: "orchestration.role.worker.title" },
	{ key: "review", labelKey: "orchestration.role.review.title" },
	{ key: "design", labelKey: "orchestration.role.design.title" },
	{ key: "fastHelper", labelKey: "orchestration.role.fastHelper.title" },
	{ key: "image", labelKey: "orchestration.role.image.title" },
] as const;

function ChainEditor({
	accounts,
	device,
	chain: savedChain,
	disabled,
	onChange,
	emptyHint,
	addAriaLabel,
}: {
	accounts: readonly RegisteredAccount[];
	device?: string;
	chain: readonly AccountModelRef[];
	disabled: boolean;
	onChange: (next: AccountModelRef[]) => void;
	emptyHint?: string;
	addAriaLabel: string;
}) {
	const t = useT();
	const phone = useShellMode() === "phone";
	const [pendingRef, setPendingRef] = useState<AccountModelRef | null>(null);
	const accountById = useMemo(() => new Map(accounts.map(account => [account.id, account])), [accounts]);
	const chain = useMemo(() => uniqueRoleModels(accounts, savedChain), [accounts, savedChain]);
	const existingKeys = useMemo(() => new Set(chain.map(ref => roleModelKey(accounts, ref))), [accounts, chain]);

	const addStep = () => {
		if (!pendingRef || existingKeys.has(roleModelKey(accounts, pendingRef))) return;
		onChange([...chain, pendingRef]);
		setPendingRef(null);
	};

	return (
		<div className="flex flex-col gap-2">
			{chain.length === 0 ? (
				emptyHint && <p className="px-1 text-sc-xs text-(--sc-text-muted)">{emptyHint}</p>
			) : (
				<div className="flex flex-col divide-y divide-(--sc-line) rounded-(--sc-radius-md) border border-(--sc-line-strong) bg-(--sc-surface-sidebar)">
					{chain.map((ref, index) => {
						const account = accountById.get(ref.accountId);
						const { model, effort } = roleModelEffort(accounts, ref);
						return (
							<div
								className={cx("flex items-center py-2", phone ? "gap-1.5 px-2" : "gap-2.5 px-3")}
								data-fallback-step={index}
								key={accountModelRefKey(ref)}
							>
								<Badge variant="default">{index + 1}</Badge>
								{account && (
									<BackendMark
										backend={account.backend}
										subProvider={ref.subProvider ?? model?.subProvider ?? model?.provider}
										className="size-4 shrink-0"
									/>
								)}
								<div className="min-w-0 flex-1">
									<div className="text-sc-sm font-medium break-words text-(--sc-text)">
										{account ? accountDisplayIdentity(account, accounts, t) : ref.accountId}
										<span className="block font-normal text-(--sc-text-muted)">
											{model?.name ?? ref.modelId}
										</span>
									</div>
								</div>
								{effort && (
									<Badge data-fallback-effort={effort} variant="default">
										{effortLabel(t, effort)}
									</Badge>
								)}
								<OrderedItemControls
									disabled={disabled}
									index={index}
									length={chain.length}
									moveDownLabel={t("orchestration.fallback.moveDown")}
									moveUpLabel={t("orchestration.fallback.moveUp")}
									onMoveDown={() => onChange(moveListItem(chain, index, 1))}
									onMoveUp={() => onChange(moveListItem(chain, index, -1))}
									onRemove={() => onChange(chain.filter((_, i) => i !== index))}
									removeIcon={<Trash2 />}
									removeLabel={t("orchestration.fallback.removeStep")}
									removeTone="danger"
									variant="ghost"
								/>
							</div>
						);
					})}
				</div>
			)}

			<div className="flex flex-wrap items-center gap-2">
				<div className="min-w-0 flex-1">
					<AccountModelSelect
						accounts={accounts}
						ariaLabel={addAriaLabel}
						device={device}
						disabled={disabled}
						excludeKeys={existingKeys}
						onChange={setPendingRef}
						placeholder={t("orchestration.fallback.pickStep")}
						value={pendingRef}
					/>
				</div>
				<Button
					data-fallback-add-step
					disabled={disabled || !pendingRef}
					icon={<Plus />}
					onClick={addStep}
					size="sm"
					variant="secondary"
				>
					{t("orchestration.fallback.addStep")}
				</Button>
			</div>
		</div>
	);
}

function OrchestrationFallbackCard({
	accounts,
	device,
	fallback,
	saving = false,
	onToggleEnabled,
	onToggleTrigger,
	onChangeDefaultChain,
	onChangeRoleChain,
}: {
	accounts: readonly RegisteredAccount[];
	device?: string;
	fallback: FallbackConfig;
	saving?: boolean;
	onToggleEnabled: (enabled: boolean) => Promise<void>;
	onToggleTrigger: (trigger: FallbackTrigger) => Promise<void>;
	onChangeDefaultChain: (chain: AccountModelRef[]) => Promise<void>;
	onChangeRoleChain: (role: string, chain: AccountModelRef[]) => Promise<void>;
}) {
	const t = useT();
	const activeAccounts = useMemo(() => enabledAccounts(accounts), [accounts]);
	const [overridesOpen, setOverridesOpen] = useState(Object.keys(fallback.roleChains).length > 0);

	return (
		<div className="flex flex-col gap-3" data-orchestration-fallback="true">
			<div className="flex flex-col gap-3 py-2">
				<div className="flex items-center justify-between gap-3">
					<span className="min-w-0 flex-1 text-sc-md font-medium text-(--sc-text)">
						{t("orchestration.fallback.enableTitle")}
					</span>
					<Switch
						aria-label={t("orchestration.fallback.enableTitle")}
						checked={fallback.enabled}
						disabled={saving || activeAccounts.length === 0}
						onCheckedChange={checked => void onToggleEnabled(checked)}
					/>
				</div>

				<div className="flex flex-col gap-1.5 border-t border-(--sc-line) pt-3">
					<span className="text-sc-xs font-medium text-(--sc-text-secondary)">
						{t("orchestration.fallback.triggersTitle")}
					</span>
					<div className="flex flex-wrap gap-1.5">
						{FALLBACK_TRIGGERS.filter(tr => tr !== "quota_exhausted" && tr !== "rate_limit").map(trigger => {
							const active = fallback.triggers.includes(trigger);
							return (
								<Button
									aria-pressed={active}
									data-fallback-trigger={trigger}
									disabled={saving || !fallback.enabled}
									key={trigger}
									onClick={() => void onToggleTrigger(trigger)}
									size="sm"
									variant={active ? "primary" : "secondary"}
								>
									{t(TRIGGER_LABEL_KEYS[trigger])}
								</Button>
							);
						})}
					</div>
				</div>

				<div className="flex flex-col gap-2 border-t border-(--sc-line) pt-3">
					<span className="text-sc-xs font-medium text-(--sc-text-secondary)">
						{t("orchestration.fallback.defaultChainTitle")}
					</span>
					<ChainEditor
						accounts={activeAccounts}
						addAriaLabel={t("orchestration.fallback.defaultChainTitle")}
						chain={fallback.defaultChain}
						device={device}
						disabled={saving || activeAccounts.length === 0}
						onChange={next => void onChangeDefaultChain(next)}
					/>
				</div>
			</div>

			{activeAccounts.length > 0 && (
				<div className="flex flex-col gap-2">
					<DisclosureButton
						className="self-start"
						data-orchestration-role-overrides-toggle
						inline
						onToggle={() => setOverridesOpen(prev => !prev)}
						open={overridesOpen}
					>
						{t("orchestration.fallback.roleOverridesToggle")}
					</DisclosureButton>
					<Collapse open={overridesOpen}>
						<div className="flex flex-col gap-3 py-2">
							{OVERRIDE_ROLES.map(role => (
								<div className="flex flex-col gap-1.5" data-role-fallback-chain={role.key} key={role.key}>
									<span className="text-sc-xs font-medium text-(--sc-text-secondary)">{t(role.labelKey)}</span>
									<ChainEditor
										accounts={activeAccounts}
										addAriaLabel={t(role.labelKey)}
										chain={fallback.roleChains[role.key] ?? []}
										device={device}
										disabled={saving}
										emptyHint={t("orchestration.fallback.usesDefaultChain")}
										onChange={next => void onChangeRoleChain(role.key, next)}
									/>
								</div>
							))}
						</div>
					</Collapse>
				</div>
			)}
		</div>
	);
}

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

	// These controls use the focused tab's RPC. Never show them for another registry.
	const focusedDevice = useFocusedTabDevice();
	const showOmpAdvanced =
		device === focusedDevice && (!accountsApiAvailable || accounts.some(account => account.kind === "omp"));
	const runSave = async (action: Promise<{ ok: boolean; error?: string | null }>) => {
		const res = await action;
		if (!res.ok) toastError({ title: t("orchestration.error.saveFailed"), error: res.error ?? "" });
	};

	if (accountsError || (device && (!window.omp.accountTarget || error || !loaded || !accountsLoaded)))
		return (
			<AccountTargetNotice
				error={error || accountsError}
				name={deviceName ?? device}
				retry={() => {
					void loadAccounts(true);
					void loadOrchestration(true);
				}}
			/>
		);

	// They read and write through the focused tab's omp, so they show for the computer running it.
	const tabControls =
		device !== focusedDevice ? null : (
			<>
				<FallbackModelsSection />
				<SchemaSection id="settings-models-defaults" paths={DEFAULT_PATHS} title={t("settings.models.defaults")} />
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
					id="settings-orchestration-compare"
					title={t("settings.models.compare")}
				>
					<div id={compareId}>
						{compareOpen && <ModelCompareSection onOpenBenchmark={() => useUiStore.getState().openBenchmark()} />}
					</div>
				</SettingsSection>
			</>
		);

	const ompAdvanced = showOmpAdvanced ? (
		<>
			<ModelSetupEntry />
			<ModelRolesSection />
			{tabControls}
		</>
	) : null;

	const disabled = saving || loading || !loaded || !accountsLoaded || Boolean(error) || !pageMayUse("settings-write");
	return (
		<div
			className="settings-group-stack flex flex-col gap-6"
			data-orchestration-section="true"
			id="settings-orchestration"
		>
			{accountsApiAvailable && (
				<>
					{error && <AccountTargetNotice error={error} retry={() => void loadOrchestration(true)} />}

					{(loading && !loaded) || !accountsLoaded ? (
						<SkeletonRows className="py-2" label={t("orchestration.loading")} widths={[60, 52, 64]} />
					) : (
						<>
							<SettingsSection id="settings-orchestration-roles" title={t("orchestration.roles.title")}>
								<OrchestrationRolesCard
									accounts={accounts}
									config={config}
									device={device}
									onChangeRole={(role, ref) => runSave(setRole(role, ref))}
									saving={disabled}
								/>
							</SettingsSection>

							<SettingsSection
								actions={
									<LinkButton onClick={() => useUiStore.getState().openAccounts()}>
										{t("orchestration.accountRotation")}{" "}
										<ChevronRight aria-hidden className="inline size-(--sc-icon-sm)" />
									</LinkButton>
								}
								id="settings-orchestration-fallback"
								title={t("orchestration.fallback.title")}
							>
								<OrchestrationFallbackCard
									accounts={accounts}
									device={device}
									fallback={config.fallback}
									onChangeDefaultChain={chain => runSave(setDefaultFallbackChain(chain))}
									onChangeRoleChain={(role, chain) => runSave(setRoleFallbackChain(role, chain))}
									onToggleEnabled={enabled => runSave(setFallbackEnabled(enabled))}
									onToggleTrigger={trigger => runSave(toggleFallbackTrigger(trigger))}
									saving={disabled}
								/>
							</SettingsSection>
						</>
					)}
				</>
			)}

			{ompAdvanced && (accountsApiAvailable ? <SettingsAdvanced>{ompAdvanced}</SettingsAdvanced> : ompAdvanced)}
		</div>
	);
}
