import { CircleDashed, FileCode2, KeyRound, LogOut, Pencil, Plus, RefreshCw, Trash2 } from "lucide-react";
import { type ReactNode, useCallback, useEffect, useId, useMemo, useState } from "react";
import { CLAUDE_API_URL, isClaudeKeyAccount } from "../../../../../resources/gui-bridge/claude-key-models";
import { accountListProvider } from "../../../../shared/account-provider";
import type { CustomProviderView } from "../../../../shared/ipc-types";
import type { ProviderAccountsResult, ProviderInfo } from "../../../../shared/rpc-types";
import { useUsage } from "../../../hooks/use-usage-reports";
import { useT } from "../../../lib/i18n";
import { claudeApiKeyLabel } from "../../../lib/model-provider-group";
import { useTabRpc } from "../../../lib/tab-rpc";
import { useModelStore } from "../../../stores/model";
import { useFocusedTabDevice } from "../../../stores/remote";
import { toast, toastError } from "../../../stores/toast";
import { useUiStore } from "../../../stores/ui";
import {
	Badge,
	Button,
	ConfirmDialog,
	type ContextMenuItem,
	IconButton,
	InlineNotice,
	ListRow,
	Spinner,
} from "../../common";
import { SettingsAdvanced, SettingsSection, SettingsSwitchRow } from "../SettingsLayout";
import { RetryNotice, runTabRpc, useBusyAction, useConfirm } from "../shared";
import { AccountPoolsEditor } from "./AccountPoolsEditor";
import { useProviderConnection } from "./ClaudeConnection";
import { ProviderGroupItem } from "./ConnectedRow";
import { CreditSpendRow } from "./CreditSpendRow";
import { CustomProviderForm } from "./CustomProviderForm";
import { ModelOverrides } from "./ModelOverrides";
import {
	type AccountRowLayout,
	accountRowLayout,
	ClaudeApiBilling,
	ProviderAccountRows,
	useProviderAccounts,
} from "./ProviderAccounts";
import { authLabel, type ProviderCatalog, unlistedCustomReason, useProviderCatalog } from "./ProviderList";
import { type ProviderLogin, ProviderLoginPanel } from "./ProviderLogin";
import { ProviderMark } from "./ProviderMark";
import { ProviderPicker } from "./ProviderPicker";
import { providerDiscoveryErrors } from "./provider-catalog";
import { buildProviderGroups, listsAccounts, type ProviderGroup, shortProviderName } from "./provider-groups";
import { modelCountLabel, refreshCatalogOrWarn, useDeviceSetting } from "./provider-helpers";
import { accountProviderName, accountRouteLabel } from "./provider-marks";
import { RotationModeControl } from "./RotationModeControl";

function focusTarget(container: HTMLElement | null | undefined, focusButton: boolean) {
	container?.scrollIntoView({ block: "center" });
	(focusButton ? (container?.querySelector<HTMLElement>("button") ?? container) : container)?.focus({
		preventScroll: true,
	});
}

function LocalEnginesRow({ device }: { device?: string }) {
	const t = useT();
	const { state, unavailable, save } = useDeviceSetting({
		device,
		read: dev => window.omp.localEngines.get(dev),
		write: (next: boolean, dev) => window.omp.localEngines.set(next, dev),
		saveErrorTitle: t("settings.saveFailed"),
	});
	if (unavailable) return null;
	return (
		<div data-local-engine-detect>
			<SettingsSwitchRow
				checked={state?.enabled ?? true}
				disabled={state === null}
				id="setting-models-localEngines"
				label={t("settings.models.localEngines")}
				onCheckedChange={save}
			/>
		</div>
	);
}

function ConnectedProviderRows(p: {
	group: ProviderGroup;
	embedded?: boolean;
	config: CustomProviderView | undefined;
	keyName: (id: string) => string;
	onEdit: (config: CustomProviderView) => void;
	onDelete: (config: CustomProviderView) => void;
	onConnect: (provider: ProviderInfo) => void;
	onLogout: (provider: ProviderInfo) => void;
	login: ProviderLogin;
	busyProvider: string | null;
	sidecarReady: boolean;
	layout: AccountRowLayout;
	revision: number;
	usagePolls: number;
	onChanged: () => Promise<unknown>;
	onAccounts: (providerId: string, result: ProviderAccountsResult | null) => void;
}) {
	const t = useT();
	const { provider } = p.group;
	const state = useProviderAccounts(provider.id, listsAccounts(provider) && p.sidecarReady, p.revision, p.usagePolls);
	const result = provider.authenticated ? state.result : null;
	useEffect(() => p.onAccounts(provider.id, result), [p.onAccounts, provider.id, result]);
	const backend = { kind: "omp" } as const;
	const route = accountRouteLabel(backend, provider.id);
	const showRoute = p.embedded && route !== accountProviderName(accountListProvider(backend, provider.id));
	if (p.group.kind === "accounts") {
		return (
			<ProviderAccountRows
				adding={p.login.state.running || p.login.busy}
				route={showRoute ? route : undefined}
				embedded={p.embedded}
				group={p.group}
				keyName={p.keyName}
				layout={p.layout}
				onAdd={() => void p.login.start(provider.id)}
				onChanged={p.onChanged}
				onDelete={p.onDelete}
				onEdit={p.onEdit}
				onSignOutAll={() => p.onLogout(provider)}
				sidecarReady={p.sidecarReady}
				state={state}
			/>
		);
	}
	const claudeApi = p.config?.baseUrl === CLAUDE_API_URL && p.config.api === "anthropic-messages";
	const menu: ContextMenuItem[] = [
		...(provider.loginAvailable
			? [
					{
						id: "credentials",
						label: t("providers.updateCredentials", { provider: p.group.shortName }),
						icon: KeyRound,
						disabled: !p.sidecarReady || p.login.busy,
						onSelect: () => p.onConnect(provider),
					},
				]
			: []),
		...(!p.config?.hasApiKey
			? [
					{
						id: "sign-out",
						label: t("providers.logout"),
						icon: LogOut,
						danger: true,
						disabled: !p.sidecarReady,
						onSelect: () => p.onLogout(provider),
					},
				]
			: []),
	];
	return (
		<ProviderGroupItem
			addDisabled={!p.sidecarReady || p.login.busy}
			after={claudeApi && p.config?.hasApiKey ? <ClaudeApiBilling /> : undefined}
			badges={
				<>
					<Badge data-account-connection>{provider.authKind === "oauth" ? "OMP" : "API"}</Badge>
					{provider.disabled && <Badge variant="warning">{t("providers.badge.disabled")}</Badge>}
				</>
			}
			busy={p.busyProvider === provider.id || (p.login.state.running && p.login.state.providerId === provider.id)}
			detail={[
				provider.account ?? authLabel(provider, t),
				provider.modelCount > 0 ? modelCountLabel(provider.modelCount, t) : null,
			]
				.filter(Boolean)
				.join(" · ")}
			detailTitle={provider.baseUrl}
			embedded={p.embedded}
			group={showRoute ? { ...p.group, shortName: route } : p.group}
			menu={menu}
			onAdd={claudeApi ? () => void p.login.start("anthropic") : undefined}
		/>
	);
}

function CustomEndpoints({
	catalog,
	busyProvider,
	onEdit,
	onDelete,
}: {
	catalog: ProviderCatalog;
	busyProvider: string | null;
	onEdit: (config: CustomProviderView) => void;
	onDelete: (config: CustomProviderView) => void;
}) {
	const t = useT();
	const device = useFocusedTabDevice();
	const openProviderConfig = useUiStore(state => state.openProviderConfig);
	const configs = catalog.customConfigs.filter(config => !config.builtin && !isClaudeKeyAccount(config));
	const listed = new Map(catalog.providers.map(provider => [provider.id, provider]));
	return (
		<SettingsSection
			actions={
				<>
					{device === undefined && (
						<Button
							icon={<FileCode2 />}
							onClick={() =>
								void window.omp.models
									.openConfig()
									.catch(cause => toastError({ title: t("providers.editConfig"), error: cause }))
							}
							size="sm"
							variant="ghost"
						>
							{t("providers.editConfig")}
						</Button>
					)}
					<Button
						data-custom-add
						icon={<Plus />}
						onClick={() => openProviderConfig()}
						size="sm"
						variant="secondary"
					>
						{t("providerList.addCustom")}
					</Button>
				</>
			}
			id="settings-models-custom"
			title={t("settings.models.custom")}
		>
			{catalog.configError && <InlineNotice title={catalog.configError} tone="warning" />}
			<LocalEnginesRow device={device} />
			{configs.length > 0 && (
				<ul>
					{configs.map(config => {
						const provider = listed.get(config.id);
						const description = [
							provider === undefined ? unlistedCustomReason(config, t) : modelCountLabel(provider.modelCount, t),
							config.baseUrl,
						]
							.filter(Boolean)
							.join(" · ");
						return (
							<li key={config.id}>
								<ListRow
									actions={
										busyProvider === config.id ? undefined : (
											<>
												<IconButton
													icon={<Pencil />}
													label={t("providers.editFor", { provider: config.id })}
													onClick={() => onEdit(config)}
													size="sm"
												/>
												<IconButton
													icon={<Trash2 />}
													label={t("providerCfg.list.deleteFor", { provider: config.id })}
													onClick={() => onDelete(config)}
													size="sm"
												/>
											</>
										)
									}
									description={description}
									leading={<ProviderMark neutral provider={{ id: config.id, name: config.id }} />}
									meta={
										busyProvider === config.id ? (
											<Spinner size="sm" spin />
										) : provider === undefined ? (
											<CircleDashed aria-hidden className="size-(--sc-icon-sm) text-(--sc-warning)" />
										) : undefined
									}
									onClick={() => onEdit(config)}
									rowProps={{ "data-custom-provider": config.id }}
									title={config.id}
								/>
							</li>
						);
					})}
				</ul>
			)}
		</SettingsSection>
	);
}

export interface CredentialRow {
	providerId: string;
	row: ReactNode;
}

export function ProvidersSection({
	pollMs = 2_500,
	advancedSettings,
	modelSettings,
	accountList,
}: {
	pollMs?: number;
	advancedSettings?: ReactNode;
	modelSettings?: ReactNode;
	/** Settings owns adding accounts through its dialog. A legacy host has no registry to embed. */
	accountList?: null | {
		actions: (refresh: () => Promise<unknown>) => ReactNode;
		render: (rows: CredentialRow[]) => ReactNode;
	};
}) {
	const t = useT();
	const tabRpc = useTabRpc();
	const device = useFocusedTabDevice();
	const pickerId = useId();
	const standalone = accountList === undefined;
	const catalog = useProviderCatalog({ pollMs });
	const discoveryStates = useModelStore(state => state.discoveryStates);
	const refreshProviders = useModelStore(state => state.refreshProviders);
	const providerForm = useUiStore(state => state.providerForm);
	const openProviderConfig = useUiStore(state => state.openProviderConfig);
	const closeProviderForm = useUiStore(state => state.closeProviderForm);
	const { busy: busyProvider, run: runProvider } = useBusyAction<string>();
	const logoutConfirm = useConfirm<ProviderInfo>();
	const deleteConfirm = useConfirm<CustomProviderView>();
	const [pickerOpen, setPickerOpen] = useState<boolean | null>(null);
	const [accountsRevision, setAccountsRevision] = useState(0);
	const [accountResults, setAccountResults] = useState<Record<string, ProviderAccountsResult | null>>({});
	const onAccounts = useCallback((providerId: string, result: ProviderAccountsResult | null) => {
		setAccountResults(previous =>
			previous[providerId] === result ? previous : { ...previous, [providerId]: result },
		);
	}, []);
	const rowLayout = useMemo(() => accountRowLayout(Object.values(accountResults)), [accountResults]);
	const { providers, load } = catalog;
	const usagePolls = useUsage(feed => feed.polls, !(providerForm && catalog.options) && providers.some(listsAccounts));

	const onConnected = useCallback(
		async (providerId: string) => {
			const before = providers.find(provider => provider.id === providerId);
			await load(true);
			setAccountsRevision(revision => revision + 1);
			if (!before?.authenticated) setPickerOpen(null);
			toast({
				variant: "success",
				message: t("providers.loginSuccess", { provider: before ? shortProviderName(before) : providerId }),
			});
		},
		[load, providers, t],
	);
	const { login, claudePanel, retryLogin } = useProviderConnection(onConnected);
	const [returnTo, setReturnTo] = useState<string | null>(null);
	const { customConfigs, loading: reloading } = catalog;

	useEffect(() => {
		if (providerForm || returnTo === null || reloading) return;
		if (returnTo && !customConfigs.some(config => config.id === returnTo)) return;
		const section = document.getElementById("settings-models-custom");
		const row = returnTo
			? Array.from(document.querySelectorAll<HTMLElement>("[data-custom-provider]")).find(
					item => item.dataset.customProvider === returnTo,
				)
			: section?.querySelector<HTMLElement>("[data-custom-add]");
		focusTarget(row, Boolean(returnTo));
		setReturnTo(null);
	}, [providerForm, returnTo, customConfigs, reloading]);

	const providerFocus = useUiStore(state => state.providerFocus);
	const clearProviderFocus = useUiStore(state => state.clearProviderFocus);
	useEffect(() => {
		if (!providerFocus || providerForm) return;
		if (providers.length === 0 && !catalog.error) return;
		const provider = providers.find(row => row.id === providerFocus.id);
		const folded = !(pickerOpen ?? !providers.some(row => row.authenticated));
		if (standalone && provider && !provider.authenticated && provider.loginAvailable && folded) {
			setPickerOpen(true);
			return;
		}
		const section = document.getElementById("settings-models-accounts");
		const card = Array.from(
			section?.querySelectorAll<HTMLElement>(
				"[data-provider-row], [data-custom-provider], [data-featured-provider], [data-provider-connect]",
			) ?? [],
		).find(
			item =>
				(item.dataset.providerRow ??
					item.dataset.customProvider ??
					item.dataset.featuredProvider ??
					item.dataset.providerConnect) === providerFocus.id,
		);
		const target = card ?? section?.querySelector<HTMLElement>("[data-add-account-button]");
		focusTarget(target ?? section, Boolean(target));
		clearProviderFocus();
	}, [providerFocus, providerForm, providers, catalog.error, pickerOpen, clearProviderFocus, standalone]);

	const logout = (provider: ProviderInfo) => {
		logoutConfirm.cancel();
		void runProvider(provider.id, async () => {
			const res = await runTabRpc(() => tabRpc.disconnectProvider(provider.id), t("providers.logoutFailed"));
			if (!res.ok) return;
			const fresh = await load(true);
			setAccountsRevision(revision => revision + 1);
			toast({
				variant: "success",
				message: t("providers.logoutSuccess", { provider: shortProviderName(provider) }),
			});
			if (fresh?.providers.some(row => row.id === provider.id && row.authenticated)) {
				toast({
					variant: "warning",
					message: t("providers.logoutKept", { provider: shortProviderName(provider) }),
				});
			}
		});
	};

	const deleteConfig = (config: CustomProviderView) =>
		void runProvider(config.id, async () => {
			try {
				await window.omp.models.deleteProvider(config.id, device);
				await refreshCatalogOrWarn(refreshProviders, t);
				toast({ variant: "success", message: t("providerCfg.toast.deleted", { id: config.id }) });
				deleteConfirm.cancel();
				await load();
			} catch (cause) {
				toastError({ title: t("providerCfg.toast.deleteFailed"), error: cause });
			}
		});

	if (providerForm && catalog.options) {
		return (
			<SettingsSection id="settings-models-custom">
				<CustomProviderForm
					editing={providerForm.edit}
					existing={catalog.customConfigs}
					key={providerForm.edit?.id ?? "new"}
					onCancel={() => {
						setReturnTo(providerForm.edit?.id ?? "");
						closeProviderForm();
					}}
					onSaved={providerId => {
						toast({ variant: "success", message: t("providerCfg.toast.saved", { id: providerId }) });
						setReturnTo(providerId);
						void load();
						closeProviderForm();
					}}
					options={catalog.options}
				/>
			</SettingsSection>
		);
	}

	const savedKeys = new Set(catalog.customConfigs.filter(isClaudeKeyAccount).map(config => config.id));
	const discoveryErrors = providerDiscoveryErrors(
		discoveryStates.filter(state => !savedKeys.has(state.provider)),
		t("providers.discoveryUnavailable"),
	);
	const groups = buildProviderGroups(providers, catalog.customConfigs);
	const connected = groups.map(group => group.provider);
	const configById = new Map(catalog.customConfigs.map(config => [config.id, config]));
	const providerNames = new Map(providers.map(provider => [provider.id, provider.name]));
	const showPicker = standalone && (pickerOpen ?? connected.length === 0);
	const loginProvider = providers.find(row => row.id === login.state.providerId);
	const loginName = loginProvider ? shortProviderName(loginProvider) : (login.state.providerId ?? "");

	const credentialRows = groups.map(group => ({
		providerId: group.provider.id,
		row: (
			<ConnectedProviderRows
				busyProvider={busyProvider}
				config={configById.get(group.provider.id)}
				embedded={Boolean(accountList)}
				group={group}
				key={group.provider.id}
				keyName={id => claudeApiKeyLabel(id, providerNames.get(id), t)}
				layout={rowLayout}
				login={login}
				onAccounts={onAccounts}
				onChanged={() => load(true)}
				onConnect={provider => void login.start(provider.id)}
				onDelete={deleteConfirm.ask}
				onEdit={openProviderConfig}
				onLogout={logoutConfirm.ask}
				revision={accountsRevision}
				sidecarReady={catalog.sidecarReady}
				usagePolls={usagePolls}
			/>
		),
	}));

	return (
		<>
			{claudePanel}
			<SettingsSection
				actions={
					accountList ? (
						accountList.actions(async () => {
							await load(true);
							setAccountsRevision(revision => revision + 1);
						})
					) : (
						<IconButton
							disabled={!catalog.sidecarReady}
							icon={<RefreshCw />}
							label={catalog.sidecarReady ? t("settings.models.providersRefresh") : t("providers.notConnected")}
							loading={catalog.loading}
							onClick={() => void load(true)}
							size="sm"
						/>
					)
				}
				id="settings-models-accounts"
				title={t(accountList ? "accounts.section.title" : "settings.models.providers")}
			>
				{catalog.error && (
					<RetryNotice
						detail={catalog.error}
						disabled={!catalog.sidecarReady}
						live
						onRetry={() => void load(true)}
						title={providers.length > 0 ? t("providers.stale") : t("providers.loadFailed")}
						tone="danger"
						variant="ghost"
					/>
				)}
				{!catalog.error && !catalog.sidecarReady && providers.length === 0 && (
					<InlineNotice title={t("providers.notConnected")} tone="pending" />
				)}
				{discoveryErrors.length > 0 && (
					<InlineNotice
						title={t("providers.discoveryFailed", { details: discoveryErrors.join("; ") })}
						tone="warning"
					/>
				)}
				{catalog.refreshPending && <InlineNotice title={t("providers.refreshPending")} tone="pending" />}

				{accountList
					? accountList.render(credentialRows)
					: connected.length > 0 && (
							<ul
								aria-label={t("providerList.section.connected")}
								className="flex flex-col divide-y divide-(--sc-line)"
								data-provider-list
							>
								{credentialRows.map(item => item.row)}
							</ul>
						)}
				{login.state.providerId !== null && (
					<div className="px-2.5 pt-1 pb-2" data-login-panel>
						<ProviderLoginPanel login={login} onRetry={retryLogin} providerName={loginName} />
					</div>
				)}

				{connected.some(
					provider => provider.authKind === "oauth" && provider.loginAvailable && provider.authenticated,
				) && (
					<div
						className="mx-2.5 my-2 border-t border-(--sc-line) pt-3"
						data-models-rotation="true"
						id="settings-models-rotation"
					>
						<RotationModeControl device={device} />
						<CreditSpendRow device={device} />
					</div>
				)}

				{standalone && connected.length > 0 && (
					<Button
						aria-controls={pickerId}
						aria-expanded={showPicker}
						className="mt-1"
						icon={<Plus />}
						onClick={() => setPickerOpen(!showPicker)}
						size="sm"
						variant="ghost"
					>
						{t("providers.add")}
					</Button>
				)}
				{showPicker && (
					<div className="mt-2" id={pickerId}>
						<ProviderPicker
							autoFocusSearch={pickerOpen === true}
							busyProvider={busyProvider}
							catalog={catalog}
							login={login}
							onAddCustom={() => openProviderConfig()}
						/>
					</div>
				)}

				<ConfirmDialog
					busy={logoutConfirm.target !== null && busyProvider === logoutConfirm.target.id}
					confirmLabel={t("providers.logoutConfirm")}
					consequence={t("providers.logoutWarning")}
					onCancel={logoutConfirm.cancel}
					onConfirm={() => logoutConfirm.confirm(logout)}
					open={logoutConfirm.target !== null}
					title={t("providers.logoutTitle", {
						provider: logoutConfirm.target ? shortProviderName(logoutConfirm.target) : "",
					})}
				>
					{t("providers.logoutBody", {
						provider: logoutConfirm.target ? shortProviderName(logoutConfirm.target) : "",
					})}
				</ConfirmDialog>
				<ConfirmDialog
					busy={deleteConfirm.target !== null && busyProvider === deleteConfirm.target.id}
					confirmLabel={t("providerCfg.delete.confirm")}
					consequence={t("providerCfg.delete.body", { id: deleteConfirm.target?.id ?? "" })}
					onCancel={deleteConfirm.cancel}
					onConfirm={() => {
						if (deleteConfirm.target) deleteConfig(deleteConfirm.target);
					}}
					open={deleteConfirm.target !== null}
					title={t("providerCfg.delete.title")}
				/>
			</SettingsSection>
			<CustomEndpoints
				busyProvider={busyProvider}
				catalog={catalog}
				onDelete={deleteConfirm.ask}
				onEdit={config => openProviderConfig(config)}
			/>
			{modelSettings}
			<SettingsAdvanced>
				{advancedSettings}
				<AccountPoolsEditor
					providers={connected.map(provider => ({ provider, result: accountResults[provider.id] ?? null }))}
					sidecarReady={catalog.sidecarReady}
				/>
				<ModelOverrides catalog={catalog} />
			</SettingsAdvanced>
		</>
	);
}
