import { useMemo } from "react";
import { useT } from "../../../lib/i18n";
import { createAccountsStore, useAccountsStore } from "../../../stores/accounts";
import { createOrchestrationStore, useOrchestrationStore } from "../../../stores/orchestration";
import { Banner, Button, SkeletonRows } from "../../common";

export function AccountTargetNotice({ name, error, retry }: { name?: string; error: string | null; retry(): void }) {
	const t = useT();
	if (
		name &&
		(!window.omp.accountTarget || error?.includes("Unknown method host.accounts") || error?.includes("[unsupported]"))
	)
		return <Banner live>{t("accounts.remote.update", { name })}</Banner>;
	if (error)
		return (
			<Banner
				live
				variant="danger"
				actions={
					<Button onClick={retry} size="sm">
						{t("common.retry")}
					</Button>
				}
			>
				{error}
			</Banner>
		);
	return <SkeletonRows label={t("accounts.loading")} widths={[60, 48]} />;
}

export interface AccountTargetProps {
	device?: string;
	deviceName?: string;
	sub?: string;
}

export function useAccountTarget(device?: string) {
	return useMemo(() => {
		if (device === undefined)
			return {
				accountsStore: useAccountsStore,
				orchestrationStore: useOrchestrationStore,
				api: window.omp.accounts,
			};
		const target = window.omp.accountTarget?.(device);
		const accountsStore = createAccountsStore(() => target?.accounts);
		return {
			api: target?.accounts,
			usageOverview: target?.usageOverview,
			usageRefresh: target?.usageRefresh,
			accountsStore,
			orchestrationStore: createOrchestrationStore(() => target?.orchestration, accountsStore),
		};
	}, [device]);
}
