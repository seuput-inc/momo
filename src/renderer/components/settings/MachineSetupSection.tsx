/**
 * Settings › Updates & about › This computer: every tool Momo sets up on this
 * machine (SETUP_ITEMS order), what detection found, and what main is doing
 * about it. Main installs on its own; this only shows it, with Cancel while an
 * item runs and Retry after a failure, a cancel or a backoff.
 */

import { ExternalLink, RefreshCw, ShieldCheck, Undo2 } from "lucide-react";
import { useState } from "react";
import type { GitAslrAction, SetupItemState } from "../../../shared/setup";
import { useT } from "../../lib/i18n";
import { openExternal } from "../../lib/open-external";
import { useCliUpdateStore } from "../../stores/cli-update";
import { useMachineSetupStore } from "../../stores/machine-setup";
import { useFocusedHost } from "../../stores/remote";
import { Badge, Button, InlineNotice, PathText, SettingInfo } from "../common";
import { SettingsGroup } from "../common/SettingsGroup";
import {
	SETUP_DETAILED,
	SETUP_ITEM_NAMES,
	SETUP_RETRYABLE,
	SetupItemDetails,
	SetupManualSteps,
	SetupMark,
	SetupOutput,
	SetupProgressLine,
	setupFailureText,
	setupPhaseText,
	setupPresenceNote,
	setupPresencePath,
	useMachineSetupState,
} from "../onboarding/MachineSetupView";
import {
	CliFailureNotice,
	CliMethodBadge,
	CliToolStatusText,
	CliUpdateNowButton,
	CliUpdateRows,
} from "./CliUpdateRows";
import { ExtensionUpdateRows } from "./ExtensionUpdateRows";
import { MemoryComponentRow } from "./memory/MemoryComponentRow";
import { OmpUpdateNowButton, OmpUpdateStatus } from "./OmpUpdateRows";

/**
 * The Git item under Mandatory ASLR: the probe's finding with one Fix button, or, once Windows holds the
 * override, Undo when Momo recorded what its Fix changed (`gitAslrUndoable`); an override without that record
 * says so and offers nothing. Each click is one elevated step (a UAC prompt) in main; detection runs again after.
 */
function GitAslrControl({ item }: { item: SetupItemState }) {
	const t = useT();
	const [busy, setBusy] = useState<GitAslrAction | null>(null);
	const [error, setError] = useState<string | null>(null);
	const presence = item.presence?.kind === "present" ? item.presence : null;
	const blocked = presence?.gitShell?.kind === "mandatory-aslr";
	if (!blocked && !presence?.gitAslrOverride) return null;
	const run = async (action: GitAslrAction) => {
		setBusy(action);
		setError(null);
		const result = await window.omp.setup.gitAslr(action).catch((cause: unknown) => ({
			ok: false as const,
			detail: cause instanceof Error ? cause.message : String(cause),
		}));
		setBusy(null);
		if (!result.ok) setError(result.detail || t("machineSetup.gitAslr.failed"));
	};
	const action: GitAslrAction = blocked ? "fix" : "undo";
	const offered = blocked || presence?.gitAslrUndoable === true;
	return (
		<InlineNotice
			action={
				offered && (
					<Button
						data-testid={`setup-git-aslr-${action}`}
						disabled={busy !== null}
						icon={action === "fix" ? <ShieldCheck /> : <Undo2 />}
						onClick={() => void run(action)}
						size="sm"
						variant={action === "fix" ? "primary" : "secondary"}
					>
						{t(action === "fix" ? "machineSetup.gitAslr.fix" : "machineSetup.gitAslr.undo")}
					</Button>
				)
			}
			detail={
				error ??
				(action === "fix"
					? t("machineSetup.gitAslr.fixDetail")
					: offered
						? undefined
						: t("machineSetup.gitAslr.noRecord"))
			}
			title={blocked ? t("machineSetup.presence.gitShellAslr") : t("machineSetup.gitAslr.applied")}
			tone={error ? "danger" : blocked ? "warning" : "info"}
		/>
	);
}
function SetupItemRow({ item, windows }: { item: SetupItemState; windows: boolean }) {
	const t = useT();
	const retry = useMachineSetupStore(store => store.retry);
	const cancel = useMachineSetupStore(store => store.cancel);
	const name = SETUP_ITEM_NAMES[item.id];
	// The Mandatory ASLR finding is its own notice with the Fix button below; the status line stays short.
	const note =
		item.presence?.kind === "present" && item.presence.gitShell?.kind === "mandatory-aslr"
			? null
			: setupPresenceNote(t, item);
	const path = setupPresencePath(item);
	const purpose = item.id === "git" && windows ? "gitWindows" : item.id;
	const version = item.presence?.kind === "present" ? item.presence.version : null;
	// GitHub CLI and Node.js are tools machine setup lists and the tool updater keeps current: one row, not two.
	const cliState = useCliUpdateStore(store => store.state);
	const cli = cliState?.tools.find(tool => tool.id === item.id);
	// The update check speaks only when it has something to say: a check under way, a skip, a newer or failed result.
	const cliSays = cli && (cli.skip !== null || cli.phase !== "idle" || (cli.last && cli.last.kind !== "current"));
	// An update moves the item through running and checking: the row keeps its status line and update control while the
	// tool is there.
	const omp = item.id === "omp" && item.presence?.kind === "present";
	return (
		<div
			className="settings-row min-w-0 py-0.5 [html[data-input=touch]_&]:py-1"
			data-phase={item.phase}
			data-setting-row="true"
			data-setup-item={item.id}
		>
			<div className="flex min-h-(--sc-control-md) min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
				<SetupMark phase={item.phase} />
				<span className="text-sc-md font-medium text-(--sc-text)">{name}</span>
				{/* The mark says a tool is there: words only for any other phase. */}
				{item.phase === "present" ? (
					version && <span className="font-mono text-sc-xs text-(--sc-text-muted)">{version}</span>
				) : (
					<span className="text-sc-xs text-(--sc-text-secondary)">{setupPhaseText(t, item)}</span>
				)}
				{note && <span className="text-sc-xs text-(--sc-text-muted)">{note}</span>}
				{!item.required && <Badge variant="muted">{t("machineSetup.optional")}</Badge>}
				{cli && <CliMethodBadge tool={cli} />}
				<SettingInfo
					text={`${t(`machineSetup.purpose.${purpose}`)}${item.required ? ` ${t("machineSetup.requiredInfo")}` : ""}`}
				/>
				{/* The path's tail (PathText keeps at least 24 characters of it, about 11rem) never shrinks: with less room
				    than that on the line the path takes a line of its own, instead of running out of the row sideways. The
				    empty spacer of a row without a path keeps the buttons at the right edge. */}
				<span className={`flex min-w-0 flex-1 text-sc-xs text-(--sc-text-muted)${path ? " basis-44" : ""}`}>
					{path && <PathText className="flex-1" path={path} />}
				</span>
				{(item.phase === "running" || SETUP_RETRYABLE.includes(item.phase) || cli || omp) && (
					<div className="flex shrink-0 items-center justify-end gap-2">
						{item.phase === "running" && (
							<Button data-testid="setup-cancel" onClick={() => void cancel()} size="sm" variant="secondary">
								{t("common.cancel")}
							</Button>
						)}
						{SETUP_RETRYABLE.includes(item.phase) && (
							<Button
								data-testid="setup-retry"
								icon={<RefreshCw />}
								onClick={() => void retry(item.id)}
								size="sm"
								variant="secondary"
							>
								{t("common.retry")}
							</Button>
						)}
						{cli && <CliUpdateNowButton tool={cli} />}
						{omp && <OmpUpdateNowButton />}
					</div>
				)}
			</div>
			{cli && cliState && cliSays && (
				<p
					className="flex min-w-0 ps-6 text-sc-md text-(--sc-text-muted)"
					data-cli-tool={cli.id}
					data-phase={cli.phase}
				>
					<CliToolStatusText state={cliState} tool={cli} />
				</p>
			)}
			{omp && <OmpUpdateStatus />}
			<SetupProgressLine className="mt-1" item={item} />
			{cli && <CliFailureNotice tool={cli} />}
			{item.id === "git" && windows && <GitAslrControl item={item} />}
			{item.phase === "unavailable" && (
				<InlineNotice
					action={
						item.manualUrl ? (
							<Button
								icon={<ExternalLink />}
								onClick={() => openExternal(item.manualUrl)}
								size="sm"
								variant="ghost"
							>
								{t("machineSetup.manual.open")}
							</Button>
						) : undefined
					}
					title={t("machineSetup.unavailableHint", { name })}
					tone="info"
				/>
			)}
			{item.phase === "backoff" && (
				<InlineNotice
					detail={item.failure ? setupFailureText(t, item, item.failure) : undefined}
					title={t("machineSetup.backoffHint")}
					tone="warning"
				/>
			)}
			{item.phase === "failed" && (
				<InlineNotice
					detail={item.failure?.detail}
					title={item.failure ? setupFailureText(t, item, item.failure) : t("machineSetup.reason.unknown")}
					tone="danger"
				/>
			)}
			{item.phase === "cancelled" && <InlineNotice title={t("machineSetup.cancelledHint")} tone="warning" />}
			{SETUP_DETAILED.includes(item.phase) && (
				<div className="mt-2 flex min-w-0 flex-col gap-2">
					<SetupItemDetails item={item} />
					<SetupOutput item={item} />
					{item.phase !== "running" && <SetupManualSteps item={item} />}
				</div>
			)}
		</div>
	);
}

export function MachineSetupSection() {
	const t = useT();
	const host = useFocusedHost();
	const state = useMachineSetupState();
	const loadError = useMachineSetupStore(store => store.loadError);
	if (state?.platform === "other") return null;
	return (
		<SettingsGroup
			badge={
				host ? (
					<Badge data-settings-group-scope="app" variant="muted">
						{t("settings.navGroup.app")}
					</Badge>
				) : undefined
			}
			groupId="machine"
			id="setting-machine-setup"
			title={t("machineSetup.settings.title")}
		>
			{state ? (
				state.items.map(item => <SetupItemRow item={item} key={item.id} windows={state.platform === "win32"} />)
			) : loadError ? (
				<div className="px-3.5 py-2.5">
					<InlineNotice
						action={
							<Button onClick={() => void useMachineSetupStore.getState().load()} size="sm" variant="ghost">
								{t("common.retry")}
							</Button>
						}
						detail={loadError}
						title={t("machineSetup.loadFailed")}
						tone="danger"
					/>
				</div>
			) : (
				<div className="px-3.5 py-2.5">
					<InlineNotice title={t("machineSetup.checking")} tone="pending" />
				</div>
			)}
			{state && <CliUpdateRows />}
			{state && <ExtensionUpdateRows />}
			{state && <MemoryComponentRow />}
		</SettingsGroup>
	);
}
