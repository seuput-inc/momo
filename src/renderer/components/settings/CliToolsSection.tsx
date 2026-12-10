/**
 * Settings › Updates & about › CLI tools: the provider CLIs Momo's CLI accounts run (the core's `agent/cli_manager`,
 * contract `shared/cli-tools.ts`) on this computer and on every paired computer, one group per computer. Each CLI is one
 * line: its version, whose copy runs (Momo's managed one or the person's own), what it is doing now (installing,
 * checking, updating, waiting for its sessions) and one action: Install when missing (the vendor's download page where
 * this computer has no installer), Update now when a newer version is known, else Check for updates. This computer's group carries "Keep tools up to date" (`toolsAutoUpdate`), the one
 * switch the minimal-settings rule allows for tool updates, and follows the core's pushes; a paired computer's group
 * reads that computer over the link (`cli-tools:*` with its device id) and reads again while something runs there. A
 * computer that is not connected shows only that.
 */
import { Download, ExternalLink, RefreshCcw, RefreshCw } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import {
	CLI_TOOL_LABELS,
	type CliToolAction,
	type CliToolKind,
	type CliToolStatus,
	type CliToolsState,
	cliToolBusy,
} from "../../../shared/cli-tools";
import { TOOLS_AUTO_UPDATE_PREF } from "../../../shared/desktop-prefs";
import type { HostView } from "../../../shared/ipc-types";
import { saveGuiPreference } from "../../lib/display-preferences";
import { inlineFailure } from "../../lib/error-detail";
import { useT } from "../../lib/i18n";
import { openExternal } from "../../lib/open-external";
import { useCliToolsStore } from "../../stores/cli-tools";
import { usePairedHosts } from "../../stores/remote";
import { toastError } from "../../stores/toast";
import { Badge, Button, IconButton, InlineNotice } from "../common";
import { DownloadProgress } from "./accounts/CliToolsBlock";
import { ProviderMark } from "./providers/ProviderMark";
import { SettingsSection, SettingsSwitchRow } from "./SettingsLayout";

type Translate = (key: string, params?: Record<string, string | number>) => string;
type Run = (action: CliToolAction, cli?: CliToolKind) => void;

/** How often a paired computer's CLIs are read again while one of them installs, checks or updates. */
export const REMOTE_CLI_TOOLS_POLL_MS = 1500;

/** What the CLI is doing, or what the last look found. */
export function cliToolStatusText(t: Translate, tool: CliToolStatus): string {
	switch (tool.phase) {
		case "update_available":
			return t("cliTools.phase.update_available", { latest: tool.latest ?? "" });
		default:
			return t(`cliTools.phase.${tool.phase}`);
	}
}

function ToolAction({ tool, run }: { tool: CliToolStatus; run: Run }) {
	const t = useT();
	const name = CLI_TOOL_LABELS[tool.cli];
	const busy = cliToolBusy(tool.phase);
	if (!tool.installed && !busy) {
		return tool.installable ? (
			<Button
				data-testid={`cli-tools-install-${tool.cli}`}
				icon={<Download />}
				onClick={() => run("install", tool.cli)}
				size="sm"
				variant="secondary"
			>
				{t("cliTools.install")}
			</Button>
		) : tool.downloadPage ? (
			<Button
				data-testid={`cli-tools-download-${tool.cli}`}
				icon={<ExternalLink />}
				onClick={() => openExternal(tool.downloadPage)}
				size="sm"
				variant="secondary"
			>
				{t("cliTools.downloadPage")}
			</Button>
		) : null;
	}
	if (tool.phase === "update_available" || tool.phase === "deferred_in_use") {
		return (
			<Button
				data-testid={`cli-tools-update-${tool.cli}`}
				disabled={tool.phase === "deferred_in_use"}
				icon={<RefreshCcw />}
				onClick={() => run("update", tool.cli)}
				size="sm"
				variant="secondary"
			>
				{t("cliTools.updateNow")}
			</Button>
		);
	}
	return (
		<IconButton
			data-testid={`cli-tools-check-${tool.cli}`}
			disabled={busy}
			icon={<RefreshCw />}
			label={t("cliTools.checkOne", { name })}
			loading={busy}
			onClick={() => run("check", tool.cli)}
			size="sm"
			variant="secondary"
		/>
	);
}

/** The mark of the provider whose accounts run the CLI (`provider-marks.ts` ids). */
const CLI_TOOL_PROVIDER: Record<CliToolKind, string> = {
	claude_code: "anthropic",
	codex: "openai-codex",
	antigravity: "antigravity-cli",
};

/**
 * One line per CLI: mark, name, version, whose copy, state, then the action. The state takes what is left and is cut
 * with its tooltip; only a window too narrow for 6rem of it wraps it under the name. A download's bar and a failure's
 * reason are the only things that add a line.
 */
function ToolRow({ tool, run, rowId }: { tool: CliToolStatus; run: Run; rowId: string }) {
	const t = useT();
	const name = CLI_TOOL_LABELS[tool.cli];
	const status = cliToolStatusText(t, tool);
	const failed = tool.phase === "error" && tool.error;
	return (
		<div
			className="settings-row scroll-mt-4 py-1"
			data-cli-tools-row={tool.cli}
			data-phase={tool.phase}
			data-setting-row="true"
			id={rowId}
		>
			<div className="flex min-h-(--sc-control-md) min-w-0 items-center gap-2">
				<div className="flex min-w-0 flex-1 flex-wrap items-center gap-x-2">
					<span className="flex shrink-0 items-center gap-2">
						<ProviderMark className="size-4" provider={{ id: CLI_TOOL_PROVIDER[tool.cli], name }} />
						<span className="text-sc-md font-medium text-(--sc-text)">{name}</span>
					</span>
					{tool.version && (
						<span
							className="shrink-0 text-sc-sm text-(--sc-text-secondary) tabular-nums"
							data-testid={`cli-tools-version-${tool.cli}`}
						>
							{t("cliTools.version", { version: tool.version })}
						</span>
					)}
					{tool.installed && tool.source && (
						<Badge data-testid={`cli-tools-source-${tool.cli}`} size="xs" variant="muted">
							{t(`cliTools.source.${tool.source}`)}
						</Badge>
					)}
					<span className="flex min-w-0 flex-1 basis-24 gap-x-2 text-sc-sm text-(--sc-text-muted)">
						<span className="min-w-0 truncate" data-testid={`cli-tools-status-${tool.cli}`} title={status}>
							{status}
						</span>
						{tool.activeSessions > 0 && (
							<span className="shrink-0">{t("cliTools.sessions", { count: tool.activeSessions })}</span>
						)}
					</span>
				</div>
				<div className="flex shrink-0 items-center">
					<ToolAction run={run} tool={tool} />
				</div>
			</div>
			<DownloadProgress tool={tool} />
			{failed && <InlineNotice detail={failed} title={t("cliTools.errorTitle", { name })} tone="warning" />}
		</div>
	);
}

function CheckAllButton({ state, run, testId }: { state: CliToolsState; run: Run; testId: string }) {
	const t = useT();
	const checking = state.tools.some(tool => tool.phase === "checking");
	return (
		<IconButton
			data-testid={testId}
			disabled={checking}
			icon={<RefreshCw />}
			label={t("cliTools.checkAll")}
			loading={checking}
			onClick={() => run("check")}
			size="sm"
			variant="secondary"
		/>
	);
}

function LocalCliTools() {
	const t = useT();
	const state = useCliToolsStore(store => store.state);
	const runLocal = useCliToolsStore(store => store.run);
	const setAutoUpdate = useCliToolsStore(store => store.setAutoUpdate);
	useEffect(() => {
		void useCliToolsStore.getState().load();
	}, []);
	if (!state) return null;
	const run: Run = (action, cli) => void runLocal(action, cli);
	return (
		<div data-cli-tools-device="local">
			<SettingsSection
				actions={<CheckAllButton run={run} state={state} testId="cli-tools-check-all" />}
				list
				title={t("remote.sidebar.thisDevice")}
			>
				<SettingsSwitchRow
					checked={state.autoUpdate}
					id="setting-cli-tools-auto-update"
					label={t("cliTools.auto")}
					onCheckedChange={next => void saveGuiPreference(TOOLS_AUTO_UPDATE_PREF, next, () => setAutoUpdate(next))}
					tipOnly
				/>
				{state.tools.map(tool => (
					<ToolRow key={tool.cli} rowId={`setting-cli-tools-${tool.cli}`} run={run} tool={tool} />
				))}
			</SettingsSection>
		</div>
	);
}

/** A paired computer's CLIs: read when shown, after each action, and again while one runs there. */
function useRemoteCliTools(deviceId: string) {
	const t = useT();
	const [state, setState] = useState<CliToolsState>();
	const [failed, setFailed] = useState<string>();
	const alive = useRef(true);
	useEffect(() => {
		alive.current = true;
		return () => {
			alive.current = false;
		};
	}, []);

	const read = useCallback(async () => {
		try {
			const next = await window.omp.cliTools.getState(deviceId);
			if (!alive.current) return;
			setState(next);
			setFailed(undefined);
		} catch (error) {
			if (alive.current) setFailed(inlineFailure(error, t("cliTools.readFailed")).message);
		}
	}, [deviceId, t]);

	useEffect(() => {
		void read();
	}, [read]);

	const busy = state?.tools.some(tool => cliToolBusy(tool.phase)) ?? false;
	useEffect(() => {
		if (!busy) return;
		const timer = setInterval(() => void read(), REMOTE_CLI_TOOLS_POLL_MS);
		return () => clearInterval(timer);
	}, [busy, read]);

	const run: Run = (action, cli) => {
		const api = window.omp.cliTools;
		const ask =
			action === "install" && cli
				? api.install(cli, deviceId)
				: action === "update" && cli
					? api.update(cli, deviceId)
					: api.check(cli ?? null, deviceId);
		void ask.then(
			next => {
				if (!alive.current) return;
				setState(next);
				// That computer answers before its work starts: read again once it has, and the polling follows it.
				setTimeout(() => {
					if (alive.current) void read();
				}, REMOTE_CLI_TOOLS_POLL_MS);
			},
			(error: unknown) => toastError({ title: t(`cliTools.failed.${action}`), error }),
		);
	};

	return { state, failed, read, run };
}

function RemoteCliTools({ host }: { host: HostView }) {
	const t = useT();
	const { state, failed, read, run } = useRemoteCliTools(host.deviceId);
	return (
		<div data-cli-tools-device={host.deviceId}>
			<SettingsSection
				actions={
					failed ? (
						<Button icon={<RefreshCw />} onClick={() => void read()} size="sm" variant="secondary">
							{t("common.retry")}
						</Button>
					) : state ? (
						<CheckAllButton run={run} state={state} testId={`cli-tools-check-all-${host.deviceId}`} />
					) : undefined
				}
				list
				title={host.name}
			>
				{failed ? (
					<p className="py-2 text-sc-md text-(--sc-text-muted)" role="alert">
						{failed}
					</p>
				) : (
					state?.tools.map(tool => (
						<ToolRow
							key={tool.cli}
							rowId={`setting-cli-tools-${tool.cli}-${host.deviceId}`}
							run={run}
							tool={tool}
						/>
					))
				)}
			</SettingsSection>
		</div>
	);
}

/** A paired computer that is not connected: its name and that, nothing to read or run. */
function OfflineDevice({ host }: { host: HostView }) {
	const t = useT();
	return (
		<div className="flex items-center gap-1.5" data-cli-tools-device={host.deviceId} data-link-state={host.state}>
			<h3 className="min-w-0 truncate text-sc-sm font-semibold text-(--sc-text)">{host.name}</h3>
			<Badge dot variant="muted">
				{t(`remote.state.${host.state}`)}
			</Badge>
		</div>
	);
}

export function CliToolsSection() {
	const t = useT();
	const hosts = usePairedHosts();
	if (!window.omp?.cliTools) return null;
	return (
		<SettingsSection groupId="cli-tools" id="settings-cli-tools" title={t("cliTools.title")}>
			<div className="space-y-4">
				<LocalCliTools />
				{hosts.map(host =>
					host.state === "online" ? (
						<RemoteCliTools host={host} key={host.deviceId} />
					) : (
						<OfflineDevice host={host} key={host.deviceId} />
					),
				)}
			</div>
		</SettingsSection>
	);
}
