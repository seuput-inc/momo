/**
 * Settings › Models & accounts, under account rotation: the one switch for whether an account whose plan is spent
 * may go on running on ChatGPT credits or Claude extra usage (prefs `creditSpend`, src/shared/credit-spend.ts; off
 * by default). The pref belongs to the machine whose omp runs the sessions: with `device` (the focused tab's paired
 * host) it reads and writes that host's own pref. A host too old to answer has no row. Laid out as the rotation row
 * above it is: the label, what it does behind the info glyph, then the control, starting at the same left edge.
 *
 * Under it, auto top-up: one line and a link to each provider's own page, nothing to set here (the owner's call:
 * Momo configures no top-up). The line stays visible because it is about money.
 */
import { ExternalLink } from "lucide-react";
import { useId } from "react";
import { useT } from "../../../lib/i18n";
import { openExternal } from "../../../lib/open-external";
import { Button, SettingInfo, Switch } from "../../common";
import { useDeviceSetting } from "./provider-helpers";

/** Where each provider keeps its credits or extra usage and their automatic purchase. */
const TOP_UP_PAGES = [
	{ id: "openai-codex", brand: "ChatGPT", url: "https://chatgpt.com/codex/settings/usage" },
	{ id: "anthropic", brand: "Claude", url: "https://claude.ai/settings/usage" },
] as const;

export function CreditSpendRow({ device }: { device?: string }) {
	const t = useT();
	const labelId = useId();
	const { state, unavailable, save } = useDeviceSetting({
		device,
		read: dev => window.omp.creditSpend.get(dev),
		write: (next: boolean, dev) => window.omp.creditSpend.set(next, dev),
		saveErrorTitle: t("settings.saveFailed"),
		optimistic: (_, next) => ({ enabled: next }),
	});
	if (unavailable) return null;
	const enabled = state?.enabled ?? null;
	return (
		<div className="mt-1.5 min-w-0" data-credit-spend={enabled === null ? "loading" : enabled ? "on" : "off"}>
			<div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1.5">
				<span className="text-sc-md font-medium text-(--sc-text)" id={labelId}>
					{t("providers.creditSpend.label")}
				</span>
				<SettingInfo text={t("providers.creditSpend.desc")} />
				<Switch
					aria-labelledby={labelId}
					checked={enabled ?? false}
					disabled={enabled === null}
					id="setting-models-creditSpend"
					onCheckedChange={save}
				/>
			</div>
			<div
				className="mt-1 flex min-w-0 flex-wrap items-center gap-x-1 gap-y-1 text-sc-sm text-(--sc-text-muted)"
				data-credit-top-up
			>
				<span>{t("providers.creditSpend.topUp")}</span>
				{TOP_UP_PAGES.map(page => (
					<Button
						aria-label={t("providers.creditSpend.topUpOpen", { provider: page.brand })}
						data-credit-top-up-link={page.id}
						icon={<ExternalLink />}
						key={page.id}
						onClick={() => openExternal(page.url)}
						size="sm"
						variant="ghost"
					>
						{page.brand}
					</Button>
				))}
			</div>
		</div>
	);
}
