/** Shared hooks and editors for Settings › Models & accounts › Providers. */

import { Plus, Trash2 } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { ProvidersResult } from "../../../../shared/rpc-types";
import { errorDetail } from "../../../lib/error-detail";
import { useT } from "../../../lib/i18n";
import { toast, toastError } from "../../../stores/toast";
import { Button, IconButton, Input } from "../../common";
import { runTabRpc, type Translate } from "../shared";

export { runTabRpc };

export function useDeviceSetting<TState, TWrite>(opts: {
	device: string | undefined;
	read: (device: string | undefined) => Promise<TState>;
	write: (value: TWrite, device: string | undefined) => Promise<TState>;
	onLoadError?: (error: unknown) => TState;
	saveErrorTitle: string;
	optimistic?: (current: TState | null, value: TWrite) => TState | null;
}) {
	const [state, setState] = useState<TState | null>(null);
	const [unavailable, setUnavailable] = useState(false);
	const [saving, setSaving] = useState(false);
	const request = useRef(0);
	const callbacks = useRef(opts);
	callbacks.current = opts;

	useEffect(() => {
		const version = ++request.current;
		setState(null);
		setUnavailable(false);
		setSaving(false);
		callbacks.current.read(opts.device).then(
			next => version === request.current && setState(next),
			(error: unknown) => {
				if (version !== request.current) return;
				if (callbacks.current.onLoadError) setState(callbacks.current.onLoadError(error));
				else setUnavailable(true);
			},
		);
		return () => {
			request.current++;
		};
	}, [opts.device]);

	const save = (value: TWrite) => {
		const version = ++request.current;
		const previous = state;
		if (callbacks.current.optimistic) setState(callbacks.current.optimistic(previous, value));
		setSaving(true);
		callbacks.current
			.write(value, opts.device)
			.then(
				next => version === request.current && setState(next),
				(error: unknown) => {
					if (version !== request.current) return;
					if (callbacks.current.optimistic) setState(previous);
					toastError({ title: callbacks.current.saveErrorTitle, error });
				},
			)
			.finally(() => version === request.current && setSaving(false));
	};

	return { state, unavailable, saving, save };
}

export async function refreshCatalogOrWarn(
	refreshProviders: (force?: boolean) => Promise<ProvidersResult>,
	t: Translate,
	checkProviderId?: string,
): Promise<void> {
	try {
		const catalog = await refreshProviders(true);
		const discoveryError =
			checkProviderId !== undefined
				? catalog.discoveryStates.find(s => s.provider === checkProviderId && s.status === "unavailable")
				: undefined;
		if (discoveryError) {
			toast({
				variant: "warning",
				message: t("providerCfg.toast.refreshFailed"),
				detail: errorDetail(discoveryError.error),
			});
		}
	} catch (cause) {
		toast({ variant: "warning", message: t("providerCfg.toast.refreshFailed"), detail: errorDetail(cause) });
	}
}

export function modelCountLabel(count: number, t: Translate): string {
	return count === 1 ? t("providers.modelOne") : t("providers.models", { count });
}

export interface HeaderEntry {
	key: number;
	name: string;
	value: string;
}

export function HeaderRowsEditor(p: {
	rows: readonly HeaderEntry[];
	onUpdate: (key: number, patch: Partial<Omit<HeaderEntry, "key">>) => void;
	onRemove: (key: number) => void;
	onAdd: () => void;
	locked: boolean;
	readonly: boolean;
	addDisabled: boolean;
	controlSize?: "sm";
	addClassName?: string;
}) {
	const t = useT();
	return (
		<>
			<div className="flex flex-col gap-2">
				{p.rows.map(row => (
					<div className="flex items-center gap-2" key={row.key}>
						{(["name", "value"] as const).map(field => {
							const label = t(field === "name" ? "providerCfg.form.headerName" : "providerCfg.form.headerValue");
							return (
								<div className="min-w-0 flex-1" key={field}>
									<Input
										aria-label={label}
										controlSize={p.controlSize}
										disabled={p.locked}
										mono
										onChange={event => p.onUpdate(row.key, { [field]: event.target.value })}
										placeholder={label}
										value={row[field]}
									/>
								</div>
							);
						})}
						<IconButton
							disabled={p.locked}
							icon={<Trash2 />}
							label={
								row.name.trim()
									? t("providerCfg.form.headerRemoveFor", { header: row.name.trim() })
									: t("providerCfg.form.headerRemove")
							}
							onClick={() => p.onRemove(row.key)}
							size="sm"
						/>
					</div>
				))}
			</div>
			{!p.readonly && (
				<Button
					className={p.addClassName}
					disabled={p.addDisabled}
					icon={<Plus />}
					onClick={p.onAdd}
					size="sm"
					variant="ghost"
				>
					{t("providerCfg.form.headerAdd")}
				</Button>
			)}
		</>
	);
}
