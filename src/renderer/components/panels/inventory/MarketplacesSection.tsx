/**
 * Interactive Marketplaces tab: add-marketplace form and per-marketplace cards with
 * catalog refresh, inline-confirmed removal, and lazy-expanded available-plugins rows.
 */

import { ChevronDown, ChevronRight, Plus, RefreshCw, Trash2 } from "lucide-react";
import { useCallback, useId, useState } from "react";
import type { RpcMarketplaceInfo, RpcMarketplacePluginInfo } from "../../../../shared/rpc-types";
import { useT } from "../../../lib/i18n";
import { isImeKeyEvent } from "../../../lib/ime";
import { openExternal } from "../../../lib/open-external";
import { useTabRpc } from "../../../lib/tab-rpc";
import { refreshPluginUi } from "../../../stores/plugin-ui";
import { Badge, Button, IconButton, InlineNotice, Input, LinkButton, Spinner } from "../../common";
import { shortenSource } from "../inventory-utils";
import { omitKey } from "../panel-hooks";
import { InlineConfirm, PanelRetryNotice } from "../panel-primitives";
import { availablePluginActions, classifyMarketplaceSource, type MarketplacePluginAction } from "./marketplace-source";
import { listAvailablePlugins, mutationError, runPluginActivation } from "./rpc-result";

function MarketplaceError({ title, detail, className }: { title: string; detail?: string; className?: string }) {
	const t = useT();
	return (
		<InlineNotice
			className={className}
			copyLabel={t("marketplace.copyError")}
			detail={detail}
			live
			title={title}
			tone="danger"
		/>
	);
}

export function AddMarketplaceForm({ onAdded, ready = true }: { onAdded: () => Promise<void>; ready?: boolean }) {
	const tabRpc = useTabRpc();
	const t = useT();
	const [source, setSource] = useState("");
	const [busy, setBusy] = useState(false);
	const [error, setError] = useState<string | null>(null);
	const [invalid, setInvalid] = useState(false);
	const hintId = useId();

	const submit = async () => {
		if (!ready) return;
		const trimmed = source.trim();
		if (classifyMarketplaceSource(trimmed) === null) return setInvalid(true);
		setBusy(true);
		setError(null);
		setInvalid(false);
		try {
			const failure = mutationError(
				await tabRpc.marketplaceAction({ action: "add", source: trimmed }),
				t("marketplace.unknownError"),
			);
			if (failure !== null) return setError(failure);
			setSource("");
			await onAdded();
		} catch (cause) {
			setError(String(cause));
		} finally {
			setBusy(false);
		}
	};

	return (
		<div className="flex flex-col gap-2">
			<div className="flex items-end gap-2">
				<div className="min-w-0 flex-1">
					<Input
						aria-describedby={hintId}
						aria-label={t("marketplace.addTitle")}
						disabled={busy || !ready}
						label={t("marketplace.addTitle")}
						mono
						onChange={event => {
							setSource(event.target.value);
							setError(null);
							setInvalid(false);
						}}
						onKeyDown={event => {
							if (!isImeKeyEvent(event) && event.key === "Enter") void submit();
						}}
						placeholder={t("marketplace.sourcePlaceholder")}
						spellCheck={false}
						type="text"
						value={source}
					/>
				</div>
				<Button
					disabled={source.trim() === "" || busy || !ready}
					disabledReason={!ready ? t("invPanel.notConnected") : undefined}
					icon={<Plus />}
					loading={busy}
					onClick={() => void submit()}
				>
					{t("marketplace.add")}
				</Button>
			</div>
			<p className="text-sc-sm text-(--sc-text-muted)" id={hintId}>
				{t("marketplace.sourceHint")}
			</p>
			{invalid && <MarketplaceError title={t("marketplace.sourceInvalid")} />}
			{error && <MarketplaceError detail={error} title={t("marketplace.addFailed")} />}
		</div>
	);
}

function AvailablePluginRow({
	plugin,
	busyAction,
	anyBusy,
	confirmingInstall,
	onAction,
	onConfirmInstall,
	onCancelInstall,
}: {
	plugin: RpcMarketplacePluginInfo;
	busyAction: MarketplacePluginAction | null;
	anyBusy: boolean;
	confirmingInstall: boolean;
	onAction: (pluginName: string, action: MarketplacePluginAction) => void;
	onConfirmInstall: (pluginName: string) => void;
	onCancelInstall: () => void;
}) {
	const t = useT();
	const meta = [plugin.author, plugin.license, plugin.category].filter(Boolean);
	const links = [
		plugin.repository && { url: plugin.repository, label: t("marketplace.repository") },
		plugin.homepage && { url: plugin.homepage, label: t("marketplace.homepage") },
	].filter(Boolean) as Array<{ url: string; label: string }>;

	return (
		<div className="flex items-center gap-3 py-2.5">
			<div className="flex min-w-0 flex-1 flex-col gap-0.5">
				<div className="flex flex-wrap items-center gap-1.5">
					<span className="text-sc-md font-medium text-(--sc-text)">{plugin.name}</span>
					{plugin.version && (
						<span className="text-sc-xs tabular-nums text-(--sc-text-muted)">v{plugin.version}</span>
					)}
					{plugin.installed && <Badge variant="success">{t("marketplace.installed")}</Badge>}
				</div>
				{plugin.description && <span className="text-sc-sm text-(--sc-text-muted)">{plugin.description}</span>}
				{confirmingInstall && (
					<span className="text-sc-sm text-(--sc-warning)" role="status">
						{t("marketplace.installConfirmHint")}
					</span>
				)}
				{(meta.length > 0 || links.length > 0 || (plugin.tags?.length ?? 0) > 0) && (
					<div className="flex flex-wrap items-center gap-x-2 gap-y-0.5 text-sc-xs text-(--sc-text-muted)">
						{meta.map(item => (
							<span key={item}>{item}</span>
						))}
						{plugin.tags?.map(tag => (
							<span key={tag}>#{tag}</span>
						))}
						{links.map(link => (
							<LinkButton key={link.label} onClick={() => openExternal(link.url)} title={link.url}>
								{link.label}
							</LinkButton>
						))}
					</div>
				)}
			</div>
			<div className="flex shrink-0 items-center gap-1.5">
				{confirmingInstall ? (
					<InlineConfirm
						className="shrink-0"
						confirmLabel={t("marketplace.installConfirm")}
						confirmVariant="primary"
						disabled={anyBusy}
						onCancel={onCancelInstall}
						onConfirm={() => onConfirmInstall(plugin.name)}
					/>
				) : (
					availablePluginActions(plugin.installed).map(action => (
						<Button
							className={action === "uninstall" ? "text-(--sc-danger)" : undefined}
							disabled={anyBusy}
							key={action}
							loading={busyAction === action}
							onClick={() => onAction(plugin.name, action)}
							size="sm"
							variant={action === "install" ? "secondary" : "ghost"}
						>
							{t(`marketplace.${action}`)}
						</Button>
					))
				)}
			</div>
		</div>
	);
}

export function MarketplaceCard({
	marketplace,
	reload,
	ready = true,
}: {
	marketplace: RpcMarketplaceInfo;
	reload: () => Promise<void>;
	ready?: boolean;
}) {
	const tabRpc = useTabRpc();
	const t = useT();
	const [expanded, setExpanded] = useState(false);
	const [available, setAvailable] = useState<RpcMarketplacePluginInfo[] | null>(null);
	const [listLoading, setListLoading] = useState(false);
	const [listError, setListError] = useState<string | null>(null);
	const [busyAction, setBusyAction] = useState<"update" | "remove" | null>(null);
	const [confirmingRemove, setConfirmingRemove] = useState(false);
	const [cardError, setCardError] = useState<string | null>(null);
	const [pluginBusy, setPluginBusy] = useState<{ name: string; action: MarketplacePluginAction } | null>(null);
	const [pluginErrors, setPluginErrors] = useState<Readonly<Record<string, string>>>({});
	const [confirmInstall, setConfirmInstall] = useState<string | null>(null);

	const fetchAvailable = useCallback(async () => {
		if (!ready) return;
		setListLoading(true);
		setListError(null);
		try {
			const res = await tabRpc.marketplaceAction({ action: "list_available", marketplace: marketplace.name });
			const result = listAvailablePlugins(res, t("marketplace.unknownError"));
			if (result.ok) setAvailable(result.plugins);
			else setListError(result.error);
		} catch (cause) {
			setListError(String(cause));
		} finally {
			setListLoading(false);
		}
	}, [marketplace.name, ready, t, tabRpc.marketplaceAction]);

	const toggleExpanded = () => {
		if (!ready) return;
		const next = !expanded;
		setExpanded(next);
		if (next && available === null && !listLoading) void fetchAvailable();
	};

	const runMarketplaceAction = async (action: "update" | "remove") => {
		if (!ready) return;
		setBusyAction(action);
		setCardError(null);
		try {
			const failure = mutationError(
				await tabRpc.marketplaceAction({ action, marketplace: marketplace.name }),
				t("marketplace.unknownError"),
			);
			if (failure !== null) {
				setCardError(failure);
				if (action === "remove") setConfirmingRemove(false);
				return;
			}
			if (action === "update" && expanded) await fetchAvailable();
			await reload();
			refreshPluginUi();
		} catch (cause) {
			setCardError(String(cause));
			if (action === "remove") setConfirmingRemove(false);
		} finally {
			setBusyAction(null);
		}
	};

	const executePluginAction = (pluginName: string, action: MarketplacePluginAction) => {
		if (!ready) return;
		void runPluginActivation({
			pluginId: `${pluginName}@${marketplace.name}`,
			expected: action === "uninstall" ? "disabled" : "enabled",
			unknownError: t("marketplace.unknownError"),
			run: () => tabRpc.marketplaceAction({ action, marketplace: marketplace.name, plugin: pluginName }),
			onNoOrigin: () => setPluginErrors(prev => ({ ...prev, [pluginName]: t("pluginActivation.routePending") })),
			onStart: () => {
				setConfirmInstall(prev => (prev === pluginName ? null : prev));
				setPluginBusy({ name: pluginName, action });
				setPluginErrors(prev => omitKey(prev, pluginName));
			},
			onError: err =>
				setPluginErrors(prev => ({ ...prev, [pluginName]: typeof err === "string" ? err : String(err) })),
			onSuccess: async () => {
				await fetchAvailable();
				await reload();
			},
			onFinally: () => setPluginBusy(null),
		});
	};

	const actionsDisabled = busyAction !== null || !ready;

	return (
		<div className="py-1">
			<div className="flex items-center gap-2 py-2">
				<IconButton
					aria-expanded={expanded}
					disabled={!ready}
					icon={expanded ? <ChevronDown /> : <ChevronRight />}
					label={t("marketplace.browse")}
					onClick={toggleExpanded}
					size="sm"
				/>
				<div className="flex min-w-0 flex-1 flex-col gap-0.5">
					<div className="flex flex-wrap items-center gap-1.5">
						<span className="text-sc-md font-medium text-(--sc-text)">{marketplace.name}</span>
						<Badge variant={marketplace.pluginCount !== undefined ? "default" : "muted"}>
							{marketplace.pluginCount !== undefined
								? t("invPanel.marketplaces.pluginCount", { count: marketplace.pluginCount })
								: t("invPanel.marketplaces.notFetched")}
						</Badge>
						<span className="text-sc-xs text-(--sc-text-muted)">{t("marketplace.cacheNote")}</span>
					</div>
					<span className="truncate font-mono text-sc-xs text-(--sc-text-muted)" title={marketplace.source}>
						{shortenSource(marketplace.source)}
					</span>
				</div>
				<IconButton
					disabled={actionsDisabled}
					icon={<RefreshCw />}
					label={!ready ? t("invPanel.notConnected") : t("marketplace.refresh")}
					loading={busyAction === "update"}
					onClick={() => void runMarketplaceAction("update")}
					size="sm"
				/>
				{confirmingRemove ? (
					<InlineConfirm
						className="shrink-0"
						confirmLabel={t("marketplace.removeConfirm")}
						confirmVariant="danger"
						disabled={actionsDisabled}
						loading={busyAction === "remove"}
						onCancel={() => setConfirmingRemove(false)}
						onConfirm={() => void runMarketplaceAction("remove")}
					/>
				) : (
					<IconButton
						disabled={actionsDisabled}
						icon={<Trash2 />}
						label={t("marketplace.remove")}
						onClick={() => setConfirmingRemove(true)}
						size="sm"
					/>
				)}
			</div>
			{cardError && <MarketplaceError className="mb-2" detail={cardError} title={t("marketplace.actionFailed")} />}
			{expanded && (
				<div className="mb-2 ml-9 flex flex-col gap-2">
					{available === null && listLoading ? (
						<div className="flex items-center justify-center py-4">
							<Spinner label={t("common.loading")} />
						</div>
					) : available === null && listError !== null ? (
						<PanelRetryNotice
							copyLabel={t("marketplace.copyError")}
							detail={listError}
							onRetry={() => void fetchAvailable()}
							retryDisabled={!ready}
							retryDisabledReason={!ready ? t("invPanel.notConnected") : undefined}
							title={t("marketplace.listFailed")}
						/>
					) : available !== null && available.length === 0 ? (
						<p className="py-2 text-sc-sm text-(--sc-text-muted)">{t("marketplace.availableEmpty")}</p>
					) : (
						<>
							<div className="divide-y divide-(--sc-line) border-y border-(--sc-line)">
								{(available ?? []).map(plugin => (
									<div key={plugin.name}>
										<AvailablePluginRow
											anyBusy={pluginBusy !== null || !ready}
											busyAction={pluginBusy?.name === plugin.name ? pluginBusy.action : null}
											confirmingInstall={confirmInstall === plugin.name}
											onAction={(name, action) =>
												action === "install" ? setConfirmInstall(name) : executePluginAction(name, action)
											}
											onCancelInstall={() => setConfirmInstall(null)}
											onConfirmInstall={name => executePluginAction(name, "install")}
											plugin={plugin}
										/>
										{pluginErrors[plugin.name] && (
											<MarketplaceError
												className="mb-2.5"
												detail={pluginErrors[plugin.name]}
												title={t("marketplace.actionFailed")}
											/>
										)}
									</div>
								))}
							</div>
							{listLoading && <Spinner label={t("common.loading")} size="sm" />}
							{listError && <MarketplaceError detail={listError} title={t("marketplace.listFailed")} />}
						</>
					)}
				</div>
			)}
		</div>
	);
}
