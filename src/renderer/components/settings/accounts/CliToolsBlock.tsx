/**
 * Settings › Accounts › CLI tools: the provider CLIs Momo's CLI accounts run (the core's `agent/cli_manager`,
 * contract `shared/cli-tools.ts`). One row per CLI with its version, whose copy runs (Momo's managed one or the
 * person's own), what it is doing now (installing, checking, updating, waiting for its sessions) and one action:
 * Install when missing, Update now when a newer version is known, else Check for updates. The switch is "Keep tools up
 * to date" itself (`toolsAutoUpdate`), the one switch the minimal-settings rule allows for tool updates. This
 * computer only: a paired host's Accounts page shows its own accounts, and its CLIs install on the host.
 */
import { Download, RefreshCcw, RefreshCw } from "lucide-react";
import { useEffect } from "react";
import { CLI_TOOL_LABELS, type CliToolKind, type CliToolStatus, cliToolBusy } from "../../../../shared/cli-tools";
import { TOOLS_AUTO_UPDATE_PREF } from "../../../../shared/desktop-prefs";
import { saveGuiPreference } from "../../../lib/display-preferences";
import { formatBytes } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { openExternal } from "../../../lib/open-external";
import { useCliToolsStore } from "../../../stores/cli-tools";
import { Badge, Button, IconButton, InlineNotice, LinkButton, ProgressBar } from "../../common";
import { ProviderMark } from "../providers/ProviderMark";
import { SettingsRow, SettingsSection, SettingsSwitchRow } from "../SettingsLayout";

const MARK: Record<CliToolKind, string> = {
	claude_code: "anthropic",
	codex: "openai",
	antigravity: "antigravity-cli",
};

type Translate = (key: string, params?: Record<string, string | number>) => string;

/** What the CLI is doing, or what the last look found. */
export function cliToolStatusText(t: Translate, tool: CliToolStatus): string {
	switch (tool.phase) {
		case "missing":
			return tool.installable ? t("cliTools.phase.missing") : t("cliTools.phase.missingManual");
		case "update_available":
			return t("cliTools.phase.update_available", { latest: tool.latest ?? "" });
		default:
			return t(`cliTools.phase.${tool.phase}`);
	}
}

/** The download's bytes so far, as a bar under the row while they arrive. */
function DownloadProgress({ tool }: { tool: CliToolStatus }) {
	const t = useT();
	if (!(tool.phase === "installing" || tool.phase === "updating") || tool.received === null) return null;
	const total = tool.total ?? 0;
	const text =
		total > 0
			? t("cliTools.progress", { received: formatBytes(tool.received), total: formatBytes(total) })
			: formatBytes(tool.received);
	return (
		<ProgressBar
			ariaLabel={t("cliTools.progressLabel", { name: CLI_TOOL_LABELS[tool.cli] })}
			className="mt-1"
			tone="progress"
			{...(total > 0 ? { value: tool.received / total } : {})}
			valueText={text}
		/>
	);
}

function ToolAction({ tool }: { tool: CliToolStatus }) {
	const t = useT();
	const run = useCliToolsStore(store => store.run);
	const name = CLI_TOOL_LABELS[tool.cli];
	const busy = cliToolBusy(tool.phase);
	if (!tool.installed && !busy) {
		return tool.installable ? (
			<Button
				data-testid={`cli-tools-install-${tool.cli}`}
				icon={<Download />}
				onClick={() => void run("install", tool.cli)}
				size="sm"
				variant="secondary"
			>
				{t("cliTools.install")}
			</Button>
		) : null;
	}
	if (tool.phase === "update_available" || tool.phase === "deferred_in_use") {
		return (
			<Button
				data-testid={`cli-tools-update-${tool.cli}`}
				disabled={tool.phase === "deferred_in_use"}
				icon={<RefreshCcw />}
				onClick={() => void run("update", tool.cli)}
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
			onClick={() => void run("check", tool.cli)}
			size="sm"
			variant="secondary"
		/>
	);
}

function ToolRow({ tool }: { tool: CliToolStatus }) {
	const t = useT();
	const name = CLI_TOOL_LABELS[tool.cli];
	const status = cliToolStatusText(t, tool);
	const version = tool.version ? t("cliTools.version", { version: tool.version }) : null;
	return (
		<SettingsRow
			badge={
				tool.installed && tool.source ? (
					<Badge data-testid={`cli-tools-source-${tool.cli}`} variant="muted">
						{t(`cliTools.source.${tool.source}`)}
					</Badge>
				) : undefined
			}
			className="min-w-0"
			compactControl
			control={<ToolAction tool={tool} />}
			icon={<ProviderMark provider={{ id: MARK[tool.cli], name }} />}
			id={`setting-cli-tools-${tool.cli}`}
			label={name}
		>
			<div data-cli-tools-row={tool.cli} data-phase={tool.phase}>
				<p className="flex min-w-0 flex-wrap gap-x-2 text-sc-xs text-(--sc-text-muted)">
					{version && (
						<span className="shrink-0 text-(--sc-text-secondary)" data-testid={`cli-tools-version-${tool.cli}`}>
							{version}
						</span>
					)}
					<span className="min-w-0 truncate" data-testid={`cli-tools-status-${tool.cli}`} title={status}>
						{status}
					</span>
					{tool.activeSessions > 0 && (
						<span className="shrink-0">{t("cliTools.sessions", { count: tool.activeSessions })}</span>
					)}
				</p>
				<DownloadProgress tool={tool} />
				{tool.phase === "missing" && !tool.installable && tool.downloadPage && (
					<LinkButton onClick={() => openExternal(tool.downloadPage)}>{t("cliTools.downloadPage")}</LinkButton>
				)}
				{tool.phase === "error" && tool.error && (
					<InlineNotice detail={tool.error} title={t("cliTools.errorTitle", { name })} tone="warning" />
				)}
			</div>
		</SettingsRow>
	);
}

export function CliToolsBlock() {
	const t = useT();
	const state = useCliToolsStore(store => store.state);
	const run = useCliToolsStore(store => store.run);
	const setAutoUpdate = useCliToolsStore(store => store.setAutoUpdate);
	useEffect(() => {
		void useCliToolsStore.getState().load();
	}, []);
	if (!state) return null;
	const checking = state.tools.some(tool => tool.phase === "checking");
	return (
		<SettingsSection
			actions={
				<IconButton
					data-testid="cli-tools-check-all"
					disabled={checking}
					icon={<RefreshCw />}
					label={t("cliTools.checkAll")}
					loading={checking}
					onClick={() => void run("check")}
				/>
			}
			id="settings-cli-tools"
			list
			title={t("cliTools.title")}
		>
			<SettingsSwitchRow
				checked={state.autoUpdate}
				description={t("cliTools.autoDesc")}
				icon={<RefreshCcw />}
				id="setting-cli-tools-auto-update"
				label={t("cliTools.auto")}
				onCheckedChange={next => void saveGuiPreference(TOOLS_AUTO_UPDATE_PREF, next, () => setAutoUpdate(next))}
				tipOnly
			/>
			{state.tools.map(tool => (
				<ToolRow key={tool.cli} tool={tool} />
			))}
		</SettingsSection>
	);
}

/** The inline line a CLI sign-in shows while its CLI installs (`AddAccountModal`): nothing once it is in place. */
export function CliInstallInline({ cli }: { cli: CliToolKind }) {
	const t = useT();
	const tool = useCliToolsStore(store => store.state?.tools.find(entry => entry.cli === cli));
	useEffect(() => {
		void useCliToolsStore.getState().load();
	}, []);
	if (!tool || !(tool.phase === "installing" || tool.phase === "updating")) return null;
	const name = CLI_TOOL_LABELS[cli];
	return (
		<div
			className="flex flex-col gap-1 text-sc-sm text-(--sc-text-secondary)"
			data-testid={`cli-install-inline-${cli}`}
		>
			<span>
				{t(tool.phase === "installing" ? "cliTools.inline.installing" : "cliTools.inline.updating", { name })}
			</span>
			<DownloadProgress tool={tool} />
		</div>
	);
}
