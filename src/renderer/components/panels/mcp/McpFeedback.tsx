/**
 * Shared MCP feedback: inline connection-test result view (success tool list / failure error).
 * Used by both McpServerWizard and McpServerCard.
 */

import { X } from "lucide-react";
import { cx } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { IconButton, Spinner } from "../../common";

export const MCP_TEST_SHOWN_LIMIT = 10;

export type McpTestView =
	| { kind: "ok"; toolCount: number; shown: string[]; extra: number }
	| { kind: "error"; error: string };

/** Map a raw mcp_test `data` payload onto the inline result view model. */
export function summarizeMcpTestData(data: unknown, limit = MCP_TEST_SHOWN_LIMIT): McpTestView {
	const payload = data as { ok?: boolean; toolNames?: string[]; toolCount?: number; error?: string } | undefined;
	if (payload?.ok !== true) return { kind: "error", error: payload?.error ?? "" };
	const names = payload.toolNames ?? [];
	const toolCount = payload.toolCount ?? names.length;
	const shown = names.slice(0, limit);
	return { kind: "ok", toolCount, shown, extra: Math.max(0, Math.max(names.length, toolCount) - shown.length) };
}

export function McpTestResultView({
	testing,
	view,
	onDismiss,
	className,
}: {
	testing?: boolean;
	view: McpTestView | null;
	onDismiss?: () => void;
	className?: string;
}) {
	const t = useT();
	if (testing) {
		return (
			<div className={cx("flex items-center gap-2 py-1", className)}>
				<Spinner size="sm" />
				<span className="text-sc-sm text-(--sc-text-muted)">{t("mcp.wizard.testing")}</span>
			</div>
		);
	}
	if (!view) return null;
	const isError = view.kind === "error";
	return (
		<div
			className={cx(
				"rounded-(--sc-radius-md) border px-3 py-2",
				isError
					? "border-[color-mix(in_srgb,var(--sc-danger)_28%,transparent)] bg-(--sc-danger-soft)"
					: "border-[color-mix(in_srgb,var(--sc-success)_28%,transparent)] bg-(--sc-success-soft)",
				className,
			)}
		>
			<div className={cx("flex gap-2", isError ? "items-start" : "items-center")}>
				{isError ? (
					<div className="min-w-0 flex-1">
						<span className="mb-0.5 block text-sc-sm font-medium text-(--sc-danger)">{t("mcp.test.failed")}</span>
						<span className="block font-mono text-sc-xs break-all whitespace-pre-wrap text-(--sc-text-secondary)">
							{view.error || t("mcp.test.unknownError")}
						</span>
					</div>
				) : (
					<span className="min-w-0 flex-1 text-sc-sm font-medium text-(--sc-success)">
						{view.toolCount > 0 ? t("mcp.test.ok", { count: view.toolCount }) : t("mcp.test.okNoTools")}
					</span>
				)}
				{onDismiss && (
					<IconButton
						className="-my-1 -mr-1.5 min-h-9 min-w-9"
						icon={<X />}
						label={t("mcp.test.dismiss")}
						onClick={onDismiss}
						size="sm"
					/>
				)}
			</div>
			{!isError && view.shown.length > 0 && (
				<div className="mt-1 flex max-h-48 flex-wrap overflow-y-auto items-center gap-1">
					{view.shown.map(name => (
						<code
							className="break-all rounded-(--sc-radius-xs) bg-(--sc-selected) px-1.5 py-px font-mono text-sc-xs text-(--sc-text-secondary)"
							key={name}
						>
							{name}
						</code>
					))}
					{view.extra > 0 && (
						<span className="text-sc-xs text-(--sc-text-muted)">{t("mcp.test.more", { count: view.extra })}</span>
					)}
				</div>
			)}
		</div>
	);
}
