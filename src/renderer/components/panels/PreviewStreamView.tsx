import { Copy, Keyboard } from "lucide-react";
import { type PointerEvent, useCallback, useEffect, useRef, useState } from "react";
import type { PreviewStreamDialog, PreviewStreamFrame, PreviewStreamInput } from "../../../shared/preview";
import { useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { GestureRecognizer, TAP_SLOP_PX } from "../../lib/preview-gestures";
import { beforeInputInputs, compositionInputs, keyInputs } from "../../lib/preview-keyboard";
import { toast, toastError } from "../../stores/toast";
import { Banner, Button, IconButton, Input, Sheet, Spinner } from "../common";
import { useLatest } from "./panel-hooks";

const RETRY_MS = 1000;

async function decoded(src: string): Promise<void> {
	if (typeof Image === "undefined") return;
	const img = new Image();
	img.src = src;
	await img.decode().catch(() => {});
}

/**
 * The shown page of a web viewer (phone/tablet): streams paced JPEG frames from the host,
 * forwards touch/mouse/keyboard/IME input, and presents JS dialogs as a bottom sheet.
 */
export function PreviewStreamView({ active, tab }: { active: boolean; tab: string }) {
	const t = useT();
	const ts = (k: string) => t(`panel.preview.stream.${k}`);
	const [shown, setShown] = useState<{ src: string; rect: PreviewStreamFrame["rect"] } | null>(null);
	const [lost, setLost] = useState(false);
	const [dialogs, setDialogs] = useState<PreviewStreamDialog[]>([]);
	const [answer, setAnswer] = useState("");
	const [composing, setComposing] = useState("");
	const [pinch, setPinch] = useState<number | null>(null);
	const image = useRef<HTMLImageElement>(null);
	const field = useRef<HTMLTextAreaElement>(null);
	const surface = useRef<HTMLDivElement>(null);
	const tabRef = useLatest(tab);

	// biome-ignore lint/correctness/useExhaustiveDependencies: `tab` is the trigger, not a value read here.
	useEffect(() => setShown(null), [tab]);

	useEffect(() => {
		if (!active) return;
		let stopped = false;
		void (async () => {
			let ack: number | null = null;
			while (!stopped) {
				try {
					const poll = await window.omp.preview.stream.poll({ ack });
					if (stopped) return;
					setLost(false);
					if (poll.dialogs.length > 0) setDialogs(prev => [...prev, ...poll.dialogs]);
					const { frame } = poll;
					if (!frame) continue;
					if (!tabRef.current || frame.tab === tabRef.current) {
						const src = `data:image/jpeg;base64,${frame.jpeg}`;
						await decoded(src);
						if (stopped) return;
						setShown({ src, rect: frame.rect });
					}
					ack = frame.seq;
				} catch {
					if (stopped) return;
					setLost(true);
					ack = null;
					await new Promise<void>(resolve => setTimeout(resolve, RETRY_MS));
				}
			}
		})();
		return () => {
			stopped = true;
		};
	}, [active, tabRef]);

	const send = useCallback((events: PreviewStreamInput[]) => window.omp.preview.stream.input(events), []);
	const recognizer = useRef<GestureRecognizer | null>(null);
	useEffect(() => {
		const gestures = new GestureRecognizer({
			emit: send,
			size: () => {
				const box = image.current?.getBoundingClientRect();
				return { width: box?.width ?? 0, height: box?.height ?? 0 };
			},
			onPinch: setPinch,
		});
		recognizer.current = gestures;
		return () => {
			gestures.dispose();
			recognizer.current = null;
		};
	}, [send]);

	const local = (e: { clientX: number; clientY: number }) => {
		const box = image.current?.getBoundingClientRect();
		return { x: e.clientX - (box?.left ?? 0), y: e.clientY - (box?.top ?? 0), box };
	};
	const fraction = (e: { clientX: number; clientY: number }) => {
		const { x, y, box } = local(e);
		return { x: box?.width ? x / box.width : 0, y: box?.height ? y / box.height : 0 };
	};
	const mouse = useRef<{ clientX: number; clientY: number; dragging: boolean } | null>(null);
	const lastHover = useRef(0);

	const onPointerDown = (e: PointerEvent<HTMLImageElement>) => {
		e.currentTarget.setPointerCapture?.(e.pointerId);
		if (e.pointerType === "mouse") {
			if (e.button === 0) mouse.current = { clientX: e.clientX, clientY: e.clientY, dragging: false };
			return;
		}
		const { x, y } = local(e);
		recognizer.current?.pointerDown(e.pointerId, x, y);
	};
	const onPointerMove = (e: PointerEvent<HTMLImageElement>) => {
		if (e.pointerType !== "mouse") {
			const { x, y } = local(e);
			return recognizer.current?.pointerMove(e.pointerId, x, y);
		}
		const down = mouse.current;
		if (!down) {
			if (e.timeStamp - lastHover.current < 50) return;
			lastHover.current = e.timeStamp;
			return send([{ t: "hover", ...fraction(e) }]);
		}
		if (!down.dragging && Math.hypot(e.clientX - down.clientX, e.clientY - down.clientY) > TAP_SLOP_PX) {
			down.dragging = true;
			send([{ t: "drag", phase: "start", ...fraction(down) }]);
		}
		if (down.dragging) send([{ t: "drag", phase: "move", ...fraction(e) }]);
	};
	const onPointerUp = (e: PointerEvent<HTMLImageElement>) => {
		if (e.pointerType !== "mouse") return recognizer.current?.pointerUp(e.pointerId);
		const down = mouse.current;
		mouse.current = null;
		if (!down) return;
		send([
			down.dragging
				? { t: "drag", phase: "end", ...fraction(e) }
				: { t: "tap", ...fraction(down), ...(e.detail > 1 ? { count: Math.min(3, e.detail) as 2 | 3 } : {}) },
		]);
	};
	const onPointerCancel = (e: PointerEvent<HTMLImageElement>) => {
		if (e.pointerType === "mouse") mouse.current = null;
		else recognizer.current?.pointerCancel(e.pointerId);
	};

	// biome-ignore lint/correctness/useExhaustiveDependencies: `fraction` only reads refs.
	useEffect(() => {
		const el = surface.current;
		if (!el) return;
		const onWheel = (e: WheelEvent) => {
			if (!image.current) return;
			e.preventDefault();
			send([{ t: "wheel", ...fraction(e), dx: e.deltaX, dy: e.deltaY }]);
		};
		el.addEventListener("wheel", onWheel, { passive: false });
		return () => el.removeEventListener("wheel", onWheel);
	}, [send]);

	useEffect(() => {
		const input = field.current;
		if (!input) return;
		const listeners: Array<[string, EventListener]> = [
			[
				"beforeinput",
				raw => {
					const e = raw as InputEvent;
					const result = beforeInputInputs({
						inputType: e.inputType,
						data: e.data,
						isComposing: e.isComposing,
						pasted: e.dataTransfer?.getData("text/plain") ?? null,
					});
					if (result.prevent) e.preventDefault();
					if (result.inputs.length > 0) send(result.inputs);
				},
			],
			["compositionstart", () => setComposing(" ")],
			["compositionupdate", e => setComposing((e as CompositionEvent).data || " ")],
			[
				"compositionend",
				e => {
					setComposing("");
					const inputs = compositionInputs((e as CompositionEvent).data);
					if (inputs.length > 0) send(inputs);
					input.value = "";
				},
			],
		];
		for (const [type, fn] of listeners) input.addEventListener(type, fn);
		return () => {
			for (const [type, fn] of listeners) input.removeEventListener(type, fn);
		};
	}, [send]);

	const dialog = dialogs[0];
	const settle = (accept: boolean) => {
		if (!dialog) return;
		const text = dialog.kind === "prompt" && accept ? answer : undefined;
		setDialogs(prev => prev.slice(1));
		setAnswer("");
		void window.omp.preview.stream
			.answerDialog(dialog.id, text === undefined ? { accept } : { accept, text })
			.catch(error => toastError({ title: ts("dialog.alert"), error }));
	};
	useEffect(() => setAnswer(dialog?.kind === "prompt" ? (dialog.initial ?? "") : ""), [dialog]);

	const copy = async () => {
		try {
			const text = await window.omp.preview.stream.selectedText();
			if (!text) return toast({ variant: "info", message: ts("copyEmpty") });
			await navigator.clipboard.writeText(text);
			toast({ variant: "success", message: ts("copied") });
		} catch (error) {
			toastError({ title: ts("copyFailed"), error });
		}
	};

	return (
		<div className="absolute inset-0 overflow-hidden bg-(--sc-surface-sidebar)" data-preview-stream ref={surface}>
			{shown ? (
				<img
					alt={ts("frame")}
					className="absolute max-w-none select-none"
					data-preview-stream-frame
					draggable={false}
					onContextMenu={e => e.preventDefault()}
					onPointerCancel={onPointerCancel}
					onPointerDown={onPointerDown}
					onPointerMove={onPointerMove}
					onPointerUp={onPointerUp}
					ref={image}
					src={shown.src}
					style={{
						left: shown.rect.x,
						top: shown.rect.y,
						width: shown.rect.width,
						height: shown.rect.height,
						touchAction: "none",
						transform: pinch === null ? undefined : `scale(${pinch})`,
					}}
				/>
			) : (
				<div className="flex h-full items-center justify-center" data-preview-stream-connecting>
					<Spinner label={ts("connecting")} size="sm" />
				</div>
			)}
			{lost && (
				<Banner className="absolute inset-x-3 top-3" live variant="warning">
					{ts("reconnecting")}
				</Banner>
			)}
			<textarea
				aria-label={ts("keyboard")}
				autoCapitalize="off"
				autoComplete="off"
				autoCorrect="off"
				className="absolute right-0 bottom-0 size-px resize-none overflow-hidden border-0 p-0 opacity-0"
				data-preview-stream-input
				onInput={e => {
					if (!composing) e.currentTarget.value = "";
				}}
				onKeyDown={e => {
					const { key, keyCode, ctrlKey, metaKey, altKey, shiftKey } = e;
					const inputs = keyInputs({
						key,
						keyCode,
						ctrlKey,
						metaKey,
						altKey,
						shiftKey,
						isComposing: e.nativeEvent.isComposing,
					});
					if (!inputs) return;
					e.preventDefault();
					send(inputs);
				}}
				ref={field}
				rows={1}
				spellCheck={false}
				style={{ fontSize: 16 }}
			/>
			{composing.trim() && (
				<div
					className="pointer-events-none absolute inset-x-3 bottom-14 rounded-(--sc-radius-md) border border-(--sc-line-strong) bg-(--sc-surface-popover) px-3 py-2 text-sc-md text-(--sc-text)"
					data-preview-stream-composing
				>
					{composing}
				</div>
			)}
			<div className="absolute right-2 bottom-2 flex gap-1 rounded-(--sc-radius-md) bg-(--sc-surface-popover) p-0.5 shadow-sm">
				<IconButton
					data-preview-stream-copy
					icon={<Copy />}
					label={ts("copy")}
					onClick={() => void copy()}
					size="md"
				/>
				<IconButton
					data-preview-stream-keyboard
					icon={<Keyboard />}
					label={ts("keyboardShow")}
					onClick={() => field.current?.focus()}
					size="md"
				/>
			</div>
			<Sheet
				footer={
					<>
						{dialog?.kind !== "alert" && (
							<Button data-preview-dialog-cancel onClick={() => settle(false)} variant="ghost">
								{ts("dialog.cancel")}
							</Button>
						)}
						<Button data-preview-dialog-ok onClick={() => settle(true)} variant="primary">
							{ts("dialog.ok")}
						</Button>
					</>
				}
				onClose={() => settle(dialog?.kind === "alert")}
				open={Boolean(dialog)}
				placement="bottom"
				title={ts(`dialog.${dialog?.kind ?? "alert"}`)}
			>
				<div className="space-y-3" data-preview-dialog={dialog?.kind}>
					<p className="text-sc-md break-words whitespace-pre-wrap text-(--sc-text)">{dialog?.message}</p>
					{dialog?.kind === "prompt" && (
						<Input
							aria-label={ts("dialog.input")}
							data-preview-dialog-input
							onChange={e => setAnswer(e.target.value)}
							onKeyDown={e => {
								if (!isImeKeyEvent(e) && e.key === "Enter") settle(true);
							}}
							style={{ fontSize: 16 }}
							value={answer}
						/>
					)}
				</div>
			</Sheet>
		</div>
	);
}
