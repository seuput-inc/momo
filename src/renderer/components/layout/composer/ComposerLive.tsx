/**
 * The composer's "work is going on" cue: a particle field behind the box's content whose strength follows how hard
 * the session works (`composer-workload.ts`: the turn's tok/s, how many tools, agents and shells work at once, and
 * the tokens the session holds). A turn waiting on its first token is a breathing rim and a few dots afloat; fast
 * output from several workers fills the field, quickens it and warms the rim. Between turns, while this tab's
 * subagents, shells or delegated sessions still run (`background`), the field is what that work alone makes of it and the Send
 * button gets a still ring with a tooltip saying that sending starts a turn right away. A question or approval waiting
 * on the user wins: no particles, the box holds a still warning tint. When the work ends the field fades out.
 *
 * Everything is read from the stores the work board and the dock read (the run state, the turn meter, the tools and
 * subagent stores, the shared jobs poll); nothing here polls. The field is the shared `common/ParticleField` a bot's
 * item at work draws behind its row; components.css `.omp-composer-particles` places it and draws the rim.
 */
import {
	type ComponentProps,
	type CSSProperties,
	type ReactElement,
	type ReactNode,
	useEffect,
	useRef,
	useState,
} from "react";
import { useBackgroundJobs } from "../../../hooks/use-background-jobs";
import { useOverlayPresence } from "../../../hooks/use-overlay-presence";
import { useSessionWork } from "../../../hooks/use-session-work";
import { useTabPollKey } from "../../../hooks/use-tab-poll";
import { useFocusedRun } from "../../../hooks/use-tab-run";
import { cx } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { turnMeterTokens } from "../../../lib/turn-meter";
import { isUserBlockingRequest, useExtensionUiStore } from "../../../stores/extension-ui";
import { useMessagesStore } from "../../../stores/messages";
import { useSessionStore } from "../../../stores/session";
import { useRuntimeTabId } from "../../../stores/session-runtime-context";
import { useSubagentsStore } from "../../../stores/subagents";
import { useTabsStore } from "../../../stores/tabs";
import { useToolsStore } from "../../../stores/tools";
import { type LiveState, ParticleField, Tooltip, useWindowVisible } from "../../common";
import { liveWorkState, workingAgentCount } from "../live-work";
import {
	COMPOSER_PARTICLES,
	composerParticleField,
	easeIntensity,
	WORKLOAD_STEP_MS,
	workloadIntensity,
} from "./composer-workload";

/** The cue this tab's composer shows, and how many agents and shells stand behind a background one. */
export function useComposerLive(): { state: LiveState | null; background: number } {
	const streaming = useSessionStore(s => s.isStreaming);
	// A joining viewer can have a host summary before it receives the first roster frame.
	const { summary, run } = useFocusedRun();
	const roster = useSubagentsStore(s => (s.subagents.size ? workingAgentCount(s.subagents.values()) : undefined));
	const agents = roster ?? workingAgentCount(summary?.agents ?? []);
	const shells = useBackgroundJobs().length;
	const blocking = useExtensionUiStore(
		s => s.pendingRequests.filter(request => isUserBlockingRequest(s, request)).length,
	);
	const pollTab = useTabPollKey();
	const sessions = useSessionWork(pollTab);
	// Stock's own word that background work keeps the session unsettled (main's `settling`): at least one thing runs,
	// even when the jobs poll has not read it yet or it is something the poll does not list. Same tab as that poll.
	const settling = useTabsStore(s => s.tabs.some(tab => tab.id === pollTab && tab.settling === true));
	const background = Math.max(agents + shells + sessions, settling || run.settling ? 1 : 0);
	return {
		state: liveWorkState({ streaming, waiting: blocking, background }),
		background,
	};
}

/** How hard this tab's session works now, 0–1 (`workloadIntensity`); 0 while nothing works or it waits on the person. */
function useComposerWorkload(state: LiveState | null, background: number): number {
	const turn = state === "turn";
	const rate = useMessagesStore(s => (turn ? s.turnMeter.rate : null));
	const produced = useMessagesStore(s => turnMeterTokens(s.turnMeter));
	const held = useSessionStore(s => s.contextUsage?.tokens ?? 0);
	const tools = useToolsStore(s => (turn ? s.liveTools.size : 0));
	if (state !== "turn" && state !== "background") return 0;
	return workloadIntensity({ tokensPerSecond: rate, activity: tools + background, tokens: held + produced });
}

/**
 * `target` as it is shown: eased toward each new reading in small steps (`easeIntensity`), so a rate that leaps makes
 * the field swell, never jump. It starts from nothing, and holds its place while the window is hidden.
 */
function useEasedIntensity(target: number): number {
	const [shown, setShown] = useState(0);
	const visible = useWindowVisible();
	useEffect(() => {
		if (shown === target || !visible) return;
		const timer = setTimeout(() => setShown(from => easeIntensity(from, target, WORKLOAD_STEP_MS)), WORKLOAD_STEP_MS);
		return () => clearTimeout(timer);
	}, [shown, target, visible]);
	return shown;
}

/**
 * The particle field behind the composer box's content; mount it first inside `.omp-composer-box`. Nothing while idle;
 * the field of the work that just ended stays for its fade-out.
 */
export function ComposerParticles(): ReactElement | null {
	const { state, background } = useComposerLive();
	const intensity = useEasedIntensity(useComposerWorkload(state, background));
	const presence = useOverlayPresence(state !== null, "slow");
	const visible = useWindowVisible();
	// What is fading out is the last state that worked.
	const last = useRef<LiveState>("turn");
	if (state !== null) last.current = state;
	const tabId = useRuntimeTabId();
	if (!presence.mounted) return null;
	const shown = state ?? last.current;
	const field = composerParticleField(intensity);
	return (
		<span
			aria-hidden
			className={cx("omp-composer-particles", presence.closing ? "omp-fade-out" : "omp-fade-in")}
			data-composer-intensity={field.intensity}
			data-paused={visible ? undefined : ""}
			data-working={shown}
			style={{ "--composer-rim": field.rim } as CSSProperties}
		>
			{shown !== "waiting" && (
				<>
					<span className="omp-composer-particles-rim" />
					<ParticleField capacity={COMPOSER_PARTICLES} field={field} seed={tabId ?? "composer"} />
				</>
			)}
		</span>
	);
}

/** Wraps the composer's action button: its tooltip and ring tell that background work runs and a send starts at once. */
export function ComposerSend({
	label,
	shortcut,
	cue = true,
	children,
}: {
	label: string;
	/** macOS-spelled chord shown after the tooltip text. */
	shortcut?: string;
	/** The button sends (false while it is Stop, which the background cue does not describe). */
	cue?: boolean;
	children: ComponentProps<typeof Tooltip>["children"];
}): ReactNode {
	const t = useT();
	const { state, background } = useComposerLive();
	const live = cue && state === "background";
	return (
		<span className="omp-composer-send-live" data-composer-live={live ? "background" : undefined}>
			<Tooltip content={live ? t("input.live.background", { count: background }) : label} shortcut={shortcut}>
				{children}
			</Tooltip>
		</span>
	);
}
