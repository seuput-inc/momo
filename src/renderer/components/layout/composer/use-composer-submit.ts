/**
 * useComposerSubmit: the composer submit controller extracted from InputArea.
 * Owns the entire send pipeline: bash/python mode dispatch, yield-queue
 * shorthand, slash-command routing, and the prompt/steer dispatch.
 */

import { useCallback, useEffect, useRef } from "react";
import type { AgentMessage, AvailableCommand } from "../../../../shared/rpc-types";
import { refreshNextPromptAfterBash } from "../../../hooks/use-next-prompt";
import { hydrateTabSession } from "../../../hooks/use-rpc-events";
import { isGuiOnlyBuiltinCommand, planComposerSubmit, settleComposerResponse } from "../../../lib/composer-submit";
import { expandEmoticons } from "../../../lib/emoji";
import { rememberHistoryImages } from "../../../lib/history-images";
import { useT } from "../../../lib/i18n";
import { parseComposerMode } from "../../../lib/input-modes";
import { clearSessionContext } from "../../../lib/messages";
import { holdMessage, sendsHeld } from "../../../lib/outbox-delivery";
import { danglingPasteFragment, dropReferencedPastes, expandPasteMarkers } from "../../../lib/paste-blobs";
import { sendWithReceipt } from "../../../lib/prompt-delivery";
import { promptImages } from "../../../lib/prompt-images";
import { IMAGE_ONLY_CHIP } from "../../../lib/queue-chip";
import { parseQueueShorthand, splitQueuedMessages } from "../../../lib/queue-input";
import { parseSlashCommand } from "../../../lib/slash-command";
import { useTabRpc } from "../../../lib/tab-rpc";
import { type ComposerImage, type ComposerStore, useComposerStore } from "../../../stores/composer";
import { useInputHistoryStore } from "../../../stores/input-history";
import { type MessagesStore, promptEcho, useMessagesStore } from "../../../stores/messages";
import { type QueueStore, useQueueStore } from "../../../stores/queue";
import { type SessionStore, useSessionStore } from "../../../stores/session";
import { sessionRuntimeStore, useRuntimeTabId } from "../../../stores/session-runtime-context";
import { restoreTabComposer, useTabsStore } from "../../../stores/tabs";
import { toast, toastError } from "../../../stores/toast";
import { webRuntime } from "../../../web/runtime";

export function useComposerSubmit({
	text,
	images,
	sending,
	status,
	isStreaming,
	queuedMessageCount,
	commands,
	emojiAutocomplete,
	routeReady,
	setText,
	setImages,
	setMenu,
	setSending,
}: {
	text: string;
	images: ComposerImage[];
	sending: boolean;
	status: string;
	isStreaming: boolean;
	queuedMessageCount: number;
	commands: AvailableCommand[];
	emojiAutocomplete: boolean;
	routeReady: boolean;
	setText: (next: string | ((current: string) => string)) => void;
	setImages: (next: ComposerImage[] | ((current: ComposerImage[]) => ComposerImage[])) => void;
	setMenu: (menu: null) => void;
	setSending: (value: boolean) => void;
}) {
	const t = useT();
	const rpc = useTabRpc();
	const contextTabId = useRuntimeTabId();
	const activeTabId = useTabsStore(state => state.activeTabId);
	const runtimeTabId = contextTabId ?? activeTabId;
	const expandProse = useCallback(
		(draft: string) => (emojiAutocomplete ? expandEmoticons(expandPasteMarkers(draft)) : expandPasteMarkers(draft)),
		[emojiAutocomplete],
	);
	const heldSend = useRef<{ message: string; overrideText?: string } | null>(null);
	const send = useCallback(
		// `overrideText` sends a freshly computed value (voice dictation submit
		// trigger) instead of the rendered `text` state, which lags a setText.
		(overrideText?: string) => {
			const message = (overrideText ?? text).trim();
			if (!message && images.length === 0) return;
			// The previous send is still being answered (a prompt's round trip, a `!` command's whole run): the Enter is
			// held, not dropped, and goes out once that send settles (the effect below).
			if (sending) {
				heldSend.current = { message, overrideText };
				return;
			}
			// An edit that cut into a paste marker left text that names a paste but is not one: sending it would
			// hand the agent the literal fragment and lose the paste (DI-3).
			const fragment = danglingPasteFragment(message);
			if (fragment) {
				toast({ variant: "warning", message: t("input.paste.dangling", { fragment }) });
				return;
			}
			// ↑ history brings the pictures back with the text (stock keeps text only). History holds the
			// paste-expanded text, as stock's does: the blobs are freed once the send is accepted.
			const historyText = expandPasteMarkers(message);
			rememberHistoryImages(historyText, images);
			if (!routeReady || !runtimeTabId) return;
			// A tab whose omp is still starting takes the message: the tab runtime holds the command until it is ready.
			if (status !== "ready" && status !== "starting") {
				toast({ variant: "warning", message: t("input.agentConnecting") });
				return;
			}
			const originTabId = runtimeTabId;
			const originSession = sessionRuntimeStore<SessionStore>(originTabId, "session");
			const originComposer = sessionRuntimeStore<ComposerStore>(originTabId, "composer") ?? useComposerStore;
			if (originComposer.getState().sending) return;

			const originMessages = sessionRuntimeStore<MessagesStore>(originTabId, "messages") ?? useMessagesStore;
			const originSessionId = originSession?.getState().sessionId ?? useSessionStore.getState().sessionId;
			const originCwd = (originSession?.getState() ?? useSessionStore.getState()).cwd;
			const queue = sessionRuntimeStore<QueueStore>(originTabId, "queue") ?? useQueueStore;
			// A shared tab, or any tab a phone sends to, can be sent to by another device at the same moment:
			// whether a message joins the run (steer/follow-up) or starts one is the host's word, not this window's.
			const originTab = useTabsStore.getState().tabs.find(tab => tab.id === originTabId);
			const originDevice = originTab?.device;
			const hostDecides =
				originDevice !== undefined ||
				webRuntime() !== null ||
				originTab?.shared === true ||
				(originTab?.viewerCount ?? 0) > 0;
			const originStillActive = () =>
				originSession
					? sessionRuntimeStore<ComposerStore>(originTabId, "composer") === originComposer
					: useTabsStore.getState().activeTabId === originTabId &&
						useSessionStore.getState().sessionId === originSessionId;
			const restoreDraft = (draft: string, attachments: ComposerImage[]) =>
				restoreTabComposer(
					originTabId,
					originSessionId,
					draft,
					attachments,
					originSession ? originComposer : undefined,
				);

			const receipt = {
				queue,
				starting: status === "starting",
				recover: originSession
					? async () => {
							if (!originStillActive()) return;
							await hydrateTabSession(originTabId);
							const fresh = sessionRuntimeStore<MessagesStore>(originTabId, "messages");
							if (!fresh || fresh === originMessages || !originStillActive()) return;
							return {
								messages: fresh.getState().messages,
								queue: sessionRuntimeStore<QueueStore>(originTabId, "queue")?.getState(),
							};
						}
					: undefined,
			};

			// Paste markers expand to full blob content on every dispatch path (bash, python, prompt, queue
			// items): the wire only ever sees expanded text (TUI getExpandedText parity, regression #3737).
			// Which path a message takes is read from the draft as the user sees it, markers folded: a pasted
			// block that happens to start with `!`, `$ `, `/` or `->` stays a prompt, and the badge the
			// composer showed is the path it takes. Emoticon expansion runs at submit time over the prose
			// (input-controller.ts:617 — Enter without a trailing space after `:)`), never in a shell command
			// (`expandProse` above).
			const expandedMessage = expandProse(message);

			// ↑ history is a record of what the model received, so it is written only
			// once delivery is confirmed. Recording up front left every failed or
			// blocked send in the list, and a recalled entry replays a prompt that
			// never ran.
			const typedMode = parseComposerMode(message);
			// The link to the computer is down: a message waits in the outbox, shown above the field, and goes once the
			// link is back (lib/outbox-delivery.ts). A command, a shell line or a queue list needs the computer's answer
			// now: it stays in the field.
			if (originTab && sendsHeld(originTab)) {
				if (typedMode || message.startsWith("/") || parseQueueShorthand(message) !== undefined) {
					toast({ variant: "warning", message: t("outbox.messagesOnly") });
					return;
				}
				holdMessage(originTab, { text: expandedMessage, images: images.map(image => image.content) });
				setText("");
				setImages([]);
				setMenu(null);
				dropReferencedPastes(message);
				return;
			}
			const parsed = typedMode && { ...typedMode, body: expandPasteMarkers(typedMode.body) };
			// `! cmd` → bash, `$ code` → python mode (TUI parity): a running
			// ExecutionBubble stands in until the transcript record lands. Python's
			// language is left to the sidecar — interactive eval is python-only
			// today and the GUI tracks no kernel state to source it from.
			const execution =
				parsed?.body && parsed.mode === "bash"
					? {
							pending: {
								role: "bashExecution",
								command: parsed.body,
								excludeFromContext: parsed.excluded,
								timestamp: Date.now(),
								running: true,
							} satisfies AgentMessage,
							run: () =>
								rpc.bash(parsed.body, parsed.excluded).then(response => {
									// The command's output can change what the user says next.
									if (response.success) refreshNextPromptAfterBash(rpc);
									return response;
								}),
							failedTitle: t("input.bashFailed"),
						}
					: parsed?.body && parsed.mode === "python"
						? {
								pending: {
									role: "pythonExecution",
									code: parsed.body,
									timestamp: Date.now(),
									running: true,
								} satisfies AgentMessage,
								run: () => rpc.eval(parsed.body, undefined, parsed.excluded),
								failedTitle: t("input.evalFailed"),
							}
						: undefined;
			if (execution) {
				const { pending, failedTitle } = execution;
				const previousImages = images;
				setText("");
				setImages([]);
				setMenu(null);
				setSending(true);
				let accepted = false;
				originMessages?.getState().appendMessage(pending);
				void execution
					.run()
					.then(async response => {
						if (originStillActive()) originMessages?.getState().removeMessage(pending);
						if (!response.success) {
							restoreDraft(message, previousImages);
							toastError({ title: failedTitle, error: response });
							return;
						}
						accepted = true;
						useInputHistoryStore.getState().record(historyText, originCwd, rpc, originDevice);
						if (!originStillActive()) return;
						dropReferencedPastes(message);
						await hydrateTabSession(originTabId);
					})
					.catch(error => {
						if (accepted) {
							toastError({ title: t("input.refreshFailed"), error });
							return;
						}
						if (originStillActive()) originMessages?.getState().removeMessage(pending);
						restoreDraft(message, previousImages);
						toastError({ title: failedTitle, error });
					})
					.finally(() => {
						if (originStillActive()) setSending(false);
					});
				return;
			}

			// `->` / `=>` yield-queue shorthand (TUI #queueForYield parity): split an
			// enumerated list into one queue entry per item; first item prompts with
			// streamingBehavior:"followUp" when idle, everything else followUps;
			// images ride on the first item only.
			const queueBody = parseQueueShorthand(message);
			if (queueBody !== undefined) {
				const payload = promptImages(images.map(image => image.content));
				// Split the folded draft, then expand each item: a pasted block stays inside its own item.
				const items = splitQueuedMessages(queueBody).map(expandProse);
				// Bare prefix + no images hits the usage warning, it does NOT enqueue
				// (input-controller.ts:1186-1190). Images alone queue a single empty item.
				if (items.length === 0 && payload.length === 0) {
					toast({ variant: "warning", message: t("input.queue.usage") });
					return;
				}
				const previousImages = images;
				setText("");
				setImages([]);
				setMenu(null);
				const dispatchItems = items.length > 0 ? items : [""];
				if (dispatchItems.some(item => isGuiOnlyBuiltinCommand(item, commands))) {
					setText(message);
					setImages(previousImages);
					toast({ variant: "warning", message: t("input.queue.guiCommand") });
					return;
				}
				const startImmediately = hostDecides || (!isStreaming && queuedMessageCount === 0);
				// session.followUp throws on extension-command text (agent-session.ts:5508-5510),
				// so those items go through prompt, whose slash chain executes them.
				const extensionCommandNames = new Set(
					commands.filter(command => command.source === "extension").map(command => command.name),
				);
				setSending(true);
				void (async () => {
					let sent = 0;
					let pending: AgentMessage | undefined;
					let cancelPictures: (() => void) | undefined;
					try {
						for (let index = 0; index < dispatchItems.length; index++) {
							if (!originStillActive()) throw new Error("Tab changed during queue dispatch");
							const item = dispatchItems[index] ?? "";
							const itemImages = index === 0 ? payload : undefined;
							if (itemImages?.length && (hostDecides || !startImmediately)) {
								cancelPictures = queue.getState().expectImages(item || IMAGE_ONLY_CHIP, itemImages);
							}
							const isExtensionCommand = extensionCommandNames.has(parseSlashCommand(item)?.name ?? "");
							pending = originMessages.getState().noteOwnSend(item, itemImages);
							const response = await sendWithReceipt({
								...receipt,
								pending,
								lane: "followUp",
								request: () =>
									startImmediately && index === 0
										? rpc.prompt(item, itemImages, "followUp")
										: isExtensionCommand
											? rpc.prompt(item, itemImages)
											: rpc.followUp(item, itemImages),
							});
							if (!response.success) throw new Error(response.error ?? "queue dispatch failed");
							pending = undefined;
							cancelPictures = undefined;
							sent += 1;
						}
						// Only a fully dispatched shorthand enters history. A partial run
						// restores the unsent remainder as the draft, so recording the
						// original would offer ↑ a list whose first items already ran.
						useInputHistoryStore.getState().record(historyText, originCwd, rpc, originDevice);
						if (originStillActive()) dropReferencedPastes(message);
					} catch (error) {
						cancelPictures?.();
						if (pending) originMessages.getState().forgetOwnSend(pending);
						if (sent === 0) {
							// Zero items sent: restore the original draft (markers) and images.
							restoreDraft(message, previousImages);
						} else {
							// Partial failure: restore the remainder in the exact shorthand
							// shape the parser can consume again. Continuation indentation
							// prevents marker-looking lines inside one item from splitting.
							const remaining = dispatchItems.slice(sent);
							const remainingDraft =
								remaining.length === 1
									? `=> ${remaining[0]}`
									: `=>\n${remaining
											.map((item, index) => `${index + 1}. ${item.replaceAll("\n", "\n   ")}`)
											.join("\n")}`;
							restoreDraft(remainingDraft, []);
							if (originStillActive()) dropReferencedPastes(message);
						}
						toast({
							variant: "error",
							title: t("input.sendFailed"),
							message:
								sent > 0 ? t("input.queue.partial", { sent, total: dispatchItems.length }) : String(error),
						});
					} finally {
						if (originStillActive()) setSending(false);
					}
				})();
				return;
			}

			// Routing/guarding/hydration policy lives in lib/composer-submit:
			// slash commands always go through prompt (server parses them even
			// while streaming), session-replacing commands are blocked while
			// busy, and local-only resolutions rehydrate the transcript.
			const payload = promptImages(images.map(image => image.content));
			const submit = planComposerSubmit({
				message: expandedMessage,
				typed: message,
				images: payload,
				isStreaming,
				commands,
				hostDecides,
				rpc,
			});
			if (submit.kind === "blocked") return;
			if (submit.kind === "handled") {
				useInputHistoryStore.getState().record(historyText, originCwd, rpc, originDevice);
				setText("");
				setImages([]);
				setMenu(null);
				dropReferencedPastes(message);
				return;
			}
			// Native /clear: drop context in place via clear_context RPC; the draft
			// is restored when the server refuses (busy).
			if (submit.kind === "clear") {
				const previousImages = images;
				setText("");
				setImages([]);
				setMenu(null);
				void clearSessionContext(rpc, () => hydrateTabSession(originTabId)).then(cleared => {
					if (cleared) {
						useInputHistoryStore.getState().record(historyText, originCwd, rpc, originDevice);
						if (originStillActive()) dropReferencedPastes(message);
						return;
					}
					restoreDraft(message, previousImages);
				});
				return;
			}
			const previousImages = images;
			// A running turn may stay inside a tool while the host accepts the steer. Show it in chat
			// immediately, just like the prompt that started the run.
			const optimisticMessage = !message.startsWith("/")
				? promptEcho(originMessages.getState(), expandedMessage, payload, isStreaming)
				: undefined;
			if (optimisticMessage) originMessages.getState().appendLiveMessage(optimisticMessage);
			let released = false;
			const releaseSend = () => {
				if (released) return;
				released = true;
				if (originStillActive()) setSending(false);
			};
			// Sending owns the live edge: pull the transcript back to the bottom even
			// when the user had scrolled up through history before pressing Enter.
			(originSession ?? useSessionStore).getState().pinTranscriptToBottom();
			setText("");
			setImages([]);
			setMenu(null);
			setSending(true);
			// Give React a chance to paint the cleared draft before serializing large attachments.
			setTimeout(async () => {
				let cancelPictures: (() => void) | undefined;
				let accepted = false;
				try {
					if (!originStillActive()) {
						if (optimisticMessage) originMessages.getState().removeLiveMessage(optimisticMessage);
						restoreDraft(message, previousImages);
						return;
					}
					if (payload.length && (isStreaming || hostDecides) && optimisticMessage) {
						cancelPictures = queue.getState().expectImages(expandedMessage || IMAGE_ONLY_CHIP, payload);
					}
					const response = optimisticMessage
						? await sendWithReceipt({
								...receipt,
								pending: optimisticMessage,
								lane: "steering",
								request: submit.request,
								recover: async () => {
									releaseSend();
									return receipt.recover?.();
								},
							})
						: await submit.request();
					if (!response.success) throw response;
					accepted = true;
					releaseSend();
					useInputHistoryStore.getState().record(historyText, originCwd, rpc, originDevice);
					if (!originStillActive()) return;
					dropReferencedPastes(message);
					await settleComposerResponse(response, () => hydrateTabSession(originTabId));
				} catch (error) {
					if (!accepted) {
						cancelPictures?.();
						if (optimisticMessage) originMessages.getState().removeLiveMessage(optimisticMessage);
						restoreDraft(message, previousImages);
					}
					toastError({ title: t(accepted ? "input.refreshFailed" : "input.sendFailed"), error });
				} finally {
					releaseSend();
				}
			}, 0);
		},
		[
			text,
			images,
			sending,
			status,
			isStreaming,
			queuedMessageCount,
			commands,
			expandProse,
			routeReady,
			rpc,
			runtimeTabId,
			t,
			setText,
			setImages,
			setSending,
			setMenu,
		],
	);

	// A held Enter goes out when the send it waited for has settled, if the field still holds what was sent: a
	// failed send puts its own text back and an edit changes the draft, and either means the user must press again.
	const latestSend = useRef(send);
	latestSend.current = send;
	useEffect(() => {
		const held = heldSend.current;
		if (sending || !held) return;
		heldSend.current = null;
		if (held.overrideText === undefined && text.trim() !== held.message) return;
		latestSend.current(held.overrideText);
	}, [sending, text]);

	return send;
}
