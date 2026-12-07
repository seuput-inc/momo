/**
 * Memory › Overview: the server's status, the project the page shows, its counts, the last capture, the disk size, the
 * console, the terminal omp and the privacy line. One line a row; every explanation is a tooltip. Memory and learning
 * are always on (29 Oct 2026): there is no switch.
 */
import { FolderOpen, KeyRound, RefreshCw, SquareTerminal } from "lucide-react";
import type { ReactNode } from "react";
import type {
	AiMemoryOverview,
	AiMemoryPhase,
	AiMemoryProject,
	AiMemoryProjectRef,
	AiMemoryState,
} from "../../../../shared/ai-memory";
import { formatBytes, formatTimeAgo } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { Badge, Button, CopyButton, IconButton, InlineNotice, SettingInfo } from "../../common";
import { SettingsRow } from "../SettingsLayout";
import { isNothingRemembered, projectLabel, projectsErrorKey, useMemoryAction } from "./memory-ui";
import { projectKey, useMemoryRead } from "./use-memory-read";

export { isNothingRemembered };

export function MemoryOverview({
	state,
	project,
	projects,
	projectsLoading = false,
	projectsError = null,
	projectsRetrying = false,
	onRetryProjects,
}: {
	state: AiMemoryState;
	project: AiMemoryProjectRef | null;
	projects: readonly AiMemoryProject[];
	/** The project list has not been read yet: no answer, no failure. */
	projectsLoading?: boolean;
	/** Why the project list could not be read, while none is known: never shown as "nothing remembered". */
	projectsError?: string | null;
	/** A Try again of the project list is in flight: the button stays pressed so it never sends a second read. */
	projectsRetrying?: boolean;
	onRetryProjects?: () => void;
}) {
	const t = useT();
	const { busy, run } = useMemoryAction();
	const starting = state.phase === "starting";
	const unsupported = state.phase === "unsupported";
	const problem = state.phase === "failed" || state.phase === "unreachable";
	const ready = state.phase === "ready";
	const stats = state.stats;
	const overview = useMemoryRead<AiMemoryOverview>(ready && project ? `overview/${projectKey(project)}` : null, () =>
		project ? window.omp.aiMemory.overview(project) : Promise.reject(new Error("no project")),
	);
	const counts =
		overview.data ??
		(stats ? { pages: stats.pages, sessions: stats.sessions, observations: stats.observations } : null);
	const listed = ready && !projectsLoading && !projectsError;
	const nothingRemembered = isNothingRemembered(listed, projects, stats);
	const data = overview.data;
	const activityTip = data
		? t("memory.overview.last.info", {
				sessions: data.activity7d.sessions,
				observations: data.activity7d.observations,
				pages: data.activity7d.pagesUpdated,
				handoffs: data.openHandoffs,
				stale: data.health.stale,
				duplicates: data.health.duplicates,
				orphans: data.health.orphans,
			})
		: t("memory.overview.last.none");
	const lastCaptureText = data
		? data.lastCaptureAt
			? formatTimeAgo(data.lastCaptureAt)
			: t("memory.overview.last.never")
		: nothingRemembered
			? t("memory.overview.last.never")
			: ready && !overview.error && !projectsError && (projectsLoading || project)
				? t("common.loading")
				: t("memory.overview.unknown");
	const scopeText =
		projects.length > 1
			? t("memory.overview.projects", { count: projects.length })
			: project
				? projectLabel(project)
				: nothingRemembered
					? t("memory.overview.scope.none")
					: listed
						? t(stats ? "memory.overview.scope.unsorted" : "memory.overview.unknown")
						: ready
							? t("common.loading")
							: t("memory.overview.unknown");
	const statusFooter = unsupported ? (
		<InlineNotice title={t(`memory.overview.unsupported.${state.unsupported ?? "platform"}`)} tone="danger" />
	) : state.phase === "unreachable" ? (
		<InlineNotice title={t("memory.overview.unreachableReason")} tone="danger" />
	) : state.detail && problem ? (
		<InlineNotice detail={state.detail} title={t(`memory.phase.${state.phase}`)} tone="danger" />
	) : undefined;

	return (
		<>
			<SettingsRow
				compactControl
				control={
					<span className="flex min-w-0 items-center gap-2 text-sc-sm text-(--sc-text-secondary)">
						<span className="flex min-w-0 items-center gap-2" data-memory-phase={state.phase} data-memory-status>
							{state.phase !== "ready" && (
								<Badge variant={statusVariant(state.phase)}>{t(`memory.phase.${state.phase}`)}</Badge>
							)}
							<span className="truncate">{statusDetail(t, state)}</span>
						</span>
						{problem && (
							<Button
								icon={<RefreshCw />}
								loading={busy === "retry"}
								onClick={() => void run("retry", () => window.omp.aiMemory.retry())}
								size="sm"
								variant="secondary"
							>
								{t("memory.overview.retry")}
							</Button>
						)}
					</span>
				}
				footer={statusFooter}
				id="setting-aiMemory-status"
				label={t("memory.overview.status")}
				tipOnly
			/>
			{!unsupported && (
				<>
					<SettingsRow
						compactControl
						control={
							projects.length === 0 && projectsError ? (
								<span className="flex min-w-0 items-center gap-2" data-memory-scope-failed>
									<span
										className="truncate text-sc-sm text-(--sc-text-secondary)"
										data-memory-scope
										title={projectsError}
									>
										{t(projectsErrorKey(projectsError))}
									</span>
									{onRetryProjects && (
										<Button
											icon={<RefreshCw />}
											loading={projectsRetrying}
											onClick={onRetryProjects}
											size="sm"
											variant="secondary"
										>
											{t("memory.overview.retry")}
										</Button>
									)}
								</span>
							) : (
								<span className="truncate text-sc-sm text-(--sc-text-secondary)" data-memory-scope>
									{scopeText}
								</span>
							)
						}
						id="setting-aiMemory-scope"
						label={t("memory.overview.scope")}
						tipOnly
					/>
					{counts && (
						<SettingsRow
							compactControl
							control={valueText(
								"data-memory-counts",
								t("memory.overview.counts.value", {
									pages: counts.pages,
									sessions: counts.sessions,
									observations: counts.observations,
								}),
							)}
							id="setting-aiMemory-counts"
							label={t("memory.overview.counts")}
							tipOnly
						/>
					)}
					<SettingsRow
						compactControl
						control={valueText("data-memory-last", lastCaptureText)}
						description={activityTip}
						id="setting-aiMemory-last"
						label={t("memory.overview.last")}
						tipOnly
					/>
					<SettingsRow
						compactControl
						control={valueText(
							"data-memory-disk",
							stats ? formatBytes(stats.diskBytes) : t("memory.overview.unknown"),
						)}
						id="setting-aiMemory-disk"
						label={t("memory.overview.disk")}
						tipOnly
					/>
					<SettingsRow
						control={
							<span className="flex min-w-0 items-center gap-3">
								<span
									className="max-w-48 truncate font-mono text-sc-xs text-(--sc-text-muted)"
									data-memory-dir
									title={state.dataDir ?? ""}
								>
									{state.dataDir ?? t("memory.overview.unknown")}
								</span>
								<Button
									disabled={!state.dataDir}
									icon={<FolderOpen />}
									loading={busy === "reveal"}
									onClick={() => void run("reveal", () => window.omp.aiMemory.revealData())}
									size="sm"
									variant="secondary"
								>
									{t("memory.overview.reveal")}
								</Button>
								{state.dataDir && <CopyButton label={t("memory.overview.copyPath")} text={state.dataDir} />}
							</span>
						}
						id="setting-aiMemory-data"
						label={t("memory.overview.data")}
						tipOnly
					/>
					<SettingsRow
						compactControl
						control={
							<span className="inline-flex items-center gap-1">
								<Button
									aria-label={t("memory.overview.console.open")}
									disabled={!ready}
									loading={busy === "console"}
									onClick={() => void run("console", () => window.omp.aiMemory.openWeb())}
									size="sm"
									variant="secondary"
								>
									{t("memory.overview.console.openShort")}
								</Button>
								<IconButton
									disabled={state.phase !== "ready" && state.phase !== "unreachable"}
									icon={<KeyRound />}
									label={t("memory.overview.password")}
									loading={busy === "password"}
									onClick={() =>
										void run(
											"password",
											() => window.omp.aiMemory.copyWebPassword(),
											t("memory.overview.passwordCopied"),
										)
									}
									size="sm"
								/>
							</span>
						}
						id="setting-aiMemory-console"
						label={t("memory.overview.console")}
						tipOnly
					/>
					<SettingsRow
						compactControl
						control={
							<span className="flex min-w-0 items-center gap-2">
								{state.wiring.terminal && (
									<span data-memory-terminal>
										<Badge variant="success">{t("memory.overview.terminal.connected")}</Badge>
									</span>
								)}
								<Button
									aria-label={t(
										state.wiring.terminal
											? "memory.overview.terminal.remove"
											: "memory.overview.terminal.connect",
									)}
									disabled={starting || busy !== null}
									icon={<SquareTerminal />}
									loading={busy === "terminal"}
									onClick={() =>
										void run(
											"terminal",
											() => window.omp.aiMemory.setTerminal(!state.wiring.terminal),
											t(
												state.wiring.terminal
													? "memory.overview.terminal.removed"
													: "memory.overview.terminal.done",
											),
										)
									}
									size="sm"
									variant="secondary"
								>
									{t(
										state.wiring.terminal
											? "memory.overview.terminal.removeShort"
											: "memory.overview.terminal.use",
									)}
								</Button>
							</span>
						}
						id="setting-aiMemory-terminal"
						label={t("memory.overview.terminal")}
						tipOnly
					/>
				</>
			)}
			<SettingsRow
				badge={<SettingInfo text={t("memory.overview.privacy.info")} />}
				description={
					<span className="text-(--sc-text-secondary)" data-memory-privacy>
						{t("memory.overview.privacy.line")}
					</span>
				}
				id="settings-memory-privacy"
				label={t("memory.overview.privacy")}
			/>
		</>
	);
}

/** A read-only row value; `attr` is the data attribute the row's tests and styles read. */
function valueText(attr: string, text: ReactNode) {
	return (
		<span className="text-sc-sm text-(--sc-text-secondary)" {...{ [attr]: true }}>
			{text}
		</span>
	);
}

function statusVariant(phase: AiMemoryPhase) {
	if (phase === "failed") return "error";
	if (phase === "unreachable") return "warning";
	return "muted";
}

function statusDetail(t: ReturnType<typeof useT>, state: AiMemoryState): string {
	if (state.phase === "starting" && state.step)
		return t("memory.phase.startingStep", { step: t(`memory.step.${state.step}`) });
	return state.version ? `v${state.version}` : "";
}
