/**
 * Settings › Models & providers: how omp spreads a provider's sessions over
 * its signed-in accounts (prefs `accountRotation`, src/shared/account-rotation.ts).
 * Two choices in one segmented radio group with a line on the chosen one:
 * quota-based (stock omp, default) or even (new sessions take the accounts in
 * turn). Self-contained: it loads, saves and reports its own errors.
 *
 * The pref belongs to the machine whose omp runs the sessions: with `device`
 * (the focused tab's paired host) it reads and writes that host's own pref
 * (`host.accountRotation.*`), and says so. It is shown whatever the account
 * count — a pool can grow at any login — with a hint that it only matters
 * from two accounts on. Even is disabled when that machine's omp lacks the
 * gui-bridge `accountRotation` feature.
 */

import { useId } from "react";
import { ACCOUNT_ROTATION_MODES, type AccountRotationMode } from "../../../../shared/account-rotation";
import { useT } from "../../../lib/i18n";
import { useHostView } from "../../../stores/remote";
import { toastError } from "../../../stores/toast";
import { SegmentedChoice, SettingInfo, Spinner } from "../../common";
import { useDeviceSetting } from "./provider-helpers";

export function RotationModeControl({ device }: { device?: string }) {
	const t = useT();
	const labelId = useId();
	const hostName = useHostView(device)?.name;
	const { state, saving, save } = useDeviceSetting<
		{ mode: AccountRotationMode; evenSupported: boolean | null },
		AccountRotationMode
	>({
		device,
		read: dev => window.omp.accountRotation.get(dev),
		write: (next, dev) => window.omp.accountRotation.set(next, dev),
		onLoadError: error => {
			toastError({ title: t("providers.rotation.loadFailed"), error });
			return { mode: "quota", evenSupported: null };
		},
		saveErrorTitle: t("providers.rotation.saveFailed"),
		optimistic: (current, next) => ({ mode: next, evenSupported: current?.evenSupported ?? null }),
	});
	const mode = state?.mode ?? null;
	const evenSupported = state?.evenSupported ?? null;
	const available = (option: AccountRotationMode) => option !== "even" || evenSupported !== false;

	const choose = (next: AccountRotationMode) => {
		if (!mode || next === mode || saving || !available(next)) return;
		save(next);
	};

	return (
		<div className="flex min-w-0 flex-col gap-1.5" data-account-rotation={mode ?? "loading"}>
			<div className="flex flex-wrap items-center gap-x-3 gap-y-1.5">
				<span className="text-sc-md font-medium text-(--sc-text)" id={labelId}>
					{t("providers.rotation.label")}
				</span>
				{mode && <SettingInfo text={`${t(`providers.rotation.${mode}Desc`)} ${t("providers.rotation.hint")}`} />}
				<SegmentedChoice
					aria-busy={saving || mode === null}
					aria-labelledby={labelId}
					disabled={mode === null}
					fit="content"
					onChange={choose}
					optionAttr="data-rotation-mode"
					options={ACCOUNT_ROTATION_MODES.map(option => ({
						value: option,
						label: t(`providers.rotation.${option}`),
						disabled: !available(option),
					}))}
					value={mode}
				/>
				{(saving || mode === null) && <Spinner size="sm" spin />}
			</div>
			{device && (
				<p className="text-sc-md text-(--sc-text-muted)">
					{t("providers.rotation.host", { name: hostName ?? t("remote.tab.unknownDevice") })}
				</p>
			)}
			{evenSupported === false && (
				<p className="text-sc-md text-(--sc-warning)" data-rotation-unavailable="true">
					{t("providers.rotation.evenUnavailable")}
				</p>
			)}
		</div>
	);
}
