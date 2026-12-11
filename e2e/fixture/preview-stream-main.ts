/**
 * The Node main of e2e/preview-stream.e2e.ts, run by the Tauri host as its main script: the shell's Preview tab table
 * (`tauri-shell/src/preview/tabs`) and its page stream (`tauri-shell/src/preview/stream.rs`) with a paired viewer's
 * virtual window behind the real WsRouter, driven by a fake WebSocket client, against a local test page. The spec bundles this file with bun, `electron` mapped to the shim
 * (`preview-stream.tsconfig.json`), prints `RESULT <json>` and exits.
 *
 * What it proves, on real offscreen pages: frames arrive as JPEGs of the size the viewer's surface asks for,
 * none before the acknowledgement and at most 12 a second, a still page sends nothing, a tap reaches the page
 * as a trusted click (and keys and text as trusted input), a pinch zooms, a page's `confirm` waits for the
 * viewer's answer. It also measures: fps, bytes a frame, and this process's CPU while streaming and idle.
 */
import { mkdirSync } from "node:fs";
import http from "node:http";
import { setTimeout as sleep } from "node:timers/promises";
import { app, screen } from "electron";
import { servePreviewTabs } from "../../src/main/preview/tabs";
import { previewStreamHost, previewTabsHost } from "../../src/main/shell-host/shell-calls";
import { BlobStore } from "../../src/main/web/blobs";
import type { ClientWindow } from "../../src/main/web/client-window";
import type { WebDevice } from "../../src/main/web/devices-store";
import { type IpcCaller, IpcRegistry } from "../../src/main/web/ipc-registry";
import { WebWindows } from "../../src/main/web/web-client-window";
import type { WsRouter } from "../../src/main/web/ws-router";
import { TestRouterHost } from "../../src/main/web/ws-router-test-rig";
import type { PreviewState, PreviewStreamFrame, PreviewStreamInput, PreviewStreamPoll } from "../../src/shared/preview";
import {
	PREVIEW_COMMAND,
	PREVIEW_PAGE,
	PREVIEW_STATE,
	PREVIEW_STREAM_DIALOG,
	PREVIEW_STREAM_INPUT,
	PREVIEW_STREAM_POLL,
} from "../../src/shared/preview";

/** A viewer's poll before its panel made its page is answered empty after this (the core's `NO_PAGE_RETRY`). */
const NO_PAGE_RETRY_MS = 500;

const userData = process.env.OMP_PREVIEW_E2E_USERDATA;
if (!userData) throw new Error("OMP_PREVIEW_E2E_USERDATA is required");
mkdirSync(userData, { recursive: true });
app.setPath("userData", userData);
// The page under test is on 127.0.0.1; nothing here touches the user's screen (the shim's dock has no `hide`).

/**
 * What the test page posts about the events it saw. Each post is its own request and they may arrive out of order:
 * `n` is the page's own count of the events, so the order is read from `n`, never from arrival.
 */
interface PageLog {
	type: string;
	trusted: boolean;
	n: number;
	[key: string]: unknown;
}

// The textarea is kept clear of the strip right under the text field. After every change typed into a field,
// Electron's autofill agent opens a suggestion popup even with nothing to suggest (electron_autofill_agent.cc); on an
// offscreen page its view proxy first takes the field's own size directly below the field and outlives the empty
// popup by a task, and a tap inside it in that moment goes to the proxy, never to the page
// (OffScreenRenderWidgetHostView::SendMouseEvent). Tapped inside that strip, the textarea missed its tap in 9 of 40
// runs (no `input-event` for it at all); tapped below it, in none of 40.
const PAGE = `<!doctype html><meta name=viewport content="width=device-width">
<style>
body{margin:0;font:16px system-ui;background:#fff}
#btn{position:fixed;left:20px;top:30px;width:160px;height:56px;font-size:18px}
#t{position:fixed;left:20px;top:110px;width:300px;height:44px;font-size:18px}
#area{position:fixed;left:20px;top:230px;width:300px;height:80px;font-size:16px}
#list{margin-top:300px}.row{height:28px;padding:4px 8px;border-bottom:1px solid #ddd}.row:nth-child(3n){background:#eef}
#busy{position:fixed;right:0;top:0;width:120px;height:120px;background:#06c}
</style>
<button id=btn>Tap me</button><input id=t><textarea id=area></textarea><div id=busy></div>
<div id=list></div>
<script>
const q = new URLSearchParams(location.search);
let n = 0;
const send = entry => fetch('/log', { method: 'POST', body: JSON.stringify({ ...entry, n: n++ }) }).catch(() => {});
document.getElementById('list').innerHTML = Array.from({ length: 400 }, (_, i) => '<div class=row>row ' + i + ' the quick brown fox ' + (i * 7919 % 1000) + '</div>').join('');
addEventListener('click', e => send({ type: 'click', trusted: e.isTrusted, x: e.clientX, y: e.clientY, target: e.target.id, active: navigator.userActivation.isActive, vw: innerWidth, vh: innerHeight, dpr: devicePixelRatio }), true);
addEventListener('keydown', e => send({ type: 'keydown', trusted: e.isTrusted, key: e.key, id: e.target.id }), true);
addEventListener('input', e => send({ type: 'input', trusted: e.isTrusted, value: e.target.value, id: e.target.id }), true);
addEventListener('wheel', e => send({ type: 'wheel', trusted: e.isTrusted, dy: e.deltaY, dx: e.deltaX, mode: e.deltaMode, x: e.clientX, y: e.clientY, dpr: devicePixelRatio, vw: innerWidth, vh: innerHeight }), true);
addEventListener('scroll', () => send({ type: 'scroll', trusted: true, y: scrollY }), true);
document.getElementById('btn').addEventListener('click', () => {
  if (q.get('dialog')) { const r = confirm('Delete everything?'); send({ type: 'confirm', trusted: true, result: r }); const p = prompt('Name?', 'dflt'); send({ type: 'prompt', trusted: true, result: p }); alert('done'); send({ type: 'alert-returned', trusted: true }); }
});
if (q.get('busy')) { let y = 0; (function f() { y = (y + 6) % 3000; document.getElementById('list').style.transform = 'translateY(' + (-y) + 'px)'; document.getElementById('busy').style.background = 'hsl(' + (y % 360) + ',80%,50%)'; requestAnimationFrame(f); })(); }
</script>`;

const log: PageLog[] = [];
const server = http.createServer((request, response) => {
	if (request.url?.startsWith("/log")) {
		if (request.method === "POST") {
			let body = "";
			request.on("data", chunk => {
				body += chunk;
			});
			request.on("end", () => {
				try {
					log.push(JSON.parse(body) as PageLog);
				} catch {
					// A malformed post is not an event.
				}
				response.end("ok");
			});
			return;
		}
	}
	response.setHeader("content-type", "text/html");
	response.end(PAGE);
});

/** JPEG size from its start-of-frame marker. */
function jpegSize(bytes: Buffer): { width: number; height: number } {
	let offset = 2;
	while (offset < bytes.length) {
		if (bytes[offset] !== 0xff) throw new Error("Not a JPEG marker");
		const marker = bytes[offset + 1] ?? 0;
		const length = bytes.readUInt16BE(offset + 2);
		if (marker >= 0xc0 && marker <= 0xc3) {
			return { height: bytes.readUInt16BE(offset + 5), width: bytes.readUInt16BE(offset + 7) };
		}
		offset += 2 + length;
	}
	throw new Error(`No frame header in ${bytes.length} bytes: ${bytes.subarray(0, 24).toString("hex")}`);
}

interface Reply {
	ok: boolean;
	v?: unknown;
	e?: { message: string };
}

/**
 * CPU seconds this main process has spent (the page's own Chromium runs in the host's Preview browser, and its frames
 * are paced and encoded in the shell, not here).
 */
function cpuSeconds(): number {
	const { user, system } = process.cpuUsage();
	return (user + system) / 1e6;
}

async function main() {
	await app.whenReady();
	const listening = Promise.withResolvers<void>();
	server.listen(0, "127.0.0.1", () => listening.resolve());
	await listening.promise;
	const address = server.address();
	const port = typeof address === "object" && address ? address.port : 0;
	const origin = `http://127.0.0.1:${port}`;

	const ipc = new IpcRegistry({ handle: () => {}, on: () => {} });
	const streams = previewStreamHost();
	if (!streams) throw new Error("The shell's page streams are missing");

	// The app's core asks the shell's tab table (B3-50, #439) and the shell's stream (B3-48, #436) for the viewer's
	// window; this fixture has no core, so it asks both here, as `crates/core/src/ipc/preview.rs` does.
	const tabs = previewTabsHost();
	if (!tabs) throw new Error("The shell's Preview tabs are missing");
	const viewers = new Map<number, ClientWindow>();
	const owner = (caller: IpcCaller): number => {
		const win = caller.win;
		if (!win || caller.browserWindow) throw new Error("Invalid preview owner");
		viewers.set(win.webContents.id, win);
		return win.webContents.id;
	};
	// Without a core the shell hands a viewer's state to main, which sends it to the viewer's window.
	servePreviewTabs(
		{
			tunnel: () => null,
			viewerState: (win, state) => viewers.get(win)?.webContents.send(PREVIEW_STATE, state),
		},
		tabs,
	);
	const pageTarget = (caller: IpcCaller) =>
		tabs.call<{ page: number } | null>("pageTarget", { owner: owner(caller), purpose: "stream" });
	ipc.handle(PREVIEW_COMMAND, (caller, request: unknown) =>
		tabs.call("command", {
			owner: owner(caller),
			request,
			remote: false,
			tabRemote: false,
			...((request as { action?: string } | null)?.action === "restoreVisuals" ? { views: [] } : {}),
		}),
	);
	ipc.handle(PREVIEW_PAGE, (caller, request: unknown) => tabs.call("page", { owner: owner(caller), request }));
	ipc.handle(PREVIEW_STREAM_POLL, async (caller, raw: unknown) => {
		const target = await pageTarget(caller);
		if (!target) {
			await sleep(NO_PAGE_RETRY_MS);
			return { frame: null, dialogs: [] };
		}
		return streams.poll(target.page, raw);
	});
	ipc.on(PREVIEW_STREAM_INPUT, (caller, raw: unknown) => {
		void pageTarget(caller)
			.then(target => (target ? streams.input(target.page, raw) : null))
			.catch(() => {});
	});
	ipc.handle(PREVIEW_STREAM_DIALOG, async (caller, raw: unknown) => {
		const target = await pageTarget(caller);
		if (!target) throw new Error("No streamed preview page");
		return streams.dialog(target.page, raw);
	});

	const device: WebDevice = {
		deviceId: "phone-1",
		name: "Test phone",
		userAgent: "",
		tailscaleLogin: null,
		secretSha256: "0".repeat(64),
		publicKeyJwk: null,
		grants: ["workspace"],
		uiPrefs: {},
		createdAt: 0,
	};
	let router: WsRouter | null = null;
	const windows = new WebWindows((deviceId, channel, payload) => router?.deliver(deviceId, channel, payload));
	// The core's router without its edge, on real batch and heartbeat timers (`ws-router-test-rig.ts`).
	const routerHost = await TestRouterHost.open(
		{
			registry: ipc,
			devices: { get: () => device },
			windows,
			quota: { reserve: () => ({ ok: true, refund: () => {} }), record: () => {} },
			webChannels: {},
			features: () => ({ push: false, preview: true, upload: false, passkey: false }),
			blobs: new BlobStore(),
			uploads: { take: () => Promise.reject(new Error("this host takes no uploads")) },
			toModelImage: () => Promise.reject(new Error("this host converts no pictures")),
		},
		{ timers: "real", now: Date.now() },
	);
	router = routerHost.router;
	await routerHost.device(device.deviceId, device.grants);

	// The fake client: the frames the router writes, and calls it makes as `inv` / `snd` frames.
	const states: PreviewState[] = [];
	const pending = new Map<number, (reply: Reply) => void>();
	let nextId = 1;
	const connection = await routerHost.attach(device.deviceId);
	if (connection) {
		connection.socket.onFrame = frame => {
			if (frame.t === "res") {
				const reply = pending.get(frame.id);
				pending.delete(frame.id);
				reply?.(frame.ok ? { ok: true, v: frame.v } : { ok: false, e: frame.e });
			} else if (frame.t === "evt" && frame.ch === PREVIEW_STATE) states.push(frame.d as PreviewState);
		};
	}
	if (!connection) throw new Error("The router refused the connection");
	const invoke = (channel: string, ...args: unknown[]) => {
		const id = nextId++;
		const { promise, resolve } = Promise.withResolvers<Reply>();
		pending.set(id, resolve);
		void connection.receive(JSON.stringify({ t: "inv", id, ch: channel, a: args }));
		return promise;
	};
	const send = (channel: string, ...args: unknown[]) =>
		void connection.receive(JSON.stringify({ t: "snd", ch: channel, a: args }));
	const command = async (request: unknown) => {
		const reply = await invoke(PREVIEW_COMMAND, request);
		if (!reply.ok) throw new Error(`preview command failed: ${reply.e?.message}`);
		return reply.v as PreviewState;
	};
	const poll = async (ack: number | null, wait: number): Promise<PreviewStreamPoll> => {
		const reply = await invoke(PREVIEW_STREAM_POLL, { ack, wait });
		if (!reply.ok) throw new Error(`poll failed: ${reply.e?.message}`);
		return reply.v as PreviewStreamPoll;
	};
	const input = (...events: PreviewStreamInput[]) => send(PREVIEW_STREAM_INPUT, events);
	const lastState = () => states.at(-1);
	const waitFor = async (what: string, ready: () => boolean, timeoutMs = 8000) => {
		const started = Date.now();
		while (!ready()) {
			if (Date.now() - started > timeoutMs)
				throw new Error(`Timed out waiting for ${what}; the page's last events: ${JSON.stringify(log.slice(-20))}`);
			await sleep(25);
		}
	};
	const decode = (frame: PreviewStreamFrame) => {
		const bytes = Buffer.from(frame.jpeg, "base64");
		if (bytes.length === 0) throw new Error(`Empty frame: ${JSON.stringify({ ...frame, jpeg: frame.jpeg.length })}`);
		return { bytes: bytes.length, ...jpegSize(bytes) };
	};
	const loaded = async (url: string) => {
		await command({ action: "load", url });
		await waitFor(`${url} to load`, () => lastState()?.url === url && lastState()?.loading === false);
	};

	// Each step's numbers print as they land, so a run the spec kills at its deadline still says where it stopped.
	const result = new Proxy<Record<string, unknown>>(
		{},
		{
			set(target, key, value) {
				console.log(`STEP ${String(key)} ${JSON.stringify(value)}`);
				return Reflect.set(target, key, value);
			},
		},
	);
	const layout = { x: 0, y: 0, width: 390, height: 700 };

	// 1. A phone-sized surface at 3× is encoded at 2×: 780 px wide, whatever the host screen's density.
	await command({ action: "layout", bounds: layout, visible: true, dpr: 3 });
	await loaded(`${origin}/`);
	let seq: number | null = null;
	const first = await poll(null, 5000);
	if (!first.frame) throw new Error("No first frame");
	seq = first.frame.seq;
	const size = decode(first.frame);
	result.firstFrame = {
		...size,
		rect: first.frame.rect,
		tab: first.frame.tab === lastState()?.activeTab,
		hostScale: screen.getPrimaryDisplay().scaleFactor,
	};

	// 2. A tap on the button is a trusted click with user activation.
	log.length = 0;
	input({ t: "tap", x: 100 / 390, y: 58 / 700 });
	await waitFor("the tap on the button", () => log.some(entry => entry.type === "click" && entry.target === "btn"));
	const click = log.find(entry => entry.type === "click" && entry.target === "btn");
	result.click = {
		trusted: click?.trusted,
		target: click?.target,
		active: click?.active,
		x: click?.x,
		y: click?.y,
		page: { vw: click?.vw, vh: click?.vh, dpr: click?.dpr },
	};

	// 3. Keys and committed text reach a focused field as trusted input.
	log.length = 0;
	input({ t: "tap", x: 100 / 390, y: 132 / 700 });
	await waitFor("the tap on the field", () => log.some(entry => entry.type === "click" && entry.target === "t"));
	input({ t: "key", key: "a" }, { t: "key", key: "b" }, { t: "key", key: "Backspace" }, { t: "text", text: "한글" });
	const inField = () => log.filter(entry => entry.id === "t").toSorted((a, b) => a.n - b.n);
	await waitFor(
		"the typed value",
		() =>
			inField().filter(entry => entry.type === "keydown").length >= 3 &&
			inField().some(entry => entry.type === "input" && String(entry.value).includes("한글")),
	);
	const typed = inField().filter(entry => entry.type === "input" || entry.type === "keydown");
	result.typing = {
		value: typed.findLast(entry => entry.type === "input")?.value,
		allTrusted: typed.every(entry => entry.trusted === true),
		keys: typed.filter(entry => entry.type === "keydown").map(entry => entry.key),
	};
	// Enter types a newline in a textarea (the char event after the key).
	log.length = 0;
	input({ t: "tap", x: 100 / 390, y: 270 / 700 });
	await waitFor("the tap on the textarea", () => log.some(entry => entry.type === "click" && entry.target === "area"));
	input({ t: "key", key: "x" }, { t: "key", key: "Enter" }, { t: "key", key: "y" });
	await waitFor(
		"the textarea value",
		() => log.filter(entry => entry.type === "input" && entry.id === "area").length >= 3,
	);
	const areaInputs = log.filter(entry => entry.type === "input" && entry.id === "area").toSorted((a, b) => a.n - b.n);
	result.enter = JSON.stringify(areaInputs.at(-1)?.value);

	// 4. A wheel gesture scrolls the page (trusted), in the DOM's sign.
	log.length = 0;
	input({ t: "wheel", x: 0.5, y: 0.8, dx: 0, dy: 240 });
	await waitFor("the scroll", () => log.some(entry => entry.type === "scroll" && Number(entry.y) > 0));
	// Chromium may hand the page one wheel event of 240 or two of 120 (a busy host splits it); the gesture's
	// delta is their sum, so wait for all of it.
	const wheelDelta = () =>
		log.filter(entry => entry.type === "wheel").reduce((sum, entry) => sum + Number(entry.dy), 0);
	await waitFor("the whole wheel delta", () => wheelDelta() >= 240);
	result.wheel = {
		trusted: log.filter(entry => entry.type === "wheel").every(entry => entry.trusted),
		dy: wheelDelta(),
	};

	// 5. A pinch multiplies the page's zoom and the viewer is told.
	const zoomBefore = lastState()?.zoom;
	input({ t: "pinch", scale: 1.5 });
	await waitFor("the zoom", () => lastState()?.zoom !== zoomBefore);
	result.zoom = { before: zoomBefore, after: lastState()?.zoom };
	input({ t: "pinch", scale: 1 / 1.5 });
	await waitFor("the zoom to come back", () => lastState()?.zoom === zoomBefore);

	// 6. A still page costs nothing: the poll is held and answers empty. The textarea typed into above still has the
	// focus, and on the Tauri host's Chromium the page is focused, so its caret blinks a repaint about every 500 ms
	// (Windows run 44084284161: 7 frames in 3.2 s idle, 779 KB). A tap on the list below the fields takes the focus
	// off it, as a person's tap would, so the page is still.
	log.length = 0;
	input({ t: "tap", x: 200 / 390, y: 650 / 700 });
	await waitFor("the tap off the fields", () => log.some(entry => entry.type === "click"));
	await sleep(400);
	let idleFrames = 0;
	let idleBytes = 0;
	// Drain whatever the interaction painted first.
	for (let rounds = 0; rounds < 6; rounds++) {
		const drained = await poll(seq, 500);
		if (!drained.frame) break;
		seq = drained.frame.seq;
	}
	const idleMeasureStart = Date.now();
	const idleCpuMeasureStart = cpuSeconds();
	while (Date.now() - idleMeasureStart < 3000) {
		const idle = await poll(seq, 1000);
		if (idle.frame) {
			idleFrames += 1;
			idleBytes += decode(idle.frame).bytes;
			seq = idle.frame.seq;
		}
	}
	result.idle = {
		seconds: (Date.now() - idleMeasureStart) / 1000,
		frames: idleFrames,
		bytes: idleBytes,
		cpuCorePercent: ((cpuSeconds() - idleCpuMeasureStart) / ((Date.now() - idleMeasureStart) / 1000)) * 100,
	};

	// 7. A busy page (every pixel changing each frame), acknowledged at once: at most 12 frames a second.
	await loaded(`${origin}/?busy=1`);
	const drain = await poll(null, 3000);
	if (drain.frame) seq = drain.frame.seq;
	const seconds = 6;
	const cpuStart = cpuSeconds();
	const started = Date.now();
	let frames = 0;
	let bytes = 0;
	const stamps: number[] = [];
	const sizes = new Set<string>();
	while (Date.now() - started < seconds * 1000) {
		const reply = await poll(seq, 2000);
		if (!reply.frame) continue;
		seq = reply.frame.seq;
		const decoded = decode(reply.frame);
		sizes.add(`${decoded.width}x${decoded.height}`);
		frames += 1;
		bytes += decoded.bytes;
		stamps.push(Date.now() - started);
	}
	const elapsed = (Date.now() - started) / 1000;
	const perSecond = Array.from(
		{ length: seconds },
		(_, second) => stamps.filter(stamp => stamp >= second * 1000 && stamp < (second + 1) * 1000).length,
	);
	result.busy = {
		seconds: elapsed,
		frames,
		fps: frames / elapsed,
		maxFramesInAnySecond: Math.max(...perSecond),
		bytesPerFrame: Math.round(bytes / Math.max(1, frames)),
		kbitPerSecond: Math.round((bytes * 8) / elapsed / 1000),
		cpuCorePercent: ((cpuSeconds() - cpuStart) / elapsed) * 100,
		sizes: [...sizes],
	};

	// 8. No acknowledgement, no frame: polling with the frame before the last leaves the busy page unsent.
	const heldStart = Date.now();
	const held = await poll((seq ?? 1) - 1, 1200);
	result.ackHold = { frameWithoutAck: held.frame !== null, heldMs: Date.now() - heldStart };
	const released = await poll(seq, 3000);
	result.ackRelease = { frameAfterAck: released.frame !== null };
	if (released.frame) seq = released.frame.seq;

	// 9. A page's confirm, prompt and alert wait for the viewer; the page's script resumes with the answers.
	await loaded(`${origin}/?dialog=1`);
	const settle = await poll(null, 3000);
	if (settle.frame) seq = settle.frame.seq;
	log.length = 0;
	// A tap sent while the freshly loaded page cannot hit-test yet is lost, as on any browser (nightly 39467829687 on a
	// loaded runner: no click, so no dialog). While no dialog came and the page logged no click, tap again; the count
	// goes in the result.
	input({ t: "tap", x: 100 / 390, y: 58 / 700 });
	let dialogTaps = 1;
	let tappedAt = Date.now();
	const dialogs: Array<{ kind: string; message: string; initial: string | null }> = [];
	const answers = [
		{ accept: true, text: undefined },
		{ accept: true, text: "Ada" },
		{ accept: true, text: undefined },
	];
	for (const answer of answers) {
		let opened: PreviewStreamPoll | null = null;
		const waitedFrom = Date.now();
		while (!opened?.dialogs.length) {
			if (Date.now() - waitedFrom > 8000)
				throw new Error(
					`No dialog arrived (answered ${dialogs.length} of ${answers.length}, taps ${dialogTaps}, page log ${JSON.stringify(log.map(entry => `${entry.type}${entry.target ? `:${entry.target}` : ""}`))})`,
				);
			const lost = dialogs.length === 0 && !log.some(entry => entry.type === "click" && entry.target === "btn");
			if (lost && Date.now() - tappedAt > 2500 && dialogTaps < 3) {
				input({ t: "tap", x: 100 / 390, y: 58 / 700 });
				dialogTaps++;
				tappedAt = Date.now();
			}
			opened = await poll(seq, 1500);
			if (opened.frame) seq = opened.frame.seq;
		}
		const dialog = opened.dialogs[0];
		if (!dialog) throw new Error("No dialog");
		dialogs.push({ kind: dialog.kind, message: dialog.message, initial: dialog.initial });
		// While the dialog is open the page is blocked: its script has not logged the result yet.
		if (dialog.kind === "confirm") result.blockedBeforeAnswer = !log.some(entry => entry.type === "confirm");
		await invoke(PREVIEW_STREAM_DIALOG, {
			id: dialog.id,
			accept: answer.accept,
			...(answer.text ? { text: answer.text } : {}),
		});
	}
	await waitFor("the page to resume", () => log.some(entry => entry.type === "alert-returned"));
	result.dialogTaps = dialogTaps;
	result.dialogs = {
		asked: dialogs,
		confirm: log.find(entry => entry.type === "confirm")?.result,
		prompt: log.find(entry => entry.type === "prompt")?.result,
		resumed: true,
	};

	// 10. Closing the preview ends the offscreen windows.
	await command({ action: "dispose" });
	console.log(`RESULT ${JSON.stringify(result)}`);
	server.close();
	app.exit(0);
}

main().catch(error => {
	console.log(`FAILED ${error instanceof Error ? error.stack : String(error)}`);
	app.exit(1);
});
