/**
 * The notification sounds: a few short sine tones synthesized with Web Audio, so the app ships no sound file, or the
 * person's own sound file (A02, Orca's custom notification sound, MIT): `notificationTone` "file" plays
 * `notificationSoundFile`, read on this computer (`THIS_COMPUTER_TAB`, whatever tab the window shows) through the
 * core's `fs.readBinary` (an audio file of at most `MAX_SOUND_FILE_BYTES`) and decoded again only when its size or time
 * changed (one `fs.stat` per sound). A file that is gone or unreadable plays the chime instead and
 * says so in Settings (`notificationSoundFileProblem`). One sound plays with each desktop notification when Settings ›
 * General › Notification sound is on, except while the OS's Focus holds banners back (main answers `quiet`, A01); the
 * row's "Play" button and the volume slider call `previewNotificationSound`, which always plays.
 */

import { useUiStore } from "../stores/ui";
import { THIS_COMPUTER_TAB } from "./local-files";

export const NOTIFICATION_TONES = ["chime", "pop", "bell", "tick"] as const;
export type NotificationTone = (typeof NOTIFICATION_TONES)[number];

export function isNotificationTone(value: unknown): value is NotificationTone {
	return NOTIFICATION_TONES.includes(value as NotificationTone);
}

/** What `notificationTone` holds: a built-in tone, or "file" for the person's own sound file. */
export type NotificationChoice = NotificationTone | "file";

export function isNotificationChoice(value: unknown): value is NotificationChoice {
	return value === "file" || isNotificationTone(value);
}

/** Audio files a sound file may be, by extension (the picker's filter and the check before a read). */
export const SOUND_FILE_EXTENSIONS = ["wav", "mp3", "m4a", "aac", "ogg", "oga", "flac", "aif", "aiff", "caf"] as const;
/** The most a sound file may hold (Orca's limit). */
export const MAX_SOUND_FILE_BYTES = 10 * 1024 * 1024;

/** Why the sound file did not play (the chime played instead). */
export type SoundFileProblem = "missing" | "unreadable";

/** Each note: frequency (Hz), start offset and length (seconds). */
interface Note {
	frequency: number;
	at: number;
	length: number;
}

const TONES: Record<NotificationTone, readonly Note[]> = {
	chime: [
		{ frequency: 880, at: 0, length: 0.22 },
		{ frequency: 1318.5, at: 0.12, length: 0.32 },
	],
	pop: [{ frequency: 587.3, at: 0, length: 0.12 }],
	bell: [
		{ frequency: 1046.5, at: 0, length: 0.5 },
		{ frequency: 784, at: 0.28, length: 0.6 },
	],
	tick: [
		{ frequency: 1760, at: 0, length: 0.05 },
		{ frequency: 1760, at: 0.1, length: 0.05 },
		{ frequency: 1760, at: 0.2, length: 0.05 },
	],
};

let context: AudioContext | null = null;

function audioContext(): AudioContext {
	context ??= new AudioContext();
	void context.resume().catch(() => {});
	return context;
}

/** Plays `tone` at `volume` (0–100); silent where Web Audio is missing. */
export function playChime(volume: number, tone: NotificationTone = "chime"): void {
	if (typeof AudioContext === "undefined" || volume <= 0) return;
	const audio = audioContext();
	const peak = (Math.min(volume, 100) / 100) * 0.4;
	const start = audio.currentTime + 0.01;
	for (const note of TONES[tone]) {
		const oscillator = audio.createOscillator();
		const gain = audio.createGain();
		oscillator.type = "sine";
		oscillator.frequency.value = note.frequency;
		gain.gain.setValueAtTime(0.0001, start + note.at);
		gain.gain.exponentialRampToValueAtTime(peak, start + note.at + 0.015);
		gain.gain.exponentialRampToValueAtTime(0.0001, start + note.at + note.length);
		oscillator.connect(gain).connect(audio.destination);
		oscillator.start(start + note.at);
		oscillator.stop(start + note.at + note.length + 0.02);
	}
}

/** The last sound file decoded, kept so each notification does not read and decode it again while it is unchanged. */
let decoded: { path: string; mtimeMs: number; size: number; buffer: AudioBuffer } | null = null;

/** Plays the sound file at `path` at `volume`; what kept it from playing, or null when it played. */
export async function playSoundFile(path: string, volume: number): Promise<SoundFileProblem | null> {
	if (typeof AudioContext === "undefined" || volume <= 0) return null;
	const dot = path.lastIndexOf(".");
	const extension =
		dot > Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\")) ? path.slice(dot + 1).toLowerCase() : "";
	if (!(SOUND_FILE_EXTENSIONS as readonly string[]).includes(extension)) return "unreadable";
	const audio = audioContext();
	// A file deleted or replaced since it last played is noticed: the memory copy plays only while the file is the same.
	const stat = await window.omp.fs.stat(path, THIS_COMPUTER_TAB).catch(() => null);
	if (!stat?.ok) return stat?.code === "file_not_found" ? "missing" : "unreadable";
	const same = decoded?.path === path && decoded.mtimeMs === stat.mtimeMs && decoded.size === stat.size;
	let buffer = same && decoded ? decoded.buffer : null;
	if (!buffer) {
		decoded = null;
		const read = await window.omp.fs.readBinary(path, MAX_SOUND_FILE_BYTES, THIS_COMPUTER_TAB).catch(() => null);
		if (!read?.ok) return read?.code === "file_not_found" ? "missing" : "unreadable";
		if (read.truncated || read.size > MAX_SOUND_FILE_BYTES) return "unreadable";
		try {
			buffer = await audio.decodeAudioData(read.data.slice().buffer as ArrayBuffer);
		} catch {
			return "unreadable";
		}
		decoded = { path, mtimeMs: stat.mtimeMs, size: stat.size, buffer };
	}
	const source = audio.createBufferSource();
	const gain = audio.createGain();
	source.buffer = buffer;
	gain.gain.value = Math.min(volume, 100) / 100;
	source.connect(gain).connect(audio.destination);
	source.start();
	return null;
}

/** Plays the chosen sound: the person's file when chosen (the chime when it cannot), else the built-in tone. */
async function playChoice(volume: number, choice: NotificationChoice, file: string | null): Promise<void> {
	if (choice !== "file" || !file) {
		playChime(volume, choice === "file" ? "chime" : choice);
		return;
	}
	const problem = await playSoundFile(file, volume);
	useUiStore.setState({ notificationSoundFileProblem: problem });
	if (problem) playChime(volume, "chime");
}

/** The sound for a shown notification, when the user turned it on (main already left out a Focus-quiet one). */
export async function playNotificationSound(): Promise<void> {
	const { notificationSound, notificationVolume, notificationTone, notificationSoundFile } = useUiStore.getState();
	if (notificationSound) await playChoice(notificationVolume, notificationTone, notificationSoundFile);
}

/** Settings' Play button and volume slider: the chosen sound now, whatever the OS's Focus says. */
export function previewNotificationSound(
	volume: number,
	choice: NotificationChoice,
	file: string | null = useUiStore.getState().notificationSoundFile,
): Promise<void> {
	return playChoice(volume, choice, file);
}
