/**
 * Tool-approval card for the sidecar's approval `select` (see
 * `isApprovalRequest`). It renders as the docked prompt card above the
 * composer (like the Claude app's permission prompt): tool name, capability
 * tier badge, a monospace args preview, then numbered choices in stock's
 * order (`approvalChoices`): under "Ask and remember" the folder or target to
 * remember for this session, then for every session; this call only; "Approve
 * <subject> for this session" when stock offers it; Deny. Focus lands on the
 * card, never on an approval; Deny (or Escape) answers "Deny". The call-only
 * approval is the default answer (Orca's approval card): its number is filled
 * and the first Tab from the card reaches it. The arguments read three lines
 * with Details to open the rest (Orca's quiet approval detail).
 */

import { ChevronDown, ShieldAlert, Terminal } from "lucide-react";
import { useLayoutEffect, useMemo, useRef, useState } from "react";
import {
	APPROVAL_TITLE_PREFIX,
	APPROVE_DENY,
	type ApprovalGrantChoice,
	approvalChoices,
	sessionApprovalSubject,
} from "../../../../shared/tool-approval";
import { cx, formatElapsed } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { useNowTick } from "../../../lib/now-tick";
import type { ApprovalSelect } from "../../../stores/extension-ui";
import { Badge, type BadgeVariant, ChoiceList } from "../../common";
import { PromptCard, TimeoutFooter } from "./PromptCard";

export type ApprovalResponse = { value: string } | { confirmed: boolean } | { cancelled: true };

const READ_TOOLS = new Set([
	"read",
	"grep",
	"glob",
	"ls",
	"find",
	"lsp",
	"web_search",
	"inspect_image",
	"recall",
	"get_branch_messages",
]);

const WRITE_TOOLS = new Set([
	"edit",
	"write",
	"ast_edit",
	"apply_patch",
	"memory_edit",
	"retain",
	"reflect",
	"learn",
	"manage_skill",
	"set_session_name",
	"todo",
	"goal",
]);

/** Tier badge: read=green, write=yellow, exec=red (default tier is exec). */
function tierFor(toolName: string): { key: string; variant: BadgeVariant } {
	if (READ_TOOLS.has(toolName)) return { key: "approval.tier.read", variant: "success" };
	if (WRITE_TOOLS.has(toolName)) return { key: "approval.tier.write", variant: "warning" };
	return { key: "approval.tier.exec", variant: "error" };
}

/** How long the agent has waited on this approval, counted from its arrival (queued time included); "" before a second. */
function useWaitedFor(since: number | undefined): string {
	const now = useNowTick(since !== undefined);
	return since === undefined ? "" : formatElapsed(now - since);
}

/** The card's words for each remembering answer, by what it covers and for how long. */
const GRANT_LABELS: Record<`${ApprovalGrantChoice["kind"]}:${"session" | "always"}`, string> = {
	"folder:session": "approval.grant.folder",
	"folder:always": "approval.grant.folderAlways",
	"file:session": "approval.grant.file",
	"file:always": "approval.grant.fileAlways",
	"target:session": "approval.grant.target",
	"target:always": "approval.grant.targetAlways",
};

function grantKey(grant: ApprovalGrantChoice): keyof typeof GRANT_LABELS {
	return `${grant.kind}:${grant.always ? "always" : "session"}`;
}

/** Lines a closed preview shows (Orca's `line-clamp-3`). */
const PREVIEW_LINES = 3;

/**
 * The call's arguments, three lines until Details opens the rest (Orca's use-native-chat-approval-quiet-detail):
 * Details shows when the text has more lines than that or wraps past them in a narrow pane.
 */
function ApprovalArgs({ body }: { body: string }) {
	const t = useT();
	const [open, setOpen] = useState(false);
	const [clamped, setClamped] = useState(false);
	const ref = useRef<HTMLPreElement>(null);
	// biome-ignore lint/correctness/useExhaustiveDependencies: new arguments are measured again.
	useLayoutEffect(() => {
		const node = ref.current;
		if (!node || open) return;
		const measure = () => setClamped(node.scrollHeight > node.clientHeight + 1);
		measure();
		// A narrower pane can wrap a short command past the clamp.
		if (typeof ResizeObserver === "undefined") return;
		const observer = new ResizeObserver(measure);
		observer.observe(node);
		return () => observer.disconnect();
	}, [body, open]);
	const toggle = open || clamped || body.split("\n").length > PREVIEW_LINES;
	return (
		<>
			<pre
				className={cx(
					"font-mono text-sc-sm leading-(--sc-leading-normal) break-words whitespace-pre-wrap text-(--sc-text)",
					!open && "line-clamp-3",
				)}
				data-approval-args={open ? "open" : "clamped"}
				ref={ref}
			>
				{body}
			</pre>
			{toggle && (
				<button
					aria-expanded={open}
					className="mt-1.5 inline-flex h-6 items-center gap-0.5 rounded-(--sc-radius-md) px-1.5 -ms-1.5 text-sc-xs font-medium text-(--sc-text-muted) transition-colors hover:bg-(--sc-hover) hover:text-(--sc-text) focus-visible:outline-2 focus-visible:outline-(--sc-focus-ring)"
					data-approval-details
					onClick={() => setOpen(!open)}
					type="button"
				>
					{t("approval.details")}
					<ChevronDown aria-hidden className={cx("size-3.5", open && "rotate-180")} />
				</button>
			)}
		</>
	);
}

export function ApprovalCard({
	request,
	onRespond,
	remaining,
	arrivedAt,
}: {
	request: ApprovalSelect;
	onRespond: (response: ApprovalResponse) => void;
	/** Milliseconds before omp stops waiting; null without a timeout. */
	remaining: number | null;
	arrivedAt: number | undefined;
}) {
	const t = useT();
	const { toolName, body } = useMemo(() => {
		const lines = request.title.split("\n");
		const first = lines[0] ?? "";
		const name = first.startsWith(APPROVAL_TITLE_PREFIX) ? first.slice(APPROVAL_TITLE_PREFIX.length).trim() : first;
		const rest = lines.slice(1).join("\n").trim();
		return { toolName: name || t("approval.unknownTool"), body: rest };
	}, [request.title, t]);

	const tier = tierFor(toolName);
	const waited = useWaitedFor(arrivedAt);
	const deny = () => onRespond({ value: APPROVE_DENY });
	const offered = approvalChoices(request);
	const session = offered?.session;
	const choices = [
		...(offered?.grants ?? []).map(grant => ({
			key: grant.option,
			label: t(GRANT_LABELS[grantKey(grant)], { folder: grant.folder ?? "" }),
		})),
		{
			key: offered?.once ?? "Approve",
			label: t(offered?.grants.length ? "approval.approveOnce" : "approval.approve"),
			primary: true,
		},
		...(session
			? [{ key: session, label: t("approval.approveSession", { subject: sessionApprovalSubject(session) }) }]
			: []),
		{ key: APPROVE_DENY, label: t("approval.deny"), tone: "danger" as const },
	];
	const choose = (key: string) => (key === APPROVE_DENY ? deny() : onRespond({ value: key }));

	return (
		<PromptCard
			digitCount={choices.length}
			footer={
				(waited || remaining !== null) && (
					<span className="ml-auto flex items-center gap-3">
						{waited && (
							<span className="text-sc-xs tabular-nums text-(--sc-text-muted)" data-approval-waited>
								{t("approval.waitedFor", { time: waited })}
							</span>
						)}
						<TimeoutFooter remaining={remaining} />
					</span>
				)
			}
			headerAside={
				<Badge dot variant={tier.variant}>
					{t(tier.key)}
				</Badge>
			}
			icon={ShieldAlert}
			iconClassName="text-(--sc-warning)"
			label={t("approval.title")}
			onCancel={deny}
			onDigit={n => {
				const choice = choices[n - 1];
				if (choice) choose(choice.key);
			}}
		>
			<div className="mb-3 overflow-hidden rounded-(--sc-radius-lg) border border-(--sc-code-border) bg-(--sc-code-bg)">
				<div className="flex items-center gap-2 border-b border-(--sc-divider) bg-(--sc-surface-1) px-3 py-1.5">
					<Terminal aria-hidden className="size-3.5 shrink-0 text-(--sc-text-muted)" />
					<span className="truncate font-mono text-sc-sm font-semibold text-(--sc-text)">{toolName}</span>
				</div>
				<div className="max-h-[30vh] overflow-y-auto px-3 py-2.5">
					{body ? (
						<ApprovalArgs body={body} />
					) : (
						<span className="text-sc-sm text-(--sc-text-muted) italic">{t("approval.noArgs")}</span>
					)}
				</div>
			</div>
			<ChoiceList choices={choices} onChoose={choose} />
		</PromptCard>
	);
}
