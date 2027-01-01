import { useEffect, useMemo } from "react";
import { backendKey, DIRECT_API_PROVIDERS } from "../../../shared/agent-backends";
import { concreteModelId } from "../../../shared/model-restore";
import { useT } from "../../lib/i18n";
import { useAccountsStore } from "../../stores/accounts";
import { ModelValueSelect, modelValueGroups } from "./ModelValueSelect";
import { SettingsRow } from "./SettingsLayout";
import { usePreference } from "./shared";

const PREF = "directSummaryModel";
const providers = DIRECT_API_PROVIDERS.map(provider => backendKey({ kind: "direct_api", provider }));

// Only the first separator belongs to the provider. OpenRouter IDs can include both, e.g. vendor/model:free.
function summarySelector(input: string): string | undefined {
	const value = input.trim();
	if (!value) return "";
	const split = value.search(/[:/]/);
	const provider = value.slice(0, split).toLowerCase();
	const model = value.slice(split + 1);
	if (
		split < 1 ||
		!providers.some(name => name === provider) ||
		!concreteModelId(model) ||
		/[\s\p{Cc}]|^[:/]|[:/]$|\/\//u.test(model)
	)
		return undefined;
	return `${provider}/${model}`;
}

export function DirectSummaryModelRow() {
	const t = useT();
	const [value, save] = usePreference<string, null>(PREF, {
		initial: null,
		parse: stored => (typeof stored === "string" ? (summarySelector(stored) ?? "") : ""),
		loadErrorTitle: t("common.loadFailed"),
	});
	const accounts = useAccountsStore(state => state.accounts);
	useEffect(() => {
		void useAccountsStore.getState().load();
	}, []);
	const groups = useMemo(() => {
		const models = accounts.flatMap(account => {
			if (!account.enabled || account.backend.kind !== "direct_api") return [];
			// The serving API owns the route even when the model is published by another provider.
			const provider = backendKey(account.backend);
			return account.cachedModels.map(({ id, name }) => ({ provider, id, name }));
		});
		return modelValueGroups(models, []);
	}, [accounts]);
	const label = t("settings.gui.directSummaryModel");
	const current = t("settings.gui.directSummaryModel.current");
	return (
		<SettingsRow
			id={`setting-gui-${PREF}`}
			label={label}
			description={t("settings.gui.directSummaryModel.hint")}
			control={
				<ModelValueSelect
					allowCustom
					ariaLabel={label}
					clearLabel={current}
					disabled={value === null}
					groups={groups}
					kind="model"
					onCommit={save}
					parseValue={input => {
						const next = summarySelector(input);
						return next === undefined ? { error: t("settings.gui.directSummaryModel.invalid") } : { value: next };
					}}
					placeholder={current}
					searchPlaceholder={t("settings.gui.directSummaryModel.search")}
					value={value ?? ""}
				/>
			}
		/>
	);
}
