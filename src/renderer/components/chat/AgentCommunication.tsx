import { Activity, Ban, CircleCheck, CircleHelp, ClipboardCheck, MessagesSquare, Send } from "lucide-react";
import { type ReactNode, useId, useState } from "react";
import { useT } from "../../lib/i18n";
import { rememberedMailOpen, rememberMailOpen } from "../../lib/mail-open";
import { markdownPlainText } from "../../lib/markdown-plain";
import { Collapse, DisclosureButton } from "../common";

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
	text,
	children,
}: {
	id: string;
	kind: string;
	from: string;
	text: string;
	children: ReactNode;
}) {
	const t = useT();
	const bodyId = useId();
	const [open, setOpen] = useState(() => rememberedMailOpen(id) ?? false);
	const type = Object.hasOwn(styles, kind) ? (kind as keyof typeof styles) : "note";
	const [Icon, tone] = styles[type];
	const summary = markdownPlainText(text.trimStart().split("\n", 1)[0]);
	return (
		<div
			className="omp-custom-turn omp-fade-up flex min-w-0 flex-col ps-(--sc-editorial-inset) pe-(--sc-editorial-edge) py-1"
			data-agent-mail={kind}
			data-open={open || undefined}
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
					{from || t("settings.navHeading.agent")}
				</span>
				<span className="min-w-0 flex-1 truncate">{summary}</span>
			</DisclosureButton>
			<Collapse className="flow-root" open={open}>
				<div
					id={bodyId}
					data-agent-mail-body
					className="ms-[calc(var(--sc-icon-sm)+0.75rem)] mt-1 flex min-w-0 flex-col gap-1.5 border-s-2 border-(--sc-line) ps-3 text-sc-sm text-(--sc-text-secondary) [overflow-wrap:anywhere]"
				>
					{children}
				</div>
			</Collapse>
		</div>
	);
}
