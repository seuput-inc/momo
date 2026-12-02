import { useAccountsStore } from "./accounts";

export async function refreshAccountModels(): Promise<void> {
	const store = useAccountsStore.getState();
	const errors = await Promise.all(
		store.accounts
			.filter(a => a.enabled)
			.map(async account => {
				try {
					const result = await window.omp.accounts.verify({ id: account.id, modelsOnly: true });
					if (result.ok) return null;
					return `${account.label} — ${result.error ?? "Model discovery failed"}`;
				} catch (error) {
					return `${account.label} — ${String(error)}`;
				}
			}),
	);
	await store.load(true);
	if (errors.some(Boolean)) throw new Error(errors.filter(Boolean).join("\n"));
}
