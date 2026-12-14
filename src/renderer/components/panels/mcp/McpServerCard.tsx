/**
 * MCP server row (Settings › Extensions › MCP servers): scope/transport badges, target line,
 * muted status note + quick fix button, tool count, connection status, and action menu.
 * Pure presentation; state and RPC dispatch live in ExtensionsSection.
 */

import {
	ChevronDown,
	ChevronRight,
	FlaskConical,
	KeyRound,
	Lock,
	MoreHorizontal,
	Pencil,
	Plug,
	Power,
	RefreshCw,
	Trash2,
} from "lucide-react";
import { type ReactNode, useState } from "react";
import type { RpcMcpServerInfo } from "../../../../shared/rpc-types";
import { useT } from "../../../lib/i18n";
import {
	Badge,
	type BadgeVariant,
	Button,
	type ContextMenuItem,
	IconButton,
	MenuButton,
	Spinner,
	Switch,
} from "../../common";
import { McpTestResultView, type McpTestView } from "./McpFeedback";

export type McpCardAction = "enable" | "disable" | "reconnect" | "remove" | "test" | "reauth" | "adopt" | "edit";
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
	title?: string;
	button?: { action: McpCardAction; label: string; icon?: ReactNode };
}

const SESSION_BACKENDS: Record<string, string> = {
	claude_code: "Claude Code",
	codex: "Codex",
	antigravity: "Antigravity",
	direct_api: "Direct API",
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
				button: { action: "adopt", label: t("mcp.action.adopt") },
			};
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
	const [expanded, setExpanded] = useState(false);
	const names = server.toolNames ?? [];
	const needsAuth = server.authState === "required" || server.authState === "expired";
	const failed = testView?.kind === "error" || (!testView && server.lastError && server.status !== "connected");
	const status = testView?.kind === "ok" ? "connected" : server.status;
	const switchable = enabled || !server.offReason || ["disabled", "offInTool"].includes(server.offReason.kind);
	const canTest = enabled && !testing && !busy && !disabled && !reauth;
	const toggle = () => onMenuAction(enabled ? "disable" : "enable");

	const items: ContextMenuItem[] = [
		{
			id: "toggle",
			label: t(enabled ? "extPanel.action.disable" : "extPanel.action.enable"),
			icon: Power,
			onSelect: toggle,
			disabled: !switchable,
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
			disabled: !canTest,
			onSelect: () => onMenuAction("test"),
		},
		{
			id: "reauth",
			label: t("mcp.action.reauth"),
			icon: KeyRound,
			disabled: reauth !== null || !enabled,
			onSelect: () => onMenuAction("reauth"),
		},
		{
			id: "edit",
			label: t("mcp.hub.edit"),
			icon: Pencil,
			disabled: !server.scope || !server.edit,
			onSelect: () => onMenuAction("edit"),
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
		<div className="@container flex min-w-0 flex-col gap-1 py-2" data-mcp-row={server.name}>
			<div
				className={
					enabled
						? "flex min-w-0 flex-col gap-1 @min-[38rem]:flex-row @min-[38rem]:items-center"
						: "flex min-w-0 items-center gap-1"
				}
			>
				<div className="flex min-w-0 flex-1 items-start gap-2">
					<Plug aria-hidden className="mt-0.5 size-(--sc-icon-md) shrink-0 text-(--sc-text-muted)" />
					<div className="min-w-0 flex-1">
						<div className="flex flex-wrap items-center gap-1">
							<span className="mr-1 text-sc-md font-medium break-all">{server.name}</span>
							<Badge>{server.transport}</Badge>
							{server.scope && <Badge variant="muted">{t(`mcp.card.scope.${server.scope}`)}</Badge>}
							{enabled && <AuthBadge server={server} />}
							{!enabled ? (
								<Badge dot variant="muted">
									{t("mcp.hub.off")}
								</Badge>
							) : needsAuth ? null : failed ? (
								<Badge dot variant="error">
									{t("mcp.hub.error")}
								</Badge>
							) : (
								<Badge dot variant={MCP_STATUS_VARIANT[status]}>
									{t(`extPanel.status.${status}`)}
								</Badge>
							)}
						</div>
						{target && (
							<div
								className="truncate font-mono text-sc-xs text-(--sc-text-muted)"
								data-mcp-target
								title={target}
							>
								{target}
							</div>
						)}
						{note && (
							<p className="break-words text-sc-xs text-(--sc-text-muted)" data-mcp-note title={note.title}>
								{note.texts.join(" · ")}
							</p>
						)}
					</div>
				</div>
				<div className="flex shrink-0 flex-wrap items-center justify-end gap-1">
					{noteButton && (
						<span data-mcp-meta>
							<Button
								className="min-h-9"
								disabled={disabled || busy}
								icon={noteButton.icon}
								onClick={() => onMenuAction(noteButton.action)}
								size="sm"
								variant="secondary"
							>
								{noteButton.label}
							</Button>
						</span>
					)}
					{enabled && (
						<>
							<Button
								size="sm"
								variant="ghost"
								className="min-h-9"
								disabled={!canTest}
								aria-expanded={expanded || !!testView}
								icon={expanded || testView ? <ChevronDown /> : <ChevronRight />}
								onClick={() => {
									if (testView) {
										onDismissTest();
										setExpanded(false);
									} else if (names.length) setExpanded(!expanded);
									else onMenuAction("test");
								}}
							>
								{t("extPanel.tools", {
									count: testView?.kind === "ok" ? testView.toolCount : server.toolCount,
								})}
							</Button>
							<IconButton
								className="min-h-9 min-w-9"
								disabled={!canTest}
								label={t("mcp.action.test")}
								icon={<FlaskConical />}
								onClick={() => {
									setExpanded(false);
									onMenuAction("test");
								}}
							/>
						</>
					)}
					{switchable && (
						<Switch
							className="min-h-9 min-w-9 justify-center"
							label={`${server.name} ${t(enabled ? "extPanel.action.disable" : "mcp.action.turnOn")}`}
							checked={enabled}
							disabled={disabled || busy || testing || !!reauth}
							onCheckedChange={toggle}
						/>
					)}
					<MenuButton
						align="end"
						className="min-h-9 min-w-9"
						disabled={disabled || busy || testing || !!reauth}
						icon={<MoreHorizontal />}
						items={items}
						label={t("extPanel.mcp.menu", { name: server.name })}
						size="sm"
					/>
				</div>
			</div>
			{enabled && expanded && !testView && (
				<div className="flex max-h-48 flex-wrap gap-1 overflow-y-auto px-1 py-1" data-mcp-tools>
					{names.map(name => (
						<code
							key={name}
							className="rounded-(--sc-radius-xs) bg-(--sc-selected) px-2 py-1 text-sc-xs break-all"
						>
							{name}
						</code>
					))}
				</div>
			)}
			{enabled && (testing || testView) && (
				<McpTestResultView onDismiss={onDismissTest} testing={testing} view={testView} />
			)}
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
