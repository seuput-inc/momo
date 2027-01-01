/**
 * Extension UI dispatcher: renders the oldest pending extension_ui_request as a
 * docked prompt card above the composer, turns `notify` into a toast, enforces
 * timeouts, and renders extension widgets and status lines.
 */

import { Fragment, Suspense, useEffect, useMemo, useState } from "react";
import { createPortal } from "react-dom";
import type { ExtensionUIRequest } from "../../../shared/rpc-types";
import { useExtensionUiResponder } from "../../hooks/use-extension-ui";
import { AnsiText, hasAnsi, parseAnsi } from "../../lib/ansi";
import { lazyChunk } from "../../lib/chunk-load";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { NEXT_PROMPT_WIDGET } from "../../lib/next-prompt";
import { useExtensionUiStore } from "../../stores/extension-ui";
import { useRuntimeTabId } from "../../stores/session-runtime-context";
import { toast } from "../../stores/toast";
import { useAskDock, useBelowEditorDock } from "./prompt/ask-dock";
import { PromptQueueContext } from "./prompt/PromptCard";

const DialogContent = lazyChunk(() => import("./ExtensionDialogContent"));

const NON_DIALOG_METHODS = new Set(["notify", "setStatus", "setWidget", "setTitle", "set_editor_text", "cancel"]);
const TIMED_METHODS = new Set(["select", "confirm", "input", "ask", "form"]);

export const isDialogRequest = (request: Pick<ExtensionUIRequest, "method">) => !NON_DIALOG_METHODS.has(request.method);

function WidgetList({ widgets, className }: { widgets: Array<[string, string[]]>; className: string }) {
	if (widgets.length === 0) return null;
	return (
		<div className={className}>
			{widgets.map(([name, lines]) => (
				<div
					aria-label={name}
					className="pointer-events-auto rounded-(--sc-radius-lg) border border-(--sc-line) bg-(--sc-surface-popover) px-3 py-2 shadow-(--sc-shadow-md)"
					key={name}
					role="region"
				>
					<div className="mb-1 text-sc-xs font-medium text-(--sc-text-muted)">{name}</div>
					{lines.map((line, i) => (
						<div
							className="font-mono text-sc-xs leading-snug break-words whitespace-pre-wrap text-(--sc-text)"
							key={i}
						>
							{line === "" ? "\u00A0" : <AnsiText text={line} />}
						</div>
					))}
				</div>
			))}
		</div>
	);
}

// Ponytail can publish its terminal badge under a generic key such as "mode".
function isPonytailStatus(key: string, text: string): boolean {
	if (key.toLowerCase() === "ponytail") return true;
	const prefix = text.slice(0, 256);
	const label = hasAnsi(prefix)
		? parseAnsi(prefix)
				.map(segment => segment.text)
				.join("")
		: prefix;
	return /^[^\p{L}\p{N}]*ponytail\s*:/iu.test(label);
}

function ExtensionSurfaces() {
	const t = useT();
	const above = useAskDock();
	const below = useBelowEditorDock();
	const widgetPanels = useExtensionUiStore(s => s.widgetPanels);
	const placements = useExtensionUiStore(s => s.widgetPlacements);
	const statuses = useExtensionUiStore(s => s.statusWidgets);
	const widgets = Object.entries(widgetPanels).filter(([key]) => key !== NEXT_PROMPT_WIDGET);
	const belowWidgets = below ? widgets.filter(([key]) => placements[key] === "belowEditor") : [];
	const aboveWidgets = below ? widgets.filter(([key]) => placements[key] !== "belowEditor") : widgets;
	const statusTexts = Object.entries(statuses)
		.filter(([key, text]) => !isPonytailStatus(key, text))
		.sort(([a], [b]) => a.localeCompare(b))
		.map(([, text]) => text.replace(/\s+/g, " ").trim())
		.filter(Boolean);
	const aboveSurface = (
		<WidgetList
			className={cx(
				"pointer-events-none flex max-h-[40vh] flex-col gap-1.5 overflow-y-auto",
				above
					? "mb-2"
					: "omp-widget-float fixed bottom-9 left-1/2 z-(--sc-z-widget) w-[min(560px,92vw)] -translate-x-1/2",
			)}
			widgets={aboveWidgets}
		/>
	);
	return (
		<>
			{aboveWidgets.length > 0 && (above ? createPortal(aboveSurface, above) : aboveSurface)}
			{below &&
				createPortal(
					<>
						<WidgetList
							className="mt-2 flex max-h-[30vh] flex-col gap-1.5 overflow-y-auto"
							widgets={belowWidgets}
						/>
						{statusTexts.length > 0 && (
							<div
								aria-label={t("extDialog.status")}
								className="flex min-w-0 items-center gap-1.5 overflow-hidden px-3 pt-1.5 text-sc-xs whitespace-nowrap text-(--sc-text-muted)"
								data-extension-status
								role="group"
							>
								{statusTexts.map((text, i) => (
									<Fragment key={i}>
										{i > 0 && (
											<span aria-hidden className="text-(--sc-text-subtle)">
												·
											</span>
										)}
										<span className="min-w-0 truncate">
											<AnsiText text={text} />
										</span>
									</Fragment>
								))}
							</div>
						)}
					</>,
					below,
				)}
		</>
	);
}

function useCountdown(request: ExtensionUIRequest | null, arrivedAt: number | undefined): number | null {
	const timeout = request && TIMED_METHODS.has(request.method) && "timeout" in request ? request.timeout : undefined;
	const [, setTick] = useState(0);
	useEffect(() => {
		if (timeout === undefined) return;
		const timer = setInterval(() => setTick(v => v + 1), 200);
		return () => clearInterval(timer);
	}, [timeout]);
	return timeout === undefined ? null : Math.max(0, timeout - (Date.now() - (arrivedAt ?? Date.now())));
}

function ActiveDialog(props: ActiveDialogProps) {
	return (
		<Suspense fallback={null}>
			<DialogContent {...props} />
		</Suspense>
	);
}

export interface ActiveDialogProps {
	request: ExtensionUIRequest;
	remaining: number | null;
	arrivedAt: number | undefined;
}

export function ExtensionDialog() {
	const sendResponse = useExtensionUiResponder();
	const tabId = useRuntimeTabId();
	const pending = useExtensionUiStore(s => s.pendingRequests);
	const selected = useExtensionUiStore(s => s.selectedRequestId);
	const arrivals = useExtensionUiStore(s => s.arrivedAt);
	const removeRequest = useExtensionUiStore(s => s.removeRequest);
	const loginRequestIds = useExtensionUiStore(s => s.loginRequestIds);

	const dialogs = useMemo(
		() => pending.filter(req => !NON_DIALOG_METHODS.has(req.method) && !Object.hasOwn(loginRequestIds, req.id)),
		[pending, loginRequestIds],
	);
	const request = (selected && dialogs.find(d => d.id === selected)) || dialogs[0] || null;
	const arrivedAt = request ? arrivals[request.id] : undefined;
	const remaining = useCountdown(request, arrivedAt);

	useEffect(() => {
		for (const req of pending) {
			if (Object.hasOwn(loginRequestIds, req.id)) continue;
			if (req.method === "notify") {
				if (!req.message.startsWith("xd://: mounted")) {
					const variant = req.notifyType ?? "info";
					toast({
						variant,
						message: req.message,
						durationMs: variant === "error" ? Number.POSITIVE_INFINITY : 6000,
					});
				}
				removeRequest(req.id);
			} else if (req.method === "set_editor_text") {
				window.dispatchEvent(
					new CustomEvent("omp:fill-composer", {
						detail: { text: req.text, images: req.images, prepend: req.prepend, tabId },
					}),
				);
				removeRequest(req.id);
			} else if (NON_DIALOG_METHODS.has(req.method)) {
				removeRequest(req.id);
			}
		}
	}, [pending, removeRequest, tabId, loginRequestIds]);

	useEffect(() => {
		if (!request || remaining === null || remaining > 0) return;
		sendResponse({ type: "extension_ui_response", id: request.id, cancelled: true, timedOut: true });
		removeRequest(request.id);
	}, [request, remaining, removeRequest, sendResponse]);

	return (
		<>
			<ExtensionSurfaces />
			{request && (
				<PromptQueueContext.Provider value={dialogs.length - 1}>
					<ActiveDialog arrivedAt={arrivedAt} key={request.id} remaining={remaining} request={request} />
				</PromptQueueContext.Provider>
			)}
		</>
	);
}

/** A child session's first open card, drawn inside the child's runtime in its opener's ask dock. */
export function ChildAskCard() {
	const pending = useExtensionUiStore(s => s.pendingRequests);
	const arrivals = useExtensionUiStore(s => s.arrivedAt);
	const loginRequestIds = useExtensionUiStore(s => s.loginRequestIds);
	const request = pending.find(req => isDialogRequest(req) && !Object.hasOwn(loginRequestIds, req.id)) ?? null;
	const arrivedAt = request ? arrivals[request.id] : undefined;
	const remaining = useCountdown(request, arrivedAt);
	return request ? (
		<ActiveDialog arrivedAt={arrivedAt} key={request.id} remaining={remaining} request={request} />
	) : null;
}
