import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import type { IpcFsReadBinaryResult } from "../../shared/ipc-types";
import { useUiStore } from "../stores/ui";
import { THIS_COMPUTER_TAB } from "./local-files";
import {
	isNotificationChoice,
	isNotificationTone,
	NOTIFICATION_TONES,
	playChime,
	playNotificationSound,
	previewNotificationSound,
} from "./notification-sound";

/** What the fake audio graph was asked to play: each oscillator's frequency and start time. */
const played: { frequency: number; start: number }[] = [];
/** Decoded files played: the bytes' first value (a stand-in for the file) and the gain they played at. */
const files: { first: number; gain: number }[] = [];

class FakeAudioContext {
	currentTime = 10;
	destination = {};
	resume = async () => undefined;
	createGain() {
		const gain = { value: 1, setValueAtTime: () => undefined, exponentialRampToValueAtTime: () => undefined };
		return { gain, connect: (next: unknown) => next };
	}
	async decodeAudioData(data: ArrayBuffer) {
		const first = new Uint8Array(data)[0] ?? 0;
		if (first === 0xff) throw new Error("not audio");
		return { first };
	}
	createBufferSource() {
		const node = { buffer: null as { first: number } | null, gain: 1 };
		return {
			set buffer(value: { first: number }) {
				node.buffer = value;
			},
			connect: (gain: { gain: { value: number } }) => {
				node.gain = gain.gain.value;
				return { connect: () => undefined };
			},
			start: () => files.push({ first: node.buffer?.first ?? -1, gain: node.gain }),
		};
	}
	createOscillator() {
		const note = { frequency: 0, start: 0 };
		return {
			type: "",
			frequency: {
				set value(hz: number) {
					note.frequency = hz;
				},
			},
			connect: (next: unknown) => next,
			start: (at: number) => {
				note.start = at;
				played.push(note);
			},
			stop: () => undefined,
		};
	}
}

beforeAll(() => vi.stubGlobal("AudioContext", FakeAudioContext));
afterAll(() => vi.unstubAllGlobals());
beforeEach(() => {
	played.length = 0;
	files.length = 0;
	tabs.length = 0;
});

/** The tab ids the reads named: every one must be this computer's, never the window's active (maybe remote) tab. */
const tabs: Array<string | undefined> = [];

/** This computer's files as the core's `fs.stat` and `fs.readBinary` answer them; `entries` may change between calls. */
function disk(entries: Record<string, number[]>) {
	const reads: string[] = [];
	vi.stubGlobal("window", {
		omp: {
			fs: {
				stat: async (path: string, tabId?: string) => {
					tabs.push(tabId);
					const bytes = entries[path];
					return bytes
						? { ok: true, isFile: true, isDirectory: false, size: bytes.length, mtimeMs: bytes[0] ?? 0 }
						: { ok: false, error: "File not found", code: "file_not_found" };
				},
				readBinary: async (path: string, _max?: number, tabId?: string): Promise<IpcFsReadBinaryResult> => {
					tabs.push(tabId);
					reads.push(path);
					const bytes = entries[path];
					return bytes
						? { ok: true, data: new Uint8Array(bytes), mime: "audio/wav", size: bytes.length, truncated: false }
						: {
								ok: false,
								data: new Uint8Array(0),
								mime: "",
								size: 0,
								truncated: false,
								error: "File not found",
								code: "file_not_found",
							};
				},
			},
		},
	});
	return reads;
}

describe("notification tones", () => {
	it("plays each tone's own notes in order", () => {
		playChime(50, "tick");
		expect(played.map(note => note.frequency)).toEqual([1760, 1760, 1760]);
		expect(played.map(note => Math.round((note.start - 10.01) * 100) / 100)).toEqual([0, 0.1, 0.2]);
		played.length = 0;
		playChime(50);
		expect(played.map(note => note.frequency)).toEqual([880, 1318.5]);
	});

	it("gives every tone at least one note and stays silent at volume 0", () => {
		for (const tone of NOTIFICATION_TONES) {
			played.length = 0;
			playChime(30, tone);
			expect(played.length, tone).toBeGreaterThan(0);
		}
		played.length = 0;
		playChime(0, "bell");
		expect(played).toEqual([]);
	});

	it("plays the chosen tone for a notification only while the sound is on", () => {
		useUiStore.setState({ notificationSound: false, notificationTone: "pop", notificationVolume: 60 });
		playNotificationSound();
		expect(played).toEqual([]);
		useUiStore.setState({ notificationSound: true });
		playNotificationSound();
		expect(played.map(note => note.frequency)).toEqual([587.3]);
	});

	it("knows its tones", () => {
		expect(isNotificationTone("bell")).toBe(true);
		expect(isNotificationTone("custom.wav")).toBe(false);
		expect(isNotificationTone(3)).toBe(false);
	});
});

describe("the person's own sound file (A02)", () => {
	it("plays the file at the chosen volume, read once, and the chime when it is gone or not audio", async () => {
		const reads = disk({ "/Users/me/ding.wav": [7, 1, 2], "/Users/me/broken.mp3": [0xff] });
		useUiStore.setState({
			notificationSound: true,
			notificationVolume: 40,
			notificationTone: "file",
			notificationSoundFile: "/Users/me/ding.wav",
		});
		await playNotificationSound();
		await playNotificationSound();
		expect(files).toEqual([
			{ first: 7, gain: 0.4 },
			{ first: 7, gain: 0.4 },
		]);
		expect(reads).toEqual(["/Users/me/ding.wav"]);
		expect(played).toEqual([]);
		expect(useUiStore.getState().notificationSoundFileProblem).toBeNull();
		// The chosen file is this computer's, read here even while the window shows a paired computer's tab.
		expect(tabs.length).toBeGreaterThan(0);
		expect(tabs.every(tab => tab === THIS_COMPUTER_TAB)).toBe(true);

		// Deleted since it was chosen: the chime plays and Settings says why.
		useUiStore.setState({ notificationSoundFile: "/Users/me/deleted.wav" });
		await playNotificationSound();
		expect(played.map(note => note.frequency)).toEqual([880, 1318.5]);
		expect(useUiStore.getState().notificationSoundFileProblem).toBe("missing");

		played.length = 0;
		useUiStore.setState({ notificationSoundFile: "/Users/me/broken.mp3" });
		await playNotificationSound();
		expect(played.map(note => note.frequency)).toEqual([880, 1318.5]);
		expect(useUiStore.getState().notificationSoundFileProblem).toBe("unreadable");

		played.length = 0;
		useUiStore.setState({ notificationSoundFile: "/Users/me/notes.txt" });
		await playNotificationSound();
		expect(played.length).toBe(2);
		expect(reads).not.toContain("/Users/me/notes.txt");

		// A name with no dot has no extension, even when the whole name reads like one.
		for (const path of ["wav", "MP3"]) {
			useUiStore.setState({ notificationSoundFile: path });
			await playNotificationSound();
			// Turned away before any read: not looked up on disk, so never "missing".
			expect(useUiStore.getState().notificationSoundFileProblem).toBe("unreadable");
		}
	});

	it("notices a file deleted or replaced after it played, instead of playing the old sound from memory", async () => {
		const entries: Record<string, number[]> = { "/Users/me/ding.wav": [7, 1] };
		const reads = disk(entries);
		useUiStore.setState({
			notificationSound: true,
			notificationVolume: 50,
			notificationTone: "file",
			notificationSoundFile: "/Users/me/ding.wav",
		});
		await playNotificationSound();
		entries["/Users/me/ding.wav"] = [8, 2, 3];
		await playNotificationSound();
		expect(files.map(file => file.first)).toEqual([7, 8]);
		expect(reads).toHaveLength(2);
		delete entries["/Users/me/ding.wav"];
		files.length = 0;
		await playNotificationSound();
		expect(files).toEqual([]);
		expect(played.map(note => note.frequency)).toEqual([880, 1318.5]);
		expect(useUiStore.getState().notificationSoundFileProblem).toBe("missing");
	});

	it("stays silent while the sound is off, but Settings' Play still plays it", async () => {
		disk({ "/Users/me/other.wav": [9] });
		useUiStore.setState({
			notificationSound: false,
			notificationVolume: 80,
			notificationTone: "file",
			notificationSoundFile: "/Users/me/other.wav",
		});
		await playNotificationSound();
		expect(files).toEqual([]);
		await previewNotificationSound(80, "file");
		expect(files).toEqual([{ first: 9, gain: 0.8 }]);
		expect(isNotificationChoice("file")).toBe(true);
		expect(isNotificationChoice("custom.wav")).toBe(false);
	});
});
