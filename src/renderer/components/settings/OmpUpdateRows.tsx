/**
 * Settings › Updates & about › This computer: one "Keep tools up to date" switch (default on) for omp (the core's
 * `tools/omp`), the tool CLIs and extensions (their rows follow below). omp's own "Update now" and what main
 * last learned from npm sit on omp's machine-setup row (`OmpUpdateNowButton`, `OmpUpdateStatus`): one row for omp,
 * not two. Momo's own update stays manual (the section above).
 */
import { RefreshCcw, RefreshCw } from "lucide-react";
import { type ReactNode, useEffect } from "react";
import { TOOLS_AUTO_UPDATE_PREF } from "../../../shared/desktop-prefs";
import {
	type OmpUpdateFailure,
	type OmpUpdateHold,
	type OmpUpdateState,
	VERIFYING_OVERDUE_MS,
} from "../../../shared/omp-update";
import { majorOf } from "../../../shared/version";
import { saveGuiPreference } from "../../lib/display-preferences";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { useOmpUpdateStore } from "../../stores/omp-update";
import { IconButton, InlineNotice } from "../common";
import { SettingsSwitchRow } from "./SettingsLayout";

type Translate = (key: string, params?: Record<string, string | number>) => string;

const HOUR_MS = 60 * 60 * 1000;
const DAY_MS = 24 * HOUR_MS;

/**
 * What is going on or newer; nothing while omp is current, unchecked or left to the person (the switch says so).
 * A held omp has its own line (`OmpHeldNote`).
 */
function statusText(t: Translate, state: OmpUpdateState): string | null {
	if (state.phase === "checking") return t("ompUpdate.status.checking");
	if (state.phase === "updating") return t("ompUpdate.status.updating");
	if (state.installed === null || state.latest === null || state.latest === state.installed || state.held) return null;
	return t("ompUpdate.status.available", { version: state.installed, latest: state.latest });
}

function failureTitle(t: Translate, failure: OmpUpdateFailure, state: OmpUpdateState): string {
	return t(`ompUpdate.failure.${failure.reason}`, { latest: state.latest ?? "" });
}

/** Why the last omp update attempt failed, and that the next check retries; nothing while the last attempt did not fail. */
export function OmpUpdateFailureNotice({ state }: { state: OmpUpdateState }) {
	const t = useT();
	if (!state.failure) return null;
	return (
		<InlineNotice
			detail={state.failure.detail}
			title={`${failureTitle(t, state.failure, state)} ${t("ompUpdate.retryNote")}`}
			tone="warning"
		/>
	);
}

/**
 * What a held omp's line says: why nothing installed it, for how long when that matters (a failed release from its
 * first day on; one still waiting for runners once it is overdue). That the Update button installs it anyway is the
 * caller's to add (`heldHint`), only where that button is shown.
 */
/**
 * The reason a held line is said with. A host on Momo 0.3.0 sends `untested-major` for every untested release, its
 * own major's minor too: that one is read as `untested`, so the line never says the major differs when it does not.
 */
function heldReason(state: OmpUpdateState, held: OmpUpdateHold): OmpUpdateHold["reason"] {
	if (held.reason !== "untested-major" || !state.tested) return held.reason;
	const heldMajor = majorOf(held.version);
	const testedMajor = majorOf(state.tested);
	return heldMajor !== null && testedMajor !== null && heldMajor <= testedMajor ? "untested" : held.reason;
}

function heldText(t: Translate, state: OmpUpdateState, held: OmpUpdateHold): string {
	const params = { latest: held.version, installed: state.installed ?? "", tested: state.tested ?? "" };
	const since = held.since ? Date.parse(held.since) : Number.NaN;
	const age = Number.isNaN(since) ? 0 : Math.max(0, Date.now() - since);
	const days = Math.floor(age / DAY_MS);
	if (held.reason === "failed") {
		return days > 0 ? t("ompUpdate.held.failedDays", { ...params, days }) : t("ompUpdate.held.failed", params);
	}
	if (held.reason === "verifying" && age >= VERIFYING_OVERDUE_MS) {
		return days > 0
			? t("ompUpdate.held.verifyingDays", { ...params, days })
			: t("ompUpdate.held.verifyingHours", { ...params, hours: Math.floor(age / HOUR_MS) });
	}
	return t(`ompUpdate.held.${heldReason(state, held)}`, params);
}

/** The ask that follows a held line where an Update button installs it: now, for one runners will pass; else anyway. */
function heldHint(t: Translate, held: OmpUpdateHold): string {
	return t(held.reason === "verifying" ? "ompUpdate.held.hintNow" : "ompUpdate.held.hintAnyway");
}

/**
 * A newer omp Momo leaves alone: it is not the omp this release was tested with (`untested`, or `untested-major` when
 * its major is above the tested one), runners have not verified it against this release yet, or they found it breaks
 * it. Nothing while a check or an update runs (the status line speaks then). `actionable`: the row shows an Update
 * button that installs it now, so the line says to press it; never otherwise.
 */
export function OmpHeldNote({
	state,
	actionable,
	className = "",
}: {
	state: OmpUpdateState;
	actionable: boolean;
	className?: string;
}) {
	const t = useT();
	if (!state.held || state.phase !== "idle") return null;
	const text = heldText(t, state, state.held);
	return (
		<p className={`${className} text-sc-xs break-words text-(--sc-text-muted)`} data-testid="omp-update-held">
			{actionable ? `${text} ${heldHint(t, state.held)}` : text}
		</p>
	);
}

/** Whether `OmpTestedNote` will render for `state`, and whether it is the longer unverified warning vs the plain tested fact. */
export function ompTestedKind(state: OmpUpdateState): "none" | "tested" | "unverified" {
	if (!state.tested || state.installed === null || state.installed === state.tested) return "none";
	if (state.verified?.includes(state.installed)) return "none";
	const installedMajor = majorOf(state.installed);
	const testedMajor = majorOf(state.tested);
	const unverified =
		state.verified !== undefined || (installedMajor !== null && testedMajor !== null && installedMajor > testedMajor);
	if (!unverified && state.held && state.phase === "idle") return "none";
	return unverified ? "unverified" : "tested";
}

/**
 * The omp that runs is one runners have not verified against this release (a person's "Update now", an `omp update`
 * in a terminal): said in full, beside a held line too, because Momo keeps that omp and never moves it back, so the
 * row is where the person learns that features may not work on it. A host on an older Momo sends no verified list:
 * its omp above the tested major is the unverified one, and any other omp than the tested one is named as a plain
 * fact ("Tested with"), which a held line already says.
 */
export function OmpTestedNote({
	state,
	className = "",
	inline = false,
}: {
	state: OmpUpdateState;
	className?: string;
	/** Render the short plain "Tested with" fact inline beside the version string; warnings still render as a block. */
	inline?: boolean;
}) {
	const t = useT();
	const kind = ompTestedKind(state);
	if (kind === "none" || !state.tested || state.installed === null) return null;
	const text =
		kind === "unverified"
			? t("ompUpdate.unverified", { version: state.installed, tested: state.tested })
			: t("ompUpdate.tested", { version: state.tested });
	if (inline && kind === "tested") {
		return (
			<span className={cx("text-sc-xs text-(--sc-text-muted)", className)} data-testid="omp-tested">
				{text}
			</span>
		);
	}
	return (
		<p className={cx(className, "text-sc-xs break-words text-(--sc-text-muted)")} data-testid="omp-tested">
			{text}
		</p>
	);
}

/** omp's "Update now", in the action slot of its machine-setup row. */
export function OmpUpdateNowButton() {
	const t = useT();
	const state = useOmpUpdateStore(store => store.state);
	const updateNow = useOmpUpdateStore(store => store.updateNow);
	const busy = state?.phase !== undefined && state.phase !== "idle";
	return (
		<IconButton
			data-testid="omp-update-now"
			disabled={state === null || busy}
			icon={<RefreshCw />}
			label={t("ompUpdate.now")}
			loading={busy}
			onClick={() => void updateNow()}
			size="sm"
			variant="secondary"
		/>
	);
}

/** Under omp's machine-setup row: a check or update under way, a newer version, one held back, or the last failure. */
export function OmpUpdateStatus() {
	const t = useT();
	const state = useOmpUpdateStore(store => store.state);
	if (!state) return null;
	const text = statusText(t, state);
	return (
		<>
			{text && (
				<p className="ps-6 text-sc-xs break-words text-(--sc-text-muted)" data-testid="omp-update-status">
					{text}
				</p>
			)}
			{/* omp's "Update now" sits on this row whenever this line does (MachineSetupSection). */}
			<OmpHeldNote actionable className="ps-6" state={state} />
			<OmpTestedNote className="ps-6" state={state} />
			<OmpUpdateFailureNotice state={state} />
		</>
	);
}

export function OmpUpdateRows({ badge }: { badge?: ReactNode } = {}) {
	const t = useT();
	const state = useOmpUpdateStore(store => store.state);
	useEffect(() => {
		if (window.omp?.ompUpdate) useOmpUpdateStore.getState().ensureLoaded();
	}, []);
	return (
		<>
			<SettingsSwitchRow
				badge={badge}
				icon={<RefreshCcw />}
				checked={state?.enabled ?? true}
				description={t("toolsUpdate.autoDesc")}
				tipOnly
				disabled={state === null}
				id="setting-gui-toolsAutoUpdate"
				label={t("toolsUpdate.auto")}
				onCheckedChange={next => void saveGuiPreference(TOOLS_AUTO_UPDATE_PREF, next, () => {})}
			/>
			{state?.stockAutoTaken && (
				<p
					className="px-3.5 py-1.5 text-sc-xs break-words text-(--sc-text-muted)"
					data-testid="omp-stock-auto-taken"
				>
					{t("ompUpdate.stockAutoTaken")}
				</p>
			)}
		</>
	);
}
