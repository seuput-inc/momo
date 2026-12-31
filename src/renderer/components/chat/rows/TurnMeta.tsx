/**
 * The line under a finished turn's last reply: the model that answered, the reasoning effort it ran at and the tokens
 * the whole turn used (`turn-usage.ts`), plain subtle text above the reply's action row (the owner's request, #74: a
 * second line is fine, no pill and no fill). The effort is the level the turn really ran at, beside the model (#75:
 * an `auto` session reads "High", never "Auto"). It shows only what the turn recorded, so a turn without a model,
 * effort or usage draws nothing, and its parts wrap rather than cut on a narrow screen. Cache reads and writes, the request count and
 * every model of a turn that changed models are in the tooltip.
 */
import { ArrowDown, ArrowUp } from "lucide-react";
import { formatTokens, uiLocale } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { effortLabel } from "../../../lib/thinking-label";
import { ChatModelLabel } from "../../settings/ModelLabel";
import { TokenBreakdownButton } from "../TokenBreakdownButton";
import type { TurnUsage } from "../turn-usage";

export function TurnMeta({ usage }: { usage: TurnUsage }) {
	const t = useT();
	const { model, provider } = usage;
	const tokens = usage.input + usage.output + usage.cacheRead > 0;
	const effort = usage.thinkingLevel ? effortLabel(t, usage.thinkingLevel) : "";
	if (!model && !effort && !tokens) return null;
	const count = (value: number) => value.toLocaleString(uiLocale());
	// Every value with its name, as the usage row's tooltip names them.
	const details = [
		...(usage.models.length > 1 ? usage.models : [model && (provider ? `${provider}/${model}` : model)]),
		effort && `${t("input.runSettings.thinking")}: ${effort}`,
		tokens && t("chat.usage.inputTokens", { count: count(usage.input) }),
		tokens && t("chat.usage.outputTokens", { count: count(usage.output) }),
		usage.cacheRead > 0 && t("chat.usage.cachedTokens", { count: count(usage.cacheRead) }),
		usage.cacheWrite > 0 && t("chat.turnMeta.cacheWriteTokens", { count: count(usage.cacheWrite) }),
		usage.requests > 1 && t("chat.turnMeta.requests", { count: count(usage.requests) }),
	]
		.filter(Boolean)
		.join("\n");
	return (
		<div aria-label={t("chat.turnMeta.label")} className="omp-turn-meta" data-turn-meta role="group" title={details}>
			{(model || effort) && (
				<span className="omp-turn-meta-model">
					{model && (
						<span className="flex min-w-0" data-turn-meta-part="model">
							<ChatModelLabel provider={provider} id={model} />
						</span>
					)}
					{effort && (
						<span className="shrink-0 whitespace-nowrap" data-turn-meta-part="effort">
							{model ? `· ${effort}` : effort}
						</span>
					)}
				</span>
			)}
			{tokens && (
				<span className="omp-turn-meta-tokens" data-turn-meta-part="tokens">
					<span>
						<ArrowUp aria-hidden />
						{formatTokens(usage.input)}
					</span>
					<span>
						<ArrowDown aria-hidden />
						{formatTokens(usage.output)}
					</span>
					{usage.cacheRead > 0 && <span>{t("chat.usage.cached", { tokens: formatTokens(usage.cacheRead) })}</span>}
					<TokenBreakdownButton counts={usage} turn />
				</span>
			)}
		</div>
	);
}
