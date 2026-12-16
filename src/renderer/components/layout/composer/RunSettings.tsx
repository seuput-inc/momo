/** Run settings keep speed, session controls and the model roles link within one tap of the approval shield. */

import { ArrowUpRight, Gauge, Layers, Maximize2, OctagonX, Rocket, SlidersHorizontal, Turtle, Zap } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import type { RpcResponse, RpcSessionState } from "../../../../shared/rpc-types";
import { cx } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { modelSelector } from "../../../lib/model-usage";
import { useTabRpc } from "../../../lib/tab-rpc";
import { useModelStore } from "../../../stores/model";
import { type SessionStore, useSessionStore } from "../../../stores/session";
import { sessionRuntimeStore, useRuntimeTabId } from "../../../stores/session-runtime-context";
import { type SettingsStore, useSettingsStore } from "../../../stores/settings";
import { toast, toastError } from "../../../stores/toast";
import { useUiStore } from "../../../stores/ui";
import { Button, SwitchTile } from "../../common";

type ToggleKind = "settings" | "prewalk";

/**
 * Run one session-toggle RPC and fold the authoritative state back into the
 * stores of the tab that asked — never into a tab or session selected while
 * the call was in flight.
 */
function useSessionToggle() {
	const t = useT();
	const rpc = useTabRpc();
	const tabId = useRuntimeTabId();
	const [pending, setPending] = useState(false);
	const run = async (action: () => Promise<RpcResponse>, kind: ToggleKind = "settings") => {
		if (pending) return;
		const session = sessionRuntimeStore<SessionStore>(tabId, "session") ?? useSessionStore;
		const settings = sessionRuntimeStore<SettingsStore>(tabId, "settings") ?? useSettingsStore;
		const originSession = session.getState().sessionId;
		setPending(true);
		try {
			const response = await action();
			if (!response.success) throw new Error(response.error);
			const data = response.data as { enabled?: boolean } | undefined;
			if (kind === "prewalk" && typeof data?.enabled === "boolean") {
				if (session.getState().sessionId === originSession) session.setState({ prewalkArmed: data.enabled });
				return;
			}
			const current = await rpc.getState();
			if (!current.success) throw new Error(current.error);
			if (session.getState().sessionId !== originSession) return;
			const state = current.data as RpcSessionState;
			settings.getState().setFromState(state);
		} catch (cause) {
			toastError({ title: t("input.runSettings.failed"), error: cause });
		} finally {
			setPending(false);
		}
	};
	return { pending, run };
}

// Leave the longer Korean labels (notably Batch steers on Windows) enough room in the left column.
// With an odd count, the final switch spans both columns so it stays aligned with the right edge.
const TILE_COLUMNS = "grid grid-cols-[minmax(0,1.1fr)_minmax(0,1fr)] gap-x-1 [&>:last-child:nth-child(odd)]:col-span-2";

/**
 * Fast, Slow and Ultrafast as switch tiles, two to a row (each only where the model offers the tier). The explanation
 * of each is behind its (i); "not on this model" dims the glyph and joins the explanation instead of a badge.
 */
function SpeedFields() {
	const t = useT();
	const fastSupported = useModelStore(s => s.fastModeSupported);
	const fastEnabled = useModelStore(s => s.fastModeEnabled);
	const fastActive = useModelStore(s => s.fastModeActive);
	const toggleFastMode = useModelStore(s => s.toggleFastMode);
	const ultrafastSupported = useModelStore(s => s.ultrafastSupported);
	const ultrafastEnabled = useModelStore(s => s.ultrafastEnabled);
	const toggleUltrafastMode = useModelStore(s => s.toggleUltrafastMode);
	const slowSupported = useModelStore(s => s.slowModeSupported);
	const slowEnabled = useModelStore(s => s.slowModeEnabled);
	const slowScope = useModelStore(s => s.slowModeScope);
	const toggleSlowMode = useModelStore(s => s.toggleSlowMode);
	const fastIdle = fastEnabled && !fastActive;
	if (!fastSupported && !fastEnabled && !slowSupported && !ultrafastSupported) return null;
	return (
		<div className={cx("-mx-1.5", TILE_COLUMNS)} data-switch-grid>
			{/* Offered only where the model has a faster tier; a tier left on elsewhere stays visible to turn off. */}
			{(fastSupported || fastEnabled) && (
				<SwitchTile
					infoEnd
					checked={fastEnabled}
					data-fast-mode
					description={
						fastIdle
							? `${t("input.runSettings.fastDesc")} ${t("input.runSettings.fastInactive")}`
							: t("input.runSettings.fastDesc")
					}
					icon={<Zap className={cx(fastIdle && "opacity-50")} />}
					label={t("input.runSettings.fast")}
					onCheckedChange={() => void toggleFastMode()}
				/>
			)}
			{slowSupported && (
				<SwitchTile
					infoEnd
					checked={slowEnabled}
					data-slow-mode
					description={t(
						slowScope === "global" ? "input.runSettings.slowDescGlobal" : "input.runSettings.slowDescSession",
					)}
					icon={<Turtle />}
					label={t("input.runSettings.slow")}
					onCheckedChange={() => void toggleSlowMode()}
				/>
			)}
			{ultrafastSupported && (
				<SwitchTile
					infoEnd
					checked={ultrafastEnabled}
					data-ultrafast-mode
					description={t("input.runSettings.ultrafastDesc")}
					icon={<Gauge />}
					label={t("input.runSettings.ultrafast")}
					onCheckedChange={() => void toggleUltrafastMode()}
				/>
			)}
		</div>
	);
}

// The preference is global. Only a matching model with a larger window can use it.
function ExtendedContextField({ selector }: { selector: string }) {
	const t = useT();
	const rpc = useTabRpc();
	const [extended, setExtended] = useState<boolean>();
	const [saving, setSaving] = useState(false);
	const read = useCallback(async () => {
		const res = await rpc.getSettings(["extendedContext"]);
		if (!res.success) throw new Error(res.error);
		const data = res.data as
			| {
					extendedContextModel?: string;
					extendedContextSupported?: boolean;
					values?: { extendedContext?: unknown };
			  }
			| undefined;
		if (data?.extendedContextSupported !== true || data.extendedContextModel !== selector) return undefined;
		const value = data.values?.extendedContext;
		return typeof value === "boolean" ? value : undefined;
	}, [rpc, selector]);

	useEffect(() => {
		let current = true;
		void read()
			.catch(() => undefined)
			.then(value => {
				if (current) setExtended(value);
			});
		return () => {
			current = false;
		};
	}, [read]);

	if (extended === undefined) return null;
	const write = async (next: boolean) => {
		setSaving(true);
		try {
			const res = await rpc.setSetting("extendedContext", next);
			if (!res.success) throw new Error(res.error);
			setExtended(await read());
			toast({
				variant: "success",
				message: t(next ? "input.runSettings.extendedOn" : "input.runSettings.extendedOff"),
			});
		} catch (error) {
			toastError({ title: t("settings.saveFailed"), error });
		} finally {
			setSaving(false);
		}
	};
	return (
		<SwitchTile
			infoEnd
			checked={extended}
			description={t("input.runSettings.extendedDesc")}
			disabled={saving}
			icon={<Maximize2 />}
			label={t("input.runSettings.extended")}
			onCheckedChange={next => void write(next)}
		/>
	);
}

export default function RunSettings({ onClose }: { onClose: () => void }) {
	const t = useT();
	const rpc = useTabRpc();
	const steeringMode = useSettingsStore(s => s.steeringMode);
	const interruptMode = useSettingsStore(s => s.interruptMode);
	const prewalkArmed = useSessionStore(s => s.prewalkArmed);
	const ready = useSessionStore(s => s.status === "ready");
	const selector = useModelStore(s => s.model && modelSelector(s.model));
	const { pending, run } = useSessionToggle();

	return (
		<>
			<SpeedFields />
			<div
				aria-busy={pending}
				className={cx("-mx-3 border-t border-(--sc-line) px-1.5 pt-1", TILE_COLUMNS)}
				data-switch-grid
			>
				<SwitchTile
					infoEnd
					checked={steeringMode === "all"}
					description={t("input.more.steeringAllDesc")}
					disabled={pending}
					icon={<Layers />}
					label={t("input.more.steeringAll")}
					onCheckedChange={next => void run(() => rpc.setSteeringMode(next ? "all" : "one-at-a-time"))}
				/>
				<SwitchTile
					infoEnd
					checked={interruptMode === "immediate"}
					description={t("input.more.interruptImmediateDesc")}
					disabled={pending}
					icon={<OctagonX />}
					label={t("input.more.interruptImmediate")}
					onCheckedChange={next => void run(() => rpc.setInterruptMode(next ? "immediate" : "wait"))}
				/>
				<SwitchTile
					infoEnd
					checked={prewalkArmed}
					description={t("cmd.prewalk.desc")}
					disabled={pending}
					icon={<Rocket />}
					label={t("cmd.prewalk")}
					onCheckedChange={next => void run(() => rpc.setPrewalk(next), "prewalk")}
				/>
				{ready && selector && <ExtendedContextField key={selector} selector={selector} />}
			</div>
			{/* Pinned to the popover's foot (flush with its edge: sticky counts the surface's 12 px padding in): in a short
			    window the rows above scroll under it, so it is never half cut. A phone's sheet scrolls as one, unpinned,
			    and ends 16 px under this row on top of the sheet's own home-indicator padding, so the row scrolls clear
			    of the gesture bar on a phone that reports no inset too (#549). */}
			<div className="sticky -bottom-3 z-10 -mx-3 -mb-1 border-t border-(--sc-line) bg-(--sc-surface-popover) px-1 pt-1 in-[.omp-action-sheet]:static in-[.omp-action-sheet]:mb-0 in-[.omp-action-sheet]:bg-transparent in-[.omp-action-sheet]:pb-4">
				<Button
					className="w-full justify-start"
					data-run-sheet-row
					icon={<SlidersHorizontal aria-hidden className="text-(--sc-text-muted)" />}
					onClick={() => {
						onClose();
						useUiStore.getState().openSettings("models:roles");
					}}
					size="sm"
					trailingIcon={<ArrowUpRight aria-hidden className="ml-auto text-(--sc-text-subtle)" />}
					variant="ghost"
				>
					{t("input.runSettings.modelRoles")}
				</Button>
			</div>
		</>
	);
}
