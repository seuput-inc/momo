import { translate } from "../lib/i18n";
import { useAccountsStore } from "./accounts";

export async function refreshAccountModels(
	store = useAccountsStore.getState(),
	api = window.omp.accounts,
): Promise<void> {
	const errors = await Promise.all(
		store.accounts
			.filter(a => a.enabled && !(a.storage.kind === "omp_profile" && !a.storage.isolated))
			.map(async account => {
				try {
					const result = await api.verify({ id: account.id, modelsOnly: true });
					if (result.ok) return null;
					return `${account.label} — ${result.error ?? translate("modelPicker.refreshFailed")}`;
				} catch (error) {
					return `${account.label} — ${String(error)}`;
				}
			}),
	);
	await store.load(true);
	if (errors.some(Boolean)) throw new Error(errors.filter(Boolean).join("\n"));
}
