/**
 * Reusable status badges, tone mappers, and capability pills for agent backends.
 * All styling uses semantic `--sc-*` tokens through the kit's `Badge`, `StatusDot`, and `Tooltip`.
 */

import type {
	AgentCapabilities,
	AuthReadiness,
	CapabilityRequirementKey,
	HealthStatus,
	InstallStatus,
} from "../../../shared/agent-backends";
import { Badge, type BadgeVariant, type StatusTone, Tooltip } from "../common";
import type { AgentBackendsCopy } from "./copy";

export function installStatusVariant(status: InstallStatus): BadgeVariant {
	switch (status) {
		case "available":
			return "success";
		case "version_too_old":
			return "warning";
		case "unauthenticated":
			return "attention";
		case "missing":
			return "default";
		case "broken":
			return "error";
	}
}

export function installStatusTone(status: InstallStatus): StatusTone {
	switch (status) {
		case "available":
			return "success";
		case "version_too_old":
			return "warning";
		case "unauthenticated":
			return "attention";
		case "missing":
			return "neutral";
		case "broken":
			return "danger";
	}
}

export function healthStatusVariant(status: HealthStatus): BadgeVariant {
	switch (status) {
		case "healthy":
			return "success";
		case "degraded":
			return "warning";
		case "unauthenticated":
			return "attention";
		case "unavailable":
			return "error";
	}
}

export function authReadinessVariant(auth: AuthReadiness): BadgeVariant {
	switch (auth) {
		case "ready":
			return "success";
		case "managed_by_cli":
			return "info";
		case "missing_credentials":
			return "attention";
		case "not_required":
		case "unknown":
			return "muted";
	}
}

export type DisplayedCapabilityKey =
	| "streaming_text"
	| "structured_tool_calls"
	| "resume"
	| "idle_hibernation"
	| "mcp_bridge"
	| "no_external_cli";

export const PANEL_FILTER_CAPABILITIES: readonly DisplayedCapabilityKey[] = [
	"streaming_text",
	"structured_tool_calls",
	"resume",
	"idle_hibernation",
	"no_external_cli",
] as const;

export function supportedCapabilityKeys(caps: AgentCapabilities): DisplayedCapabilityKey[] {
	const keys: DisplayedCapabilityKey[] = [];
	if (caps.streamingText) keys.push("streaming_text");
	if (caps.structuredToolCalls) keys.push("structured_tool_calls");
	if (caps.resume) keys.push("resume");
	if (caps.idleHibernation) keys.push("idle_hibernation");
	if (caps.mcpBridge) keys.push("mcp_bridge");
	if (!caps.requiresExternalCli) keys.push("no_external_cli");
	return keys;
}

export function CapabilityPills({
	capabilities,
	copy,
	size = "xs",
}: {
	capabilities: AgentCapabilities;
	copy: AgentBackendsCopy;
	size?: "xs" | "sm";
}) {
	const keys = supportedCapabilityKeys(capabilities);
	if (keys.length === 0) return null;
	return (
		<div className="flex flex-wrap items-center gap-1" data-backend-capabilities>
			{keys.map(key => {
				const text = copy.capabilities[key];
				return (
					<Tooltip content={text.full} key={key}>
						<Badge data-capability={key} size={size} variant={key === "no_external_cli" ? "info" : "default"}>
							{text.short}
						</Badge>
					</Tooltip>
				);
			})}
		</div>
	);
}

export function capabilityLabel(key: string, copy: AgentBackendsCopy): string {
	const known = copy.capabilities[key as CapabilityRequirementKey];
	return known ? known.short : key;
}
