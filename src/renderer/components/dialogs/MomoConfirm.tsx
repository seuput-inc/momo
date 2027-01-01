import { ShieldQuestion } from "lucide-react";
import type { ReactNode } from "react";
import { useT } from "../../lib/i18n";
import { asNonEmptyString, asRecord } from "../../lib/wire-value";
import { InstallSummary, parseInstall, parseObject } from "../chat/bots/InstallSummary";
import { Card, ChoiceList } from "../common";
import { PromptCard } from "./prompt/PromptCard";

/** Only owner confirmations enter here. Keep the host's original permission text intact. */
export default function MomoConfirm({
	title,
	message,
	onChoose,
	onCancel,
	footer,
	children,
}: {
	title: string;
	message: string;
	onChoose: (index: number) => void;
	onCancel: () => void;
	footer: ReactNode;
	children: ReactNode;
}) {
	const t = useT();
	const payload = parseObject(message);
	if (!payload || (payload.kind !== "routineReply" && !("momoInstall" in payload))) return children;

	const reply = payload.kind === "routineReply";
	const install = parseInstall(asRecord(payload.momoInstall));
	const permission = asNonEmptyString(payload.message);
	const recipient = asNonEmptyString(payload.recipient);
	const body = asNonEmptyString(payload.body);
	const routine = asNonEmptyString(payload.routine);
	const valid = reply
		? payload.scope === "once" && recipient && body && routine && !("momoInstall" in payload)
		: permission && install && (install.kind !== "skill" || (install.review && install.review.risk !== "danger"));
	const approve = reply
		? t("extDialog.sendOnce")
		: install?.kind === "oauth"
			? t("chat.botCards.tool.signIn")
			: t("marketplace.install");

	return (
		<PromptCard
			icon={ShieldQuestion}
			label={title}
			footer={footer}
			digitCount={valid ? 2 : 0}
			onCancel={onCancel}
			onDigit={valid ? n => onChoose(n - 1) : undefined}
		>
			<div
				className="mb-2 space-y-2 text-sc-sm wrap-anywhere select-text"
				data-momo-confirm={reply ? "routineReply" : install?.kind}
			>
				{!valid ? (
					<p role="alert">{t("extDialog.unverified")}</p>
				) : reply ? (
					<>
						<dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-1">
							<dt className="text-(--sc-text-muted)">{t("extDialog.routine")}</dt>
							<dd>
								<bdi>{routine}</bdi>
							</dd>
							<dt className="text-(--sc-text-muted)">{t("extDialog.recipient")}</dt>
							<dd className="font-semibold">
								<bdi>{recipient}</bdi>
							</dd>
						</dl>
						<Card
							as="pre"
							surface="code"
							padding="sm"
							aria-label={t("extDialog.body")}
							className="font-sans whitespace-pre-wrap [unicode-bidi:plaintext]"
						>
							{body}
						</Card>
						<p className="text-(--sc-text-secondary)">{t("extDialog.onceHint")}</p>
					</>
				) : (
					install && (
						<>
							<InstallSummary install={install} />
							<p className="whitespace-pre-wrap text-(--sc-text-secondary)">{permission}</p>
						</>
					)
				)}
			</div>
			{valid && (
				<ChoiceList
					choices={[
						{ key: "approve", label: approve, primary: true },
						{ key: "deny", label: t("approval.deny"), tone: "danger" },
					]}
					onChoose={(_, index) => onChoose(index)}
				/>
			)}
		</PromptCard>
	);
}
