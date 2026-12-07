/**
 * A running iOS Simulator's or Android device's screen in the Preview: streams from the core
 * (`preview-device-stream.ts`), handles Android taps/nav keys and iOS keyboard input.
 */
import { ArrowLeft, Circle, SendHorizontal, Square, X } from "lucide-react";
import { type KeyboardEvent, type MouseEvent, useEffect, useId, useState } from "react";
import type { PreviewDevice, PreviewDeviceKey } from "../../../shared/preview";
import { useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { ErrorDetail, IconButton, Input } from "../common";
import { devicePoint, useDeviceStream } from "./preview-device-stream";

/** This computer's running devices, read once when `active`. */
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

const ANDROID_NAV_BUTTONS = [
	["back", ArrowLeft],
	["home", Circle],
	["apps", Square],
] as const;

function SimulatorKeyboard({ device, onError }: { device: PreviewDevice; onError: (error: unknown) => void }) {
	const t = useT();
	const [text, setText] = useState("");
	const [sending, setSending] = useState(false);

	const send = async (request: { text: string } | { key: PreviewDeviceKey }) => {
		setSending(true);
		try {
			await window.omp.preview.device(
				"text" in request
					? { action: "text", platform: "ios", id: device.id, text: request.text }
					: { action: "key", platform: "ios", id: device.id, key: request.key },
			);
			if ("text" in request) setText(cur => (cur === request.text ? "" : cur));
			onError(null);
		} catch (failure) {
			onError(failure);
		} finally {
			setSending(false);
		}
	};

	const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
		if (isImeKeyEvent(event) || sending) return;
		if (event.key === "Enter" && text) {
			event.preventDefault();
			void send({ text });
			return;
		}
		const key = text ? undefined : EMPTY_FIELD_KEYS[event.key];
		if (key) {
			event.preventDefault();
			void send({ key });
		}
	};

	const label = t("panel.preview.device.text", { name: device.name });
	return (
		<div className="flex w-full max-w-md items-center gap-1">
			<Input
				aria-label={label}
				className="min-w-0 flex-1"
				controlSize="sm"
				onChange={event => setText(event.target.value)}
				onKeyDown={onKeyDown}
				placeholder={label}
				value={text}
			/>
			<IconButton
				disabled={!text || sending}
				icon={<SendHorizontal />}
				label={t("panel.preview.device.send")}
				onClick={() => void send({ text })}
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
	active: boolean;
	onClose: () => void;
}) {
	const t = useT();
	const view = `preview-${useId().replace(/[^A-Za-z0-9_-]/g, "")}`;
	const screen = useDeviceStream(device, active, view);
	const [inputError, setInputError] = useState<unknown>(null);
	const android = device.platform === "android";
	const press = (key: PreviewDeviceKey) =>
		void window.omp.preview.device({ action: "key", id: device.id, key }).catch(setInputError);
	const video = screen.mode === "video";
	const size = video ? screen.videoSize : screen.picture;
	const tap = (event: MouseEvent<HTMLElement>) => {
		const box = event.currentTarget.getBoundingClientRect();
		if (!box.width || !box.height || !size) return;
		const at = { x: (event.clientX - box.left) / box.width, y: (event.clientY - box.top) / box.height };
		const { x, y } = devicePoint(at, size, video ? screen.display : null);
		void window.omp.preview.device({ action: "tap", id: device.id, x, y }).catch(setInputError);
	};
	const orientation = size ? (size.width > size.height ? "landscape" : "portrait") : undefined;
	const shown = `max-h-full max-w-full rounded-(--sc-radius-md) border border-(--sc-line-strong) ${android ? "cursor-pointer" : ""}`;
	const screenClick = android ? tap : undefined;
	const screenLabel = t("panel.preview.device.screen", { name: device.name });
	const error = inputError ?? screen.error;

	return (
		<div className="flex h-full min-h-0 flex-col" data-preview-device={device.platform}>
			<div className="flex min-w-0 items-center gap-1 border-b border-(--sc-line) px-3 py-1">
				<span className="min-w-0 flex-1 truncate text-sc-xs font-medium text-(--sc-text)">{device.name}</span>
				{android &&
					ANDROID_NAV_BUTTONS.map(([key, Icon]) => (
						<IconButton
							icon={<Icon />}
							key={key}
							label={t(`panel.preview.device.${key}`)}
							onClick={() => press(key)}
							size="sm"
						/>
					))}
				<IconButton icon={<X />} label={t("panel.preview.device.close")} onClick={onClose} size="sm" />
			</div>
			<div
				className="flex min-h-0 flex-1 flex-col items-center justify-center gap-2 overflow-auto p-3"
				data-orientation={orientation}
			>
				<canvas
					aria-label={screenLabel}
					className={`${shown} h-auto w-auto ${video && screen.videoSize ? "" : "hidden"}`}
					onClick={screenClick}
					ref={screen.canvas}
				/>
				{!video && screen.picture && (
					<img
						alt={screenLabel}
						className={`${shown} object-contain`}
						onClick={screenClick}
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
