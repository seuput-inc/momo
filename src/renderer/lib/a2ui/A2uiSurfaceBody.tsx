/**
 * System-level A2UI surface body (runs inside the lazy A2UI engine chunk, never on the first screen).
 *
 * Renders one or more declarative A2UI v1.0 surfaces from a `messages` array using Momo's catalog-only
 * `A2uiSession` and design-kit `SurfaceView`s. When `onAction` is supplied and `inert` is not forced,
 * Button actions emit resolved `A2uiAction` objects (including `dataModel` when `sendDataModel: true`).
 *
 * Input preservation: if a parent re-renders with an equivalent `messages` array (or appends new
 * envelopes to the same prefix), the existing `A2uiSession` keeps any edits the person typed into its
 * data model. If earlier envelopes change, the call key bumps so the session rebuilds cleanly.
 */

import type { ActionPayload, RendererErrorMessage } from "@a2ui/web_core";
import { useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import type { A2uiAction } from "../../../../resources/gui-bridge/modes/a2ui-contracts";
import { InlineNotice } from "../../components/common";
import { cx, uiLocale } from "../format";
import { useT } from "../i18n";
import { A2uiSession, a2uiActionOf } from "./session";
import { SurfaceView } from "./views/SurfaceView";

export interface A2uiSurfaceBodyProps {
	/** Declarative A2UI v1.0 envelopes (`createSurface`, `updateComponents`, `updateDataModel`, `deleteSurface`). */
	messages: readonly unknown[];
	/** Called when the person presses a Button with `action.event`. Omit for display-only (inert) surfaces. */
	onAction?: (action: A2uiAction) => void;
	/** Explicitly force the surface inert (disabled inputs, non-interactive buttons), even when `onAction` is set. */
	inert?: boolean;
	/** Optional Button id that keeps a check mark on single-surface views. */
	pressedId?: string;
	/** Optional per-surface map of Button ids that keep a check mark on multi-surface views. */
	pressedBySurface?: Readonly<Record<string, string | undefined>>;
	/** Optional callback invoked whenever the rendered message list produces validation/render errors. */
	onErrors?: (errors: readonly RendererErrorMessage[]) => void;
	/** Show a default inline notice when `messages` has errors (default `false`: callers may render their own). */
	showErrors?: boolean;
	/** Optional extra className on the container. */
	className?: string;
	/** Optional `data-a2ui-system-surface` attribute value for testing or container styling. */
	surfaceTestId?: string;
}

function stableJson(value: unknown): string {
	try {
		return JSON.stringify(value) ?? "";
	} catch {
		return "";
	}
}

export function A2uiSurfaceBody({
	messages,
	onAction,
	inert,
	pressedId,
	pressedBySurface,
	onErrors,
	showErrors = false,
	className,
	surfaceTestId,
}: A2uiSurfaceBodyProps) {
	const t = useT();
	const session = useMemo(() => new A2uiSession(uiLocale()), []);
	useEffect(() => () => session.dispose(), [session]);

	const [submission, setSubmission] = useState<ActionPayload>();
	const isInert = inert ?? !onAction;
	const onActionRef = useRef(onAction);
	onActionRef.current = onAction;
	const onErrorsRef = useRef(onErrors);
	onErrorsRef.current = onErrors;

	useEffect(() => {
		if (isInert) return;
		return session.onAction(async payload => {
			if (!onActionRef.current) return;
			await onActionRef.current(a2uiActionOf(session, payload));
			setSubmission(payload);
		});
	}, [isInert, session]);

	// Track serialized message elements so equivalent parent re-renders preserve user-typed inputs,
	// prefix appends apply incrementally, and any in-place edit triggers a clean rebuild.
	const syncState = useRef<{ epoch: number; serialized: string[] }>({ epoch: 0, serialized: [] });
	const serialized = useMemo(() => messages.map(stableJson), [messages]);
	const callKey = useMemo(() => {
		const prev = syncState.current;
		const isPrefixExtension =
			serialized.length >= prev.serialized.length &&
			prev.serialized.every((item, index) => item === serialized[index]);
		if (prev.serialized.length > 0 && !isPrefixExtension) {
			prev.epoch += 1;
		}
		prev.serialized = serialized;
		return `system-${prev.epoch}`;
	}, [serialized]);

	useLayoutEffect(() => {
		session.sync([{ id: callKey, key: callKey, messages, streaming: false, refused: false }]);
	}, [session, callKey, messages]);

	useSyncExternalStore(session.subscribe, () => session.version);

	const drawn = session.call(callKey);
	const errors = drawn?.errors ?? [];
	const errorSignature = useMemo(
		() => errors.map(e => `${e.error.code}:${e.error.path}:${e.error.message}`).join("\n"),
		[errors],
	);
	useEffect(() => {
		if (errorSignature) onErrorsRef.current?.(errors);
		// eslint-disable-next-line react-hooks/exhaustive-deps -- fire when error set changes
	}, [errorSignature, errors]);

	const surfaces = [...(drawn?.surfaces ?? [])].flatMap(id => {
		const surface = session.surface(id);
		return surface ? [surface] : [];
	});

	if (surfaces.length === 0 && (!showErrors || errors.length === 0)) return null;

	return (
		<div className={cx("flex min-w-0 flex-col gap-3", className)} data-a2ui-system-surface={surfaceTestId ?? ""}>
			{showErrors && errors.length > 0 ? (
				<InlineNotice
					detail={errors.map(e => e.error.message).join("\n")}
					title={t("pluginUi.panel.malformed")}
					tone="warning"
				/>
			) : null}
			{surfaces.map(surface => (
				<SurfaceView
					inert={isInert}
					key={surface.id}
					pressedId={pressedBySurface?.[surface.id] ?? pressedId}
					submission={submission}
					surface={surface}
				/>
			))}
		</div>
	);
}
