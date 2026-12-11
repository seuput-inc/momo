/**
 * omp's update (the core's `tools/omp`) in Settings › Updates & about. Its line in CLI tools (`CliToolsSection.tsx`),
 * beside the selected computer's provider CLIs: `LocalOmpToolRow` follows this computer's updater, `HostOmpToolRow` a
 * paired computer's (`hostOmpUpdate`), and both share `OmpToolRow`. This computer's machine-setup row keeps its own
 * "Update now" and status (`OmpUpdateNowButton`, `OmpUpdateStatus`). The "Keep tools up to date" switch is in
 * CLI tools.
 */
import { RefreshCcw, RefreshCw } from "lucide-react";
import { useEffect, useEffectEvent, useRef, useState } from "react";
import type { BackendId } from "../../../shared/agent-backends";
import { backendMeta } from "../../../shared/agent-backends";
import {
	type OmpUpdateFailure,
	type OmpUpdateHold,
	type OmpUpdateState,
	VERIFYING_OVERDUE_MS,
} from "../../../shared/omp-update";
import type { RpcOmpUpdateResult } from "../../../shared/rpc-types";
import { isNewer, majorOf } from "../../../shared/version";
import type { InlineFailure } from "../../lib/error-detail";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { useOmpUpdateStore } from "../../stores/omp-update";
import { toast, toastError } from "../../stores/toast";
import { OmpMark } from "../agent-backends/OmpMark";
import { Badge, Button, IconButton, InlineNotice } from "../common";
import type { Translate } from "./shared";
import { ToolLine } from "./ToolLine";

const HOUR_MS = 60 * 60 * 1000;
const DAY_MS = 24 * HOUR_MS;

/**
 * What is going on or newer; nothing while omp is current, unchecked or left to the person (the switch says so).
 * A held omp has its own line (`OmpHeldNote`).
 */
function statusText(t: Translate, state: OmpUpdateState): string | null {
	if (state.phase === "checking") return t("ompUpdate.status.checking");
	if (state.phase === "updating") return t("ompUpdate.status.updating");
	if (!state.installed || !state.latest || !isNewer(state.latest, state.installed) || state.held) return null;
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
				<p className="ps-6 text-sc-md break-words text-(--sc-text-muted)" data-testid="omp-update-status">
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

/** That stock's own background update was on and Momo holds it off while it keeps omp current; nothing otherwise. */
export function OmpStockAutoTakenNote() {
	const t = useT();
	const taken = useOmpUpdateStore(store => store.state?.stockAutoTaken ?? false);
	if (!taken) return null;
	return (
		<p className="py-1 text-sc-xs break-words text-(--sc-text-muted)" data-testid="omp-stock-auto-taken">
			{t("ompUpdate.stockAutoTaken")}
		</p>
	);
}

const OMP_BACKEND: BackendId = { kind: "omp" };

/** A paired computer's omp as its focused tab's `get_omp_update` just read it (`UpdatesSection` `useHostOmpCheck`). */
export interface HostOmpCheck {
	device: string;
	core?: RpcOmpUpdateResult;
	error?: InlineFailure;
	checking: boolean;
}

/** Older updaters and CLI-only profiles may know a launcher exists without its version. Read presence only
 * when the updater has no version and no tab check has answered. This passive probe starts no CLI processes. */
function useOmpInstalled(device: string | undefined, unversioned: OmpUpdateState | undefined) {
	const [installed, setInstalled] = useState<boolean>();
	useEffect(() => {
		if (!unversioned) {
			setInstalled(undefined);
			return;
		}
		let live = true;
		const accounts = device ? window.omp.accountTarget?.(device).accounts : window.omp.accounts;
		void accounts?.probeHost({ probeVersions: false }).then(
			probe => {
				if (live) setInstalled(probe.ompInstalled);
			},
			() => undefined,
		);
		return () => {
			live = false;
		};
	}, [device, unversioned]);
	return unversioned ? installed : undefined;
}

/**
 * omp's line in CLI tools: version, state, then the one action. `state` is what the computer's updater last saw;
 * `core`, `coreError` and `checking` are a paired computer's fresh check through its tab, which wins over it. An
 * Update button shows only while a newer omp is known; otherwise the icon runs the same manual pass ("Update now":
 * a check that installs what it finds). A failed check and a missing omp offer nothing. A held version, an omp
 * Momo has not verified and the last failure each add their line.
 */
export function OmpToolRow({
	rowId,
	device,
	state,
	core: tabCheck,
	coreError,
	checking = false,
	onUpdate,
}: {
	rowId: string;
	device?: string;
	state: OmpUpdateState | undefined;
	core?: RpcOmpUpdateResult;
	coreError?: InlineFailure;
	checking?: boolean;
	onUpdate: () => void;
}) {
	const t = useT();
	const name = backendMeta(OMP_BACKEND).displayName;
	const busy = state !== undefined && state.phase !== "idle";
	// A host on Momo 0.3.0 keeps a hold after its omp reached that version: read it against the installed omp.
	const stale = state?.held != null && state.installed !== null && !isNewer(state.held.version, state.installed);
	const shown = state && stale ? { ...state, held: null } : state;
	// Older non-omp tabs can report their own lack of a runtime while this machine has an installed omp.
	const probedInstalled = useOmpInstalled(
		device,
		state?.installed === null && (!tabCheck || tabCheck.installed === false) ? state : undefined,
	);
	const core = tabCheck?.installed === false && (shown?.installed || probedInstalled) ? undefined : tabCheck;
	const missing = probedInstalled === false || (!state && core?.installed === false);
	const current = missing ? null : core?.currentVersion || shown?.installed || null;
	const latest = missing ? null : core?.latestVersion || shown?.held?.version || shown?.latest || null;
	const updatable =
		current !== null &&
		(core ? core.updateAvailable : Boolean(shown?.held) || (latest !== null && isNewer(latest, current)));
	const isCurrent = core
		? core.installed !== false && !core.updateAvailable
		: current !== null && (shown?.latest == null ? stale : !isNewer(shown.latest, current));
	const waiting = busy || checking;
	const phase = coreError
		? "check_failed"
		: missing
			? "missing"
			: state?.phase === "updating"
				? "updating"
				: waiting
					? "checking"
					: updatable
						? "update_available"
						: state?.failure
							? "error"
							: isCurrent
								? "up_to_date"
								: "idle";
	const status =
		phase === "check_failed"
			? t("updates.checkFailed")
			: t(`cliTools.phase.${phase}`, phase === "update_available" ? { latest: latest ?? "" } : undefined);
	const offersUpdate = phase === "update_available";
	const action =
		coreError || missing || !current ? null : offersUpdate ? (
			<Button
				data-testid="cli-tools-update-omp"
				icon={<RefreshCcw />}
				onClick={onUpdate}
				size="sm"
				variant="secondary"
			>
				{t("cliTools.updateNow")}
			</Button>
		) : (
			<IconButton
				data-testid="cli-tools-now-omp"
				disabled={waiting}
				icon={<RefreshCw />}
				label={t("ompUpdate.now")}
				loading={waiting}
				onClick={onUpdate}
				size="sm"
				variant="secondary"
			/>
		);
	const notes = shown !== undefined && current !== null;
	const testedKind = notes ? ompTestedKind(shown) : "none";
	return (
		<ToolLine
			action={action}
			badge={
				(current || probedInstalled) && (
					<Badge data-testid="cli-tools-source-omp" size="xs" variant="muted">
						{t("cliTools.source.system")}
					</Badge>
				)
			}
			extra={testedKind === "tested" && shown && <OmpTestedNote className="min-w-0 truncate" inline state={shown} />}
			mark={<OmpMark className="size-4" />}
			name={name}
			phase={phase}
			row="omp"
			rowId={rowId}
			status={status}
			version={current}
		>
			{notes && (core ? core.updateAvailable : true) && (
				<OmpHeldNote actionable={offersUpdate} className="ps-6" state={shown} />
			)}
			{testedKind === "unverified" && shown && <OmpTestedNote className="ps-6" state={shown} />}
			{state && <OmpUpdateFailureNotice state={state} />}
		</ToolLine>
	);
}

/** This computer's omp, as its own updater reports it; nothing where that updater is not reachable or has not answered. */
export function LocalOmpToolRow() {
	const state = useOmpUpdateStore(store => store.state);
	const updateNow = useOmpUpdateStore(store => store.updateNow);
	useEffect(() => {
		if (window.omp?.ompUpdate) useOmpUpdateStore.getState().ensureLoaded();
	}, []);
	if (!state) return null;
	return <OmpToolRow onUpdate={() => void updateNow()} rowId="setting-cli-tools-omp" state={state} />;
}

/**
 * A paired computer's omp. Its state is that computer's own updater's (`hostOmpUpdate.get`, then its pushes) and the
 * action only asks that updater to run (`hostOmpUpdate.now`). `check` is the fresh read of the computer Settings
 * show, when this is it. Nothing while neither has answered (a computer whose Momo predates the updater's state).
 */
export function HostOmpToolRow({
	deviceId,
	check,
	refreshToken = 0,
	onEnabledChange,
	onSettled,
}: {
	deviceId: string;
	check?: HostOmpCheck;
	/** The card's refresh re-reads this host, even when it has no ready omp tab. */
	refreshToken?: number;
	onEnabledChange?: (value: boolean) => void;
	/** A pass on that computer ended: the caller reads its omp again. */
	onSettled?: () => void;
}) {
	const t = useT();
	const [state, setState] = useState<OmpUpdateState>();
	const busy = state !== undefined && state.phase !== "idle";
	const revision = useRef(0);
	const enabled = useRef<boolean>(undefined);
	const reportEnabled = useEffectEvent((next: boolean) => onEnabledChange?.(next));
	const wasBusy = useRef(false);
	const updatedToAtStart = useRef<string | null>(null);

	useEffect(() => {
		setState(undefined);
		const api = window.omp?.hostOmpUpdate;
		if (!api) return;
		enabled.current = undefined;
		const unsubscribe = api.onState(update => {
			if (update.device !== deviceId) return;
			revision.current++;
			if (enabled.current !== update.state.enabled) reportEnabled(update.state.enabled);
			enabled.current = update.state.enabled;
			setState(update.state);
		});
		return () => {
			revision.current++;
			unsubscribe();
		};
	}, [deviceId]);

	// biome-ignore lint/correctness/useExhaustiveDependencies: the card's refresh is an explicit re-read.
	useEffect(() => {
		const api = window.omp?.hostOmpUpdate;
		if (!api) return;
		const read = ++revision.current;
		api.get(deviceId).then(
			next => {
				if (read !== revision.current) return;
				enabled.current = next.enabled;
				setState(next);
			},
			() => undefined,
		);
	}, [deviceId, refreshToken]);

	useEffect(() => {
		if (!state) return;
		if (busy) {
			if (!wasBusy.current) updatedToAtStart.current = state.updatedTo;
			wasBusy.current = true;
			return;
		}
		if (!wasBusy.current) return;
		wasBusy.current = false;
		onSettled?.();
		if (state.failure === null && state.updatedTo !== null && state.updatedTo !== updatedToAtStart.current) {
			toast({ variant: "success", message: t("updates.core.updated", { version: state.updatedTo }) });
		}
	}, [busy, onSettled, state, t]);

	const update = async () => {
		try {
			const read = ++revision.current;
			const next = await window.omp.hostOmpUpdate.now(deviceId);
			if (read === revision.current) setState(next);
		} catch (cause) {
			toastError({ title: t("updates.core.updateFailed"), error: cause });
		}
	};

	const mine = check?.device === deviceId ? check : undefined;
	if (!state && !mine?.core && !mine?.error) return null;
	return (
		<OmpToolRow
			checking={mine?.checking}
			device={deviceId}
			core={mine?.core}
			coreError={mine?.error}
			onUpdate={() => void update()}
			rowId={`setting-cli-tools-omp-${deviceId}`}
			state={state}
		/>
	);
}
