/**
 * Eager, lightweight host for the full-window machine setup takeover: keeps `SetupTakeover` and `MachineSetupView`
 * off the phone's first screen while never marking the app `inert` until the takeover component has actually loaded.
 * If the lazy chunk fails to load, the app stays interactive and an accessible Retry dialog lets the user retry.
 */
import { type ComponentType, useEffect, useLayoutEffect, useState } from "react";
import { loadChunk } from "../../lib/chunk-load";
import { useT } from "../../lib/i18n";
import { useMachineSetupNeeded, useMachineSetupStore } from "../../stores/machine-setup";
import { useUiStore } from "../../stores/ui";
import { Button, InlineNotice, Modal } from "../common";

export type SetupTakeoverComponent = ComponentType<{ open: boolean }>;

const defaultLoadTakeover = (): Promise<SetupTakeoverComponent> =>
	loadChunk(() => import("./SetupTakeover")).then(module => module.SetupTakeover);

export function SetupTakeoverHost({ load = defaultLoadTakeover }: { load?: () => Promise<SetupTakeoverComponent> }) {
	const t = useT();
	const needed = useMachineSetupNeeded();
	const [Takeover, setTakeover] = useState<SetupTakeoverComponent | null>(null);
	const [failed, setFailed] = useState(false);
	const [attempt, setAttempt] = useState(0);

	// biome-ignore lint/correctness/useExhaustiveDependencies: `attempt` intentionally retriggers the chunk load on Retry.
	useEffect(() => {
		if (!needed || Takeover !== null) return;
		let cancelled = false;
		setFailed(false);
		void load().then(
			component => {
				if (!cancelled) setTakeover(() => component);
			},
			() => {
				if (!cancelled) setFailed(true);
			},
		);
		return () => {
			cancelled = true;
		};
	}, [needed, Takeover, load, attempt]);

	const active = needed && Takeover !== null;
	useLayoutEffect(() => {
		useMachineSetupStore.getState().setTakeover(active);
		if (!active) return;
		useUiStore.getState().closeCommandPalette();
		useUiStore.setState({ destination: "session" });
		return () => useMachineSetupStore.getState().setTakeover(false);
	}, [active]);

	if (Takeover) return <Takeover open={needed} />;
	if (!needed || !failed) return null;
	return (
		<Modal
			footer={
				<Button onClick={() => setAttempt(count => count + 1)} variant="primary">
					{t("common.retry")}
				</Button>
			}
			onClose={() => setAttempt(count => count + 1)}
			open
			size="sm"
			title={t("machineSetup.install.title")}
		>
			<div data-testid="setup-takeover-failed">
				<InlineNotice live title={t("common.loadFailed")} tone="danger" />
			</div>
		</Modal>
	);
}
