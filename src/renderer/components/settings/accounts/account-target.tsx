import { useEffect, useMemo } from "react";
import { useT } from "../../../lib/i18n";
import { createAccountsStore, useAccountsStore } from "../../../stores/accounts";
import { createOrchestrationStore, useOrchestrationStore } from "../../../stores/orchestration";
import { webRuntime } from "../../../web/runtime";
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

export function useAccountTarget(device?: string, active = true) {
	const target = useMemo(() => {
		if (device === undefined)
			return {
				accountsStore: useAccountsStore,
				orchestrationStore: useOrchestrationStore,
				api: window.omp.accounts,
			};
		const host = window.omp.accountTarget?.(device);
		const accountsStore = createAccountsStore(() => host?.accounts);
		return {
			api: host?.accounts,
			usageOverview: host?.usageOverview,
			usageRefresh: host?.usageRefresh,
			accountsStore,
			orchestrationStore: createOrchestrationStore(() => host?.orchestration, accountsStore),
		};
	}, [device]);

	useEffect(() => {
		const { api, accountsStore } = target;
		if (!active || !device || !api) return;
		// list(true) paints the saved catalog while discovery runs on the host. Read only
		// the resulting snapshot here, so a change never starts another discovery.
		let closed = false;
		let reading = false;
		let dirty = false;
		const invalidate = () => {
			dirty = true;
			if (reading || closed) return;
			reading = true;
			queueMicrotask(async () => {
				// Collapse a batch of account updates and retain any change during the read.
				while (!closed && dirty) {
					dirty = false;
					try {
						const snapshot = await api.list();
						if (!closed) accountsStore.getState().applySnapshot(snapshot);
					} catch {
						// Keep the last snapshot until the next change or reconnect.
					}
				}
				reading = false;
			});
		};
		const off = window.omp.events?.onRemoteAccountsChanged?.(change => {
			if (change?.device === device) invalidate();
		});
		const resynced = webRuntime()?.onResynced?.(invalidate);
		return () => {
			closed = true;
			off?.();
			resynced?.();
		};
	}, [active, device, target]);
	return target;
}
