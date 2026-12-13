import { Activity, Ban, CircleCheck, CircleHelp, ClipboardCheck, MessagesSquare, Send } from "lucide-react";
import { type ReactNode, useEffect, useId, useState } from "react";
import { useMailItemNumber } from "../../hooks/use-item-links";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { rememberedMailOpen, rememberMailOpen } from "../../lib/mail-open";
import { markdownPlainText } from "../../lib/markdown-plain";
import { useRuntimeTabId } from "../../stores/session-runtime-context";
import { Collapse, DisclosureButton, StatusDot } from "../common";
import { MailWorkProvider, useMailWork } from "./mail-work";

const styles = {
	progress: [Activity, "text-(--sc-accent)"],
	question: [CircleHelp, "text-(--sc-warning)"],
	blocked: [Ban, "text-(--sc-warning)"],
	done: [CircleCheck, "text-(--sc-success)"],
	review: [ClipboardCheck, "text-(--sc-accent)"],
	note: [MessagesSquare, "text-(--sc-text-muted)"],
	message: [Send, "text-(--sc-text-muted)"],
} as const;

export function AgentCommunication({
	id,
	kind,
	from,
	session,
	itemNumber,
	text,
	children,
}: {
	id: string;
	kind: string;
	from: string;
	session?: string;
	itemNumber?: number;
	text: string;
	children: ReactNode;
}) {
	const t = useT();
	const bodyId = useId();
	const linked = useMailItemNumber(useRuntimeTabId(), itemNumber === undefined ? session : undefined);
	const number = itemNumber ?? linked;
	const title = from || t("settings.navHeading.agent");
	const [open, setOpen] = useState(() => rememberedMailOpen(id) ?? false);
	// The run this mail woke, folded into its row (`mail-work.ts`): its state on the line, its card in the body.
	const work = useMailWork();
	const reveal = work?.reveal ?? false;
	useEffect(() => {
		if (reveal) setOpen(true);
	}, [reveal]);
	const type = Object.hasOwn(styles, kind) ? (kind as keyof typeof styles) : "note";
	const [Icon, tone] = styles[type];
	const summary = markdownPlainText(text.trimStart().split("\n", 1)[0]);
	return (
		<div
			className="omp-custom-turn omp-fade-up flex min-w-0 flex-col ps-(--sc-editorial-inset) pe-(--sc-editorial-edge) py-1"
			data-agent-mail={kind}
			data-open={open || undefined}
			data-mail-work={work ? (work.live ? "live" : "done") : undefined}
		>
			<DisclosureButton
				aria-controls={bodyId}
				chevron="end"
				className="min-h-7 min-w-0 rounded-(--sc-radius-sm) px-1 text-sc-sm text-(--sc-text-muted) hover:bg-(--sc-hover)"
				onToggle={() => {
					rememberMailOpen(id, !open);
					setOpen(!open);
				}}
				open={open}
			>
				<Icon aria-hidden className={`size-(--sc-icon-sm) shrink-0 ${tone}`} />
				<span className="sr-only">
					{type === "message" ? t("chat.agentSent") : t(`chat.custom.mail.kind.${type}`)}
				</span>
				<span
					data-agent-sent={type === "message" || undefined}
					className="max-w-[35%] shrink-0 truncate font-medium text-(--sc-text-secondary)"
				>
					{number !== undefined && (
						<span className="text-(--sc-text-muted) tabular-nums" data-mail-item={number}>
							#{number}{" "}
						</span>
					)}
					{number === undefined ? title : title.replace(new RegExp(`^#${number}(?:\\s+|$)`), "")}
				</span>
				<span className="min-w-0 flex-1 truncate">{summary}</span>
				{work?.live ? (
					<span
						className="flex shrink-0 items-center gap-1.5 text-sc-xs text-(--sc-text-subtle)"
						data-mail-work-state
					>
						<StatusDot decorative tone="working" />
						{t("chat.custom.mail.working")}
					</span>
				) : work && work.tools > 0 ? (
					<span
						className={cx(
							"shrink-0 text-sc-xs tabular-nums",
							work.failed > 0 ? "text-(--sc-danger)/80" : "text-(--sc-text-subtle)",
						)}
						data-mail-work-state
					>
						{t("chat.work.toolsOnly", { tools: work.tools, plural: work.tools === 1 ? "" : "s" })}
					</span>
				) : null}
			</DisclosureButton>
			<Collapse className="flow-root" open={open}>
				<div
					id={bodyId}
					data-agent-mail-body
					className="ms-[calc(var(--sc-icon-sm)+0.75rem)] mt-1 flex min-w-0 flex-col gap-1.5 border-s-2 border-(--sc-line) ps-3 text-sc-sm text-(--sc-text-secondary) [overflow-wrap:anywhere]"
				>
					{children}
					{work ? (
						// The run's own card: what it did with the mail (time, tools, tokens), opening to each step.
						<div className="-ms-1 mt-0.5 min-w-0" data-mail-work-card>
							<MailWorkProvider value={null}>{work.card}</MailWorkProvider>
						</div>
					) : null}
				</div>
			</Collapse>
		</div>
	);
}
