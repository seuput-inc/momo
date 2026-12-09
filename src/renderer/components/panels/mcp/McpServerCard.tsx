/**
 * MCP server row (Settings › Extensions › MCP servers): scope/transport badges, target line,
 * muted status note + quick fix button, tool count, connection status, and action menu.
 * Pure presentation; state and RPC dispatch live in ExtensionsSection.
 */

import { FlaskConical, KeyRound, Lock, MoreHorizontal, Plug, Power, RefreshCw, Trash2 } from "lucide-react";
import type { ReactNode } from "react";
import type { RpcMcpServerInfo } from "../../../../shared/rpc-types";
import { useT } from "../../../lib/i18n";
import { Badge, type BadgeVariant, Button, type ContextMenuItem, MenuButton, SettingInfo, Spinner } from "../../common";
import { McpTestResultView, type McpTestView } from "./McpFeedback";

export type McpCardAction = "enable" | "disable" | "reconnect" | "remove" | "test" | "reauth" | "adopt";
export type McpReauthPhase = "running" | "cancelling";

export const MCP_STATUS_VARIANT: Record<RpcMcpServerInfo["status"], BadgeVariant> = {
	connected: "success",
	connecting: "info",
	disconnected: "muted",
};

export const MCP_AUTH_BADGE_VARIANT: Record<NonNullable<RpcMcpServerInfo["authState"]>, BadgeVariant> = {
	none: "muted",
	authorized: "success",
	expired: "warning",
	required: "error",
};

function AuthBadge({ server }: { server: RpcMcpServerInfo }) {
	const t = useT();
	if (server.authState && server.authState !== "none") {
		return (
			<Badge dot variant={MCP_AUTH_BADGE_VARIANT[server.authState]}>
				{t(`mcp.card.auth.${server.authState}`)}
			</Badge>
		);
	}
	if (!server.authed) return null;
	return (
		<span className="inline-flex shrink-0 text-(--sc-text-muted)" title={t("extPanel.authed")}>
			<Lock aria-hidden="true" className="size-(--sc-icon-sm)" />
			<span className="sr-only">{t("extPanel.authed")}</span>
		</span>
	);
}

type Translate = (key: string, params?: Record<string, string | number>) => string;

interface McpNote {
	texts: string[];
	info?: string;
	title?: string;
	button?: { action: McpCardAction; label: string; icon?: ReactNode };
}

const SESSION_BACKENDS: Record<string, string> = {
	claude_code: "Claude Code",
	codex: "Codex",
	antigravity: "Antigravity",
};
const SESSION_REASONS = new Set(["not_allowed", "credential_sealed", "command_value", "invalid", "unsupported"]);

/**
 * On a tab of another backend: why its agent does not get this server (#186). A missing or expired sign-in is said
 * by the sign-in note; a server it gets needs no note.
 */
function sessionOut(server: RpcMcpServerInfo, t: Translate): string | null {
	const session = server.session;
	if (!session || session.passed || !session.reason || !SESSION_REASONS.has(session.reason)) return null;
	return t("mcp.session.out", {
		backend: SESSION_BACKENDS[session.backend] ?? session.backend,
		reason: t(`mcp.session.reason.${session.reason}`),
	});
}

function mcpNote(
	server: RpcMcpServerInfo,
	enabled: boolean,
	reauth: McpReauthPhase | null,
	t: Translate,
): McpNote | null {
	if (!enabled) {
		const reason = server.offReason;
		if (!reason) return null;
		const params = "tool" in reason ? { tool: reason.tool } : undefined;
		const texts = [t(`mcp.reason.${reason.kind}`, params)];
		if (reason.kind === "otherTool")
			return {
				texts,
				info: t("mcp.reason.otherTool.info", params),
				button: { action: "adopt", label: t("mcp.action.adopt") },
			};
		if (reason.kind === "offInTool" || reason.kind === "disabled")
			return { texts, button: { action: "enable", label: t("mcp.action.turnOn") } };
		return { texts };
	}
	const texts = server.alsoIn ? [t("mcp.reason.alsoIn", { tool: server.alsoIn })] : [];
	const out = sessionOut(server, t);
	if (out) texts.push(out);
	if (reauth === null && (server.authState === "required" || server.authState === "expired")) {
		texts.push(t(`mcp.signin.${server.authState}`));
		return {
			texts,
			title: server.lastError,
			button: { action: "reauth", label: t("mcp.action.signIn"), icon: <KeyRound aria-hidden /> },
		};
	}
	return texts.length > 0 ? { texts } : null;
}

export interface McpServerCardProps {
	server: RpcMcpServerInfo;
	enabled: boolean;
	busy: boolean;
	disabled: boolean;
	testing: boolean;
	testView: McpTestView | null;
	reauth: McpReauthPhase | null;
	onMenuAction: (action: McpCardAction) => void;
	onDismissTest: () => void;
	onReauthCancel: () => void;
}

export function McpServerCard({
	server,
	enabled,
	busy,
	disabled,
	testing,
	testView,
	reauth,
	onMenuAction,
	onDismissTest,
	onReauthCancel,
}: McpServerCardProps) {
	const t = useT();
	const target = (server.transport === "stdio" ? server.command : server.url) ?? server.command ?? server.url;
	const note = mcpNote(server, enabled, reauth, t);
	const noteButton = note?.button;

	const items: ContextMenuItem[] = [
		{
			id: "toggle",
			label: t(enabled ? "extPanel.action.disable" : "extPanel.action.enable"),
			icon: Power,
			onSelect: () => onMenuAction(enabled ? "disable" : "enable"),
		},
		{
			id: "reconnect",
			label: t("extPanel.action.reconnect"),
			icon: RefreshCw,
			disabled: !enabled || server.status === "connecting",
			onSelect: () => onMenuAction("reconnect"),
		},
		{
			id: "test",
			label: t("mcp.action.test"),
			icon: FlaskConical,
			disabled: testing,
			onSelect: () => onMenuAction("test"),
		},
		{
			id: "reauth",
			label: t("mcp.action.reauth"),
			icon: KeyRound,
			disabled: reauth !== null,
			onSelect: () => onMenuAction("reauth"),
		},
		{
			id: "remove",
			label: t("extPanel.action.remove"),
			icon: Trash2,
			danger: true,
			disabled: !server.scope,
			disabledReason: server.scope ? undefined : t("mcp.card.removeUnavailable"),
			onSelect: () => onMenuAction("remove"),
		},
	];

	return (
		<div className="@container flex flex-col gap-1 py-1.5">
			<div className="grid grid-cols-[auto_minmax(0,1fr)_auto] items-start gap-x-2 gap-y-1 @lg:grid-cols-[auto_minmax(0,1fr)_7.5rem_4.5rem_6.5rem_auto] @lg:items-center">
				<Plug
					aria-hidden
					className="col-start-1 row-start-1 mt-0.5 size-(--sc-icon-md) shrink-0 text-(--sc-text-muted) @lg:mt-0"
				/>
				<div className="col-start-2 row-start-1 flex min-w-0 flex-col">
					<div className="flex min-w-0 flex-wrap items-center gap-1.5">
						<span className="font-mono text-sc-md font-medium break-all text-(--sc-text)">{server.name}</span>
						<Badge variant="default">{server.transport}</Badge>
						{server.scope && <Badge variant="muted">{t(`mcp.card.scope.${server.scope}`)}</Badge>}
						{!enabled && <Badge variant="muted">{t("extPanel.disabled")}</Badge>}
						<AuthBadge server={server} />
					</div>
					{target && (
						<span
							className="line-clamp-2 font-mono text-sc-xs break-all text-(--sc-text-muted)"
							data-mcp-target
							title={target}
						>
							{target}
						</span>
					)}
					{note && (
						<p
							className="min-w-0 text-sc-xs text-(--sc-text-muted) [--hit-gap-x:6px] [--hit-gap-y:4px]"
							data-mcp-note
						>
							<span title={note.title}>{note.texts.join(" · ")}</span>
							{note.info && (
								<span className="ml-1.5 inline-flex align-middle">
									<SettingInfo text={note.info} />
								</span>
							)}
						</p>
					)}
				</div>
				<div
					className="col-span-2 col-start-2 row-start-2 flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1 @lg:contents"
					data-mcp-meta
				>
					{noteButton && (
						<Button
							className="order-3 ml-auto @lg:order-none @lg:col-start-3 @lg:row-start-1 @lg:justify-self-end"
							disabled={disabled || busy}
							icon={noteButton.icon}
							onClick={() => onMenuAction(noteButton.action)}
							size="sm"
							variant="secondary"
						>
							{noteButton.label}
						</Button>
					)}
					<span className="order-2 shrink-0 text-sc-sm tabular-nums text-(--sc-text-muted) @lg:order-none @lg:col-start-4 @lg:row-start-1 @lg:justify-self-end">
						{t("extPanel.tools", { count: server.toolCount })}
					</span>
					<Badge
						className="order-1 @lg:order-none @lg:col-start-5 @lg:row-start-1 @lg:justify-self-start"
						dot
						pulse={server.status === "connecting"}
						variant={MCP_STATUS_VARIANT[server.status]}
					>
						{t(`extPanel.status.${server.status}`)}
					</Badge>
				</div>
				{busy ? (
					<span className="col-start-3 row-start-1 flex size-(--sc-control-sm) shrink-0 items-center justify-center @lg:col-start-6">
						<Spinner size="sm" />
					</span>
				) : (
					<MenuButton
						align="end"
						className="col-start-3 row-start-1 @lg:col-start-6"
						disabled={disabled}
						icon={<MoreHorizontal />}
						items={items}
						label={t("extPanel.mcp.menu", { name: server.name })}
						size="sm"
					/>
				)}
			</div>
			{(testing || testView) && <McpTestResultView onDismiss={onDismissTest} testing={testing} view={testView} />}
			{reauth !== null && (
				<div className="flex items-center gap-2" role="status">
					<Spinner size="sm" />
					<span className="min-w-0 flex-1 text-sc-sm text-(--sc-text-muted)">{t("mcp.reauth.running")}</span>
					<Button disabled={reauth === "cancelling"} onClick={onReauthCancel} size="sm" variant="ghost">
						{t(reauth === "cancelling" ? "mcp.reauth.cancelling" : "mcp.reauth.cancel")}
					</Button>
				</div>
			)}
		</div>
	);
}
