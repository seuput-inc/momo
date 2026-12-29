/** Tool-approval prompt card docked above the composer. */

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
import { approvalToolLabel } from "../../../lib/question-inbox";
import type { ApprovalSelect } from "../../../stores/extension-ui";
import { Badge, type BadgeVariant, Button, ChoiceList } from "../../common";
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
const GRANT_LABELS: Record<`${ApprovalGrantChoice["kind"]}:${"session" | "always"}`, string> = {
	"folder:session": "approval.grant.folder",
	"folder:always": "approval.grant.folderAlways",
	"file:session": "approval.grant.file",
	"file:always": "approval.grant.fileAlways",
	"target:session": "approval.grant.target",
	"target:always": "approval.grant.targetAlways",
};
const PREVIEW_LINES = 3;

function tierFor(toolName: string): { key: string; variant: BadgeVariant } {
	if (READ_TOOLS.has(toolName)) return { key: "approval.tier.read", variant: "success" };
	if (WRITE_TOOLS.has(toolName)) return { key: "approval.tier.write", variant: "warning" };
	return { key: "approval.tier.exec", variant: "error" };
}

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
				<Button
					aria-expanded={open}
					className="mt-1.5 -ms-1.5 text-(--sc-text-muted)"
					data-approval-details
					onClick={() => setOpen(!open)}
					size="sm"
					trailingIcon={<ChevronDown aria-hidden className={cx(open && "rotate-180")} />}
					variant="ghost"
				>
					{t("approval.details")}
				</Button>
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
	remaining: number | null;
	arrivedAt: number | undefined;
}) {
	const t = useT();
	const reason =
		typeof request.codexApprovalReason === "string" || request.codexApprovalReason === null
			? request.codexApprovalReason
			: undefined;
	const { toolName, body } = useMemo(() => {
		// The host also includes the reason in the title for older viewers.
		const title =
			reason && request.title.endsWith(`\n${reason}`) ? request.title.slice(0, -reason.length - 1) : request.title;
		const [first = "", ...rest] = title.split("\n");
		const name = first.startsWith(APPROVAL_TITLE_PREFIX) ? first.slice(APPROVAL_TITLE_PREFIX.length).trim() : first;
		return { toolName: name || t("approval.unknownTool"), body: rest.join("\n").trim() };
	}, [request.title, reason, t]);

	const tier = tierFor(toolName);
	const now = useNowTick(arrivedAt !== undefined);
	const waited = arrivedAt === undefined ? "" : formatElapsed(now - arrivedAt);
	const deny = () => onRespond({ value: APPROVE_DENY });
	const offered = approvalChoices(request);
	const session = offered?.session;
	const sessionSubject = session ? approvalToolLabel(sessionApprovalSubject(session)) : "";
	const choices = [
		...(offered?.grants ?? []).map(grant => ({
			key: grant.option,
			label: t(GRANT_LABELS[`${grant.kind}:${grant.always ? "always" : "session"}`], {
				folder: grant.folder ?? "",
			}),
		})),
		{
			key: offered?.once ?? "Approve",
			label: t(offered?.grants.length ? "approval.approveOnce" : "approval.approve"),
			primary: true,
		},
		...(session ? [{ key: session, label: t("approval.approveSession", { subject: sessionSubject }) }] : []),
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
			<div className="mb-3 overflow-hidden rounded-(--sc-radius-lg) border border-(--sc-line) bg-(--sc-surface-elevated)">
				<div className="flex items-center gap-2 border-b border-(--sc-line) bg-(--sc-surface-sidebar) px-3 py-1.5">
					<Terminal aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)" />
					<span className="truncate font-mono text-sc-sm font-semibold text-(--sc-text)">
						{approvalToolLabel(toolName)}
					</span>
				</div>
				{reason !== undefined && (
					<div
						className="max-h-[15vh] overflow-y-auto border-b border-(--sc-line) px-3 py-2 text-sc-sm break-words whitespace-pre-wrap"
						data-approval-reason
					>
						<span className="block font-medium">{t("approval.codexReason")}</span>
						{reason?.trim() || t("approval.codexMissingReason")}
					</div>
				)}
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
