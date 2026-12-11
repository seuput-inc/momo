/** Settings › Updates & about shows the CLI tools, actions and update preference of the selected computer. */
import { Download, ExternalLink, RefreshCcw, RefreshCw } from "lucide-react";
import { type ReactNode, useCallback, useEffect, useRef, useState } from "react";
import {
	CLI_TOOL_LABELS,
	type CliToolAction,
	type CliToolKind,
	type CliToolStatus,
	type CliToolsState,
	cliToolBusy,
} from "../../../shared/cli-tools";
import { TOOLS_AUTO_UPDATE_PREF } from "../../../shared/desktop-prefs";
import { inlineFailure } from "../../lib/error-detail";
import { useT } from "../../lib/i18n";
import { openExternal } from "../../lib/open-external";
import { useCliToolsStore } from "../../stores/cli-tools";
import { useOmpUpdateStore } from "../../stores/omp-update";
import type { FocusedHost } from "../../stores/remote";
import { toastError } from "../../stores/toast";
import { Badge, Button, IconButton, InlineNotice } from "../common";
import { DownloadProgress } from "./accounts/CliToolsBlock";
import { type HostOmpCheck, HostOmpToolRow, LocalOmpToolRow, OmpStockAutoTakenNote } from "./OmpUpdateRows";
import { ProviderMark } from "./providers/ProviderMark";
import { SettingsSection, SettingsSwitchRow } from "./SettingsLayout";
import { useAsyncAction } from "./shared";
import { ToolLine } from "./ToolLine";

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
	if (!tool.installed && tool.phase === "idle") return null;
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

/** One line per CLI (`ToolLine`): a download's bar and a failure's reason are the only things that add a line. */
function ToolRow({ tool, run, rowId }: { tool: CliToolStatus; run: Run; rowId: string }) {
	const t = useT();
	const name = CLI_TOOL_LABELS[tool.cli];
	const failed = tool.phase === "error" && tool.error;
	return (
		<ToolLine
			action={<ToolAction run={run} tool={tool} />}
			badge={
				tool.installed &&
				tool.source && (
					<Badge data-testid={`cli-tools-source-${tool.cli}`} size="xs" variant="muted">
						{t(`cliTools.source.${tool.source}`)}
					</Badge>
				)
			}
			extra={
				tool.activeSessions > 0 && (
					<span className="shrink-0">{t("cliTools.sessions", { count: tool.activeSessions })}</span>
				)
			}
			mark={<ProviderMark className="size-4" provider={{ id: CLI_TOOL_PROVIDER[tool.cli], name }} />}
			name={name}
			phase={tool.phase}
			row={tool.cli}
			rowId={rowId}
			status={cliToolStatusText(t, tool)}
			version={tool.version}
		>
			<DownloadProgress tool={tool} />
			{failed && <InlineNotice detail={failed} title={t("cliTools.errorTitle", { name })} tone="warning" />}
		</ToolLine>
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

function ToolsCard({ device, actions, children }: { device?: string; actions?: ReactNode; children: ReactNode }) {
	const t = useT();
	return (
		<div data-cli-tools-device={device ?? "local"}>
			<SettingsSection actions={actions} groupId="cli-tools" id="settings-cli-tools" title={t("cliTools.title")}>
				{children}
			</SettingsSection>
		</div>
	);
}

function ToolsList({
	state,
	device,
	enabled,
	onSaved,
	run,
	children,
	failed,
	retry,
}: {
	state?: CliToolsState | null;
	device?: string;
	enabled?: boolean;
	onSaved: (enabled: boolean) => void;
	run: Run;
	children: ReactNode;
	failed?: string;
	retry?: () => void;
}) {
	const t = useT();
	const saving = useAsyncAction();
	const suffix = device ? `-${device}` : "";
	const save = (next: boolean) =>
		void saving.run(async () => {
			if (device) await window.omp.prefs.set(TOOLS_AUTO_UPDATE_PREF, next, device);
			else await window.omp.prefs.set(TOOLS_AUTO_UPDATE_PREF, next);
			onSaved(next);
		}, t("settings.saveFailed"));
	return (
		<ToolsCard
			device={device}
			actions={
				failed ? (
					<Button icon={<RefreshCw />} onClick={retry} size="sm" variant="secondary">
						{t("common.retry")}
					</Button>
				) : (
					state && <CheckAllButton run={run} state={state} testId={`cli-tools-check-all${suffix}`} />
				)
			}
		>
			<SettingsSwitchRow
				checked={enabled ?? true}
				disabled={enabled === undefined || saving.busy || Boolean(failed)}
				id="setting-gui-toolsAutoUpdate"
				label={t("toolsUpdate.auto")}
				onCheckedChange={save}
				tipOnly
			/>
			{children}
			{failed ? (
				<p className="py-2 text-sc-md text-(--sc-text-muted)" role="alert">
					{failed}
				</p>
			) : (
				state?.tools.map(tool => (
					<ToolRow key={tool.cli} rowId={`setting-cli-tools-${tool.cli}${suffix}`} run={run} tool={tool} />
				))
			)}
		</ToolsCard>
	);
}

function LocalCliTools() {
	const state = useCliToolsStore(store => store.state);
	const runLocal = useCliToolsStore(store => store.run);
	const setAutoUpdate = useCliToolsStore(store => store.setAutoUpdate);
	const ompEnabled = useOmpUpdateStore(store => store.state?.enabled);
	useEffect(() => {
		void useCliToolsStore.getState().load();
	}, []);
	const run: Run = (action, cli) => {
		if (action === "check" && !cli && window.omp?.ompUpdate) void useOmpUpdateStore.getState().load();
		void runLocal(action, cli);
	};
	return (
		<ToolsList state={state} enabled={state?.autoUpdate ?? ompEnabled} run={run} onSaved={setAutoUpdate}>
			<OmpStockAutoTakenNote />
			<LocalOmpToolRow />
		</ToolsList>
	);
}

/** A paired computer's CLIs: read when shown, after each action, and again while one runs there. */
function RemoteCliTools({
	device,
	hostOmp,
	checkHostOmp,
}: {
	device: string;
	hostOmp?: HostOmpCheck | null;
	checkHostOmp?: () => void;
}) {
	const t = useT();
	const [state, setState] = useState<CliToolsState>();
	const [ompRefresh, setOmpRefresh] = useState(0);
	const [hostEnabled, setHostEnabled] = useState<boolean>();
	const [failed, setFailed] = useState<string>();
	const revision = useRef(0);
	const live = useRef(false);
	const followUp = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
	const read = useCallback(async () => {
		const request = ++revision.current;
		try {
			const next = await window.omp.cliTools.getState(device);
			if (request !== revision.current) return;
			setState(next);
			setFailed(undefined);
		} catch (error) {
			if (request === revision.current) setFailed(inlineFailure(error, t("cliTools.readFailed")).message);
		}
	}, [device, t]);

	useEffect(() => {
		live.current = true;
		void read();
		return () => {
			live.current = false;
			revision.current++;
			clearTimeout(followUp.current);
		};
	}, [read]);

	useEffect(() => {
		if (
			failed ||
			!state?.tools.some(
				tool =>
					cliToolBusy(tool.phase) ||
					tool.phase === "deferred_in_use" ||
					(!tool.installed && tool.phase === "idle"),
			)
		)
			return;
		const timer = setTimeout(() => void read(), REMOTE_CLI_TOOLS_POLL_MS);
		return () => clearTimeout(timer);
	}, [failed, state, read]);

	const run: Run = async (action, cli) => {
		const api = window.omp.cliTools;
		try {
			if (action === "check" && !cli) {
				setOmpRefresh(current => current + 1);
				checkHostOmp?.();
			}
			if (action === "install" && cli) await api.install(cli, device);
			else if (action === "update" && cli) await api.update(cli, device);
			else await api.check(cli ?? null, device);
			// The action replies with the snapshot from before its work starts.
			if (live.current) {
				clearTimeout(followUp.current);
				followUp.current = setTimeout(() => void read(), REMOTE_CLI_TOOLS_POLL_MS);
			}
		} catch (error) {
			toastError({ title: t(`cliTools.failed.${action}`), error });
		}
	};

	return (
		<ToolsList
			device={device}
			state={state}
			enabled={hostEnabled ?? state?.autoUpdate}
			onSaved={setHostEnabled}
			run={run}
			failed={failed}
			retry={read}
		>
			<HostOmpToolRow
				check={hostOmp ?? undefined}
				deviceId={device}
				onSettled={checkHostOmp}
				refreshToken={ompRefresh}
				onEnabledChange={setHostEnabled}
			/>
		</ToolsList>
	);
}

export function CliToolsSection({
	host,
	hostOmp,
	checkHostOmp,
}: {
	host?: FocusedHost;
	hostOmp?: HostOmpCheck | null;
	checkHostOmp?: () => void;
}) {
	const t = useT();
	if (!window.omp?.cliTools && !window.omp?.ompUpdate) return null;
	if (!host) return <LocalCliTools />;
	if (host.online)
		return (
			<RemoteCliTools device={host.deviceId} hostOmp={hostOmp} key={host.deviceId} checkHostOmp={checkHostOmp} />
		);
	return (
		<ToolsCard device={host.deviceId}>
			<span className="block py-2 text-sc-sm text-(--sc-text-muted)" data-link-state="offline">
				{t("remote.state.offline")}
			</span>
		</ToolsCard>
	);
}
