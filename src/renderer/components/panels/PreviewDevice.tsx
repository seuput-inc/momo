/**
 * A running iOS Simulator's or Android device's screen in the Preview (Orca's emulator pane, `emulator-pane/**`): a
 * stream from the core while the panel shows (`preview-device-stream.ts`: scrcpy's video for Android where scrcpy is
 * installed, else a picture after each one shown), turned the way the device is. On Android a click is a tap at that
 * device pixel and Back, Home and Recents are its keys; a Simulator takes touches only through its own window, so it is
 * shown and typed into (the text field below it: text, Return, Backspace and the arrows), not tapped. Nothing is
 * booted here: the agent does that with the `momo-mobile-emulator` skill.
 */
import { ArrowLeft, Circle, SendHorizontal, Square, X } from "lucide-react";
import { type KeyboardEvent, type MouseEvent, useEffect, useId, useState } from "react";
import type { PreviewDevice, PreviewDeviceKey } from "../../../shared/preview";
import { useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { ErrorDetail, IconButton, Input } from "../common";
import { devicePoint, useDeviceStream } from "./preview-device-stream";

/** This computer's running devices, read once when `active`; empty until they answer or when none runs. */
export function useRunningDevices(active: boolean): PreviewDevice[] {
	const [devices, setDevices] = useState<PreviewDevice[]>([]);
	useEffect(() => {
		if (!active) return;
		let live = true;
		window.omp.preview.device({ action: "list" }).then(
			listed => live && setDevices(listed),
			() => undefined,
		);
		return () => {
			live = false;
		};
	}, [active]);
	return devices;
}

/** Keys the text field sends on its own while it is empty. */
const EMPTY_FIELD_KEYS: Record<string, PreviewDeviceKey> = {
	Enter: "enter",
	Backspace: "backspace",
	Delete: "delete",
	Tab: "tab",
	ArrowLeft: "left",
	ArrowRight: "right",
	ArrowUp: "up",
	ArrowDown: "down",
};

function SimulatorKeyboard({ device, onError }: { device: PreviewDevice; onError: (error: unknown) => void }) {
	const t = useT();
	const [text, setText] = useState("");
	const [sending, setSending] = useState(false);
	const send = (request: { text: string } | { key: PreviewDeviceKey }) => {
		setSending(true);
		const sent =
			"text" in request
				? window.omp.preview.device({ action: "text", platform: "ios", id: device.id, text: request.text })
				: window.omp.preview.device({ action: "key", platform: "ios", id: device.id, key: request.key });
		sent.then(
			() => {
				if ("text" in request) setText(current => (current === request.text ? "" : current));
				onError(null);
				setSending(false);
			},
			(failure: unknown) => {
				onError(failure);
				setSending(false);
			},
		);
	};
	const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
		if (isImeKeyEvent(event) || sending) return;
		if (event.key === "Enter" && text) {
			event.preventDefault();
			send({ text });
			return;
		}
		const key = text ? undefined : EMPTY_FIELD_KEYS[event.key];
		if (key) {
			event.preventDefault();
			send({ key });
		}
	};
	return (
		<div className="flex w-full max-w-md items-center gap-1">
			<Input
				aria-label={t("panel.preview.device.text", { name: device.name })}
				className="min-w-0 flex-1"
				controlSize="sm"
				onChange={event => setText(event.target.value)}
				onKeyDown={onKeyDown}
				placeholder={t("panel.preview.device.text", { name: device.name })}
				value={text}
			/>
			<IconButton
				disabled={!text || sending}
				icon={<SendHorizontal />}
				label={t("panel.preview.device.send")}
				onClick={() => send({ text })}
				size="sm"
			/>
		</div>
	);
}

export function PreviewDeviceScreen({
	device,
	active,
	onClose,
}: {
	device: PreviewDevice;
	/** The panel shows: the screen streams only then. */
	active: boolean;
	onClose: () => void;
}) {
	const t = useT();
	const view = `preview-${useId().replace(/[^A-Za-z0-9_-]/g, "")}`;
	const screen = useDeviceStream(device, active, view);
	const [inputError, setInputError] = useState<unknown>(null);
	const android = device.platform === "android";
	const press = (key: PreviewDeviceKey) =>
		void window.omp.preview
			.device({ action: "key", id: device.id, key })
			.catch((failure: unknown) => setInputError(failure));
	const video = screen.mode === "video";
	const size = video ? screen.videoSize : screen.picture;
	const tap = (event: MouseEvent<HTMLElement>) => {
		const box = event.currentTarget.getBoundingClientRect();
		if (!box.width || !box.height || !size) return;
		const at = { x: (event.clientX - box.left) / box.width, y: (event.clientY - box.top) / box.height };
		const { x, y } = devicePoint(at, size, video ? screen.display : null);
		void window.omp.preview
			.device({ action: "tap", id: device.id, x, y })
			.catch((failure: unknown) => setInputError(failure));
	};
	const orientation = size ? (size.width > size.height ? "landscape" : "portrait") : undefined;
	const shown = `max-h-full max-w-full rounded-(--sc-radius-md) border border-(--sc-line-strong) ${android ? "cursor-pointer" : ""}`;
	const error = inputError ?? screen.error;
	return (
		<div className="flex h-full min-h-0 flex-col" data-preview-device={device.platform}>
			<div className="flex min-w-0 items-center gap-1 border-b border-(--sc-line) px-3 py-1">
				<span className="min-w-0 flex-1 truncate text-sc-xs font-medium text-(--sc-text)">{device.name}</span>
				{android && (
					<>
						<IconButton
							icon={<ArrowLeft />}
							label={t("panel.preview.device.back")}
							onClick={() => press("back")}
							size="sm"
						/>
						<IconButton
							icon={<Circle />}
							label={t("panel.preview.device.home")}
							onClick={() => press("home")}
							size="sm"
						/>
						<IconButton
							icon={<Square />}
							label={t("panel.preview.device.apps")}
							onClick={() => press("apps")}
							size="sm"
						/>
					</>
				)}
				<IconButton icon={<X />} label={t("panel.preview.device.close")} onClick={onClose} size="sm" />
			</div>
			<div
				className="flex min-h-0 flex-1 flex-col items-center justify-center gap-2 overflow-auto p-3"
				data-orientation={orientation}
			>
				<canvas
					aria-label={t("panel.preview.device.screen", { name: device.name })}
					className={`${shown} h-auto w-auto ${video && screen.videoSize ? "" : "hidden"}`}
					onClick={android ? tap : undefined}
					ref={screen.canvas}
				/>
				{!video && screen.picture && (
					<img
						alt={t("panel.preview.device.screen", { name: device.name })}
						className={`${shown} object-contain`}
						onClick={android ? tap : undefined}
						src={`data:image/png;base64,${screen.picture.png}`}
					/>
				)}
				{android && screen.fallback === "scrcpy_missing" && (
					<p className="text-sc-xs text-(--sc-text-muted)">{t("panel.preview.device.pictures")}</p>
				)}
				{!android && (
					<>
						<SimulatorKeyboard device={device} onError={setInputError} />
						<p className="text-sc-xs text-(--sc-text-muted)">{t("panel.preview.device.iosHint")}</p>
					</>
				)}
				{error !== null && <ErrorDetail className="break-words" error={error} />}
			</div>
		</div>
	);
}
