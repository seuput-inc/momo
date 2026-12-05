import { Check, MessageCircleQuestion } from "lucide-react";
import { resultDetails, resultText } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { asArray, asRecord, asString } from "../../../lib/wire-value";
import { CardFrame } from "../../chat/cards/CardFrame";
import { Badge } from "../../common";
import type { ToolRendererProps } from "../ToolCard";

interface AskOption {
	label: string;
	description?: string;
}

function optionsFrom(value: unknown): AskOption[] {
	return asArray(value).flatMap(item => {
		if (typeof item === "string") return [{ label: item }];
		const option = asRecord(item);
		return typeof option?.label === "string"
			? [{ label: option.label, description: asString(option.description) }]
			: [];
	});
}

/** Original questions and authoritative selections, for live and restored results. */
export function AskRenderer({ args, result, isPartial, isError }: ToolRendererProps) {
	const t = useT();
	const details = resultDetails(result) ?? asRecord(result);
	const answers = asArray(details?.results)
		.map(asRecord)
		.filter(item => item !== undefined);
	const original = asArray(args.questions)
		.map(asRecord)
		.filter(item => item !== undefined);
	const questions = original.length > 0 ? original : answers.length > 0 ? answers : [args];
	const hasStructuredAnswer =
		answers.length > 0 || Array.isArray(details?.selectedOptions) || typeof details?.customInput === "string";
	const fallback = !hasStructuredAnswer || isError ? resultText(result).trim() : "";

	return (
		<div className="flex flex-col gap-3">
			{questions.map((question, index) => {
				const answer =
					(typeof question.id === "string" ? answers.find(item => item.id === question.id) : answers[index]) ??
					(questions.length === 1 ? details : undefined);
				const text = asString(question.question) ?? asString(question.message) ?? asString(answer?.question);
				const originalOptions = optionsFrom(question.options);
				const options = originalOptions.length > 0 ? originalOptions : optionsFrom(answer?.options);
				const selected = new Set(
					asArray(answer?.selectedOptions).filter((item): item is string => typeof item === "string"),
				);
				const choices = options.length > 0 && (
					<div className="flex flex-col gap-1">
						{options.map((option, optionIndex) => {
							const chosen = selected.has(option.label);
							return (
								<div
									key={optionIndex}
									className={
										"flex items-start gap-2 rounded-(--sc-radius-md) px-2 py-1 text-omp-sm " +
										(chosen ? "bg-(--sc-selected) text-(--sc-text)" : "text-(--sc-text-muted)")
									}
								>
									{chosen ? (
										<Check
											aria-label={t("tools.ask.selected")}
											className="size-(--sc-icon-sm) mt-1 shrink-0 text-(--sc-success)"
										/>
									) : (
										<span className="mt-1 h-3 w-3 shrink-0 rounded-full border border-(--sc-line)" />
									)}
									<div className="min-w-0">
										<div>
											{option.label}
											{question.recommended === optionIndex && (
												<Badge variant="accent">{t("extDialog.ask.recommended")}</Badge>
											)}
										</div>
										{option.description && (
											<div className="text-omp-xs text-(--sc-text-subtle)">{option.description}</div>
										)}
									</div>
								</div>
							);
						})}
					</div>
				);
				const reply = [...selected, asString(answer?.customInput)].filter(Boolean).join(", ");
				return (
					<CardFrame
						key={asString(question.id) ?? index}
						data-card-kind="question"
						avatar={<MessageCircleQuestion aria-hidden className="size-(--sc-icon-md)" />}
						title={text || t("tools.ask.questionFallback")}
					>
						{reply && !isPartial ? (
							<details>
								<summary className="cursor-pointer break-words font-medium">
									{t("tools.ask.answered", { answer: reply })}
								</summary>
								{choices}
								{typeof answer?.note === "string" && <p className="whitespace-pre-wrap">{answer.note}</p>}
							</details>
						) : (
							<>
								{choices}
								{reply && <p className="whitespace-pre-wrap">{reply}</p>}
								{typeof answer?.note === "string" && <p className="whitespace-pre-wrap">{answer.note}</p>}
							</>
						)}
						{answer?.timedOut === true && (
							<p className="text-sc-xs text-(--sc-warning)">{t("tools.ask.timedOut")}</p>
						)}
					</CardFrame>
				);
			})}
			{details?.chatRedirect === true && (
				<div className="text-omp-sm text-(--sc-text-muted)">{t("tools.ask.chatRedirect")}</div>
			)}
			{fallback && (
				<div
					className={`whitespace-pre-wrap text-omp-sm ${isError ? "text-(--sc-danger)" : "text-(--sc-text-muted)"}`}
				>
					{fallback}
				</div>
			)}
			{isPartial && (
				<div role="status" className="text-omp-xs text-(--sc-text-subtle)">
					{t("tools.ask.waiting")}
				</div>
			)}
		</div>
	);
}
