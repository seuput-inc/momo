/**
 * Drive the paired page's own Preview API with the panel closed so the fixture alone acknowledges frames.
 * The shell paints and encodes the offscreen pages. The app's WebSocket carries the gestures, state and JPEGs.
 */
import { once } from "node:events";
import http from "node:http";
import { setTimeout as sleep } from "node:timers/promises";
import type { Page } from "@playwright/test";
import type {
	PreviewRequest,
	PreviewState,
	PreviewStreamFrame,
	PreviewStreamInput,
	PreviewStreamPoll,
} from "../../src/shared/preview";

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

function testPage(log: PageLog[]) {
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
	return server;
}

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

/** CPU consumed by the Playwright worker (including its proxy and JPEG reader) while the phone polls. */
function workerCpuSeconds(): number {
	const { user, system } = process.cpuUsage();
	return (user + system) / 1e6;
}

export async function measurePreviewStream(phone: Page, hostScale: number) {
	const log: PageLog[] = [];
	const server = testPage(log);
	try {
		server.listen(0, "127.0.0.1");
		await once(server, "listening");
		const address = server.address();
		if (!address || typeof address === "string") throw new Error("Preview test page has no port");
		return await measure(phone, hostScale, log, `http://127.0.0.1:${address.port}`);
	} finally {
		server.closeAllConnections();
		server.close();
	}
}

function step<T>(name: string, value: T): T {
	// Preserve progress in the log when a step times out.
	console.log(`STEP ${name} ${JSON.stringify(value)}`);
	return value;
}

async function measure(phone: Page, hostScale: number, log: PageLog[], origin: string) {
	const command = (request: PreviewRequest) => phone.evaluate(request => window.omp.preview.command(request), request);
	const poll = (ack: number | null, wait: number) =>
		phone.evaluate(request => window.omp.preview.stream.poll(request), { ack, wait });
	const input = (...events: PreviewStreamInput[]) =>
		phone.evaluate(events => window.omp.preview.stream.input(events), events);
	const state = await phone.evaluateHandle(() => {
		let latest: PreviewState | undefined;
		const unsubscribe = window.omp.preview.onState(value => {
			latest = value;
		});
		return { read: () => latest, unsubscribe };
	});
	const lastState = () => state.evaluate(s => s.read());
	const waitFor = async (what: string, ready: () => boolean | Promise<boolean>, timeoutMs = 8000) => {
		const started = Date.now();
		while (!(await ready())) {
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
		await waitFor(`${url} to load`, async () => {
			const current = await lastState();
			return current?.url === url && current.loading === false;
		});
	};

	const layout = { x: 0, y: 0, width: 390, height: 700 };

	// 1. A phone-sized surface at 3× is encoded at 2×: 780 px wide, whatever the host screen's density.
	await command({ action: "layout", bounds: layout, visible: true, dpr: 3 });
	await loaded(`${origin}/`);
	let seq: number | null = null;
	const first = await poll(null, 5000);
	if (!first.frame) throw new Error("No first frame");
	seq = first.frame.seq;
	const size = decode(first.frame);
	const firstFrame = step("firstFrame", {
		...size,
		rect: first.frame.rect,
		tab: first.frame.tab === (await lastState())?.activeTab,
		hostScale,
	});

	// 2. A tap on the button is a trusted click with user activation.
	log.length = 0;
	await input({ t: "tap", x: 100 / 390, y: 58 / 700 });
	await waitFor("the tap on the button", () => log.some(entry => entry.type === "click" && entry.target === "btn"));
	const tap = log.find(entry => entry.type === "click" && entry.target === "btn");
	const click = step("click", {
		trusted: tap?.trusted,
		target: tap?.target,
		active: tap?.active,
		x: Number(tap?.x),
		y: Number(tap?.y),
		page: { vw: tap?.vw, vh: tap?.vh, dpr: tap?.dpr },
	});

	// 3. Keys and committed text reach a focused field as trusted input.
	log.length = 0;
	await input({ t: "tap", x: 100 / 390, y: 132 / 700 });
	await waitFor("the tap on the field", () => log.some(entry => entry.type === "click" && entry.target === "t"));
	await input(
		{ t: "key", key: "a" },
		{ t: "key", key: "b" },
		{ t: "key", key: "Backspace" },
		{ t: "text", text: "한글" },
	);
	const inField = () => log.filter(entry => entry.id === "t").toSorted((a, b) => a.n - b.n);
	await waitFor(
		"the typed value",
		() =>
			inField().filter(entry => entry.type === "keydown").length >= 3 &&
			inField().some(entry => entry.type === "input" && String(entry.value).includes("한글")),
	);
	const typed = inField().filter(entry => entry.type === "input" || entry.type === "keydown");
	const typing = step("typing", {
		value: typed.findLast(entry => entry.type === "input")?.value,
		allTrusted: typed.every(entry => entry.trusted === true),
		keys: typed.filter(entry => entry.type === "keydown").map(entry => entry.key),
	});
	// Enter types a newline in a textarea (the char event after the key).
	log.length = 0;
	await input({ t: "tap", x: 100 / 390, y: 270 / 700 });
	await waitFor("the tap on the textarea", () => log.some(entry => entry.type === "click" && entry.target === "area"));
	await input({ t: "key", key: "x" }, { t: "key", key: "Enter" }, { t: "key", key: "y" });
	await waitFor(
		"the textarea value",
		() => log.filter(entry => entry.type === "input" && entry.id === "area").length >= 3,
	);
	const areaInputs = log.filter(entry => entry.type === "input" && entry.id === "area").toSorted((a, b) => a.n - b.n);
	const enter = step("enter", JSON.stringify(areaInputs.at(-1)?.value));

	// 4. A wheel gesture scrolls the page (trusted), in the DOM's sign.
	log.length = 0;
	await input({ t: "wheel", x: 0.5, y: 0.8, dx: 0, dy: 240 });
	await waitFor("the scroll", () => log.some(entry => entry.type === "scroll" && Number(entry.y) > 0));
	// Chromium may hand the page one wheel event of 240 or two of 120 (a busy host splits it); the gesture's
	// delta is their sum, so wait for all of it.
	const wheelDelta = () =>
		log.filter(entry => entry.type === "wheel").reduce((sum, entry) => sum + Number(entry.dy), 0);
	await waitFor("the whole wheel delta", () => wheelDelta() >= 240);
	const wheel = step("wheel", {
		trusted: log.filter(entry => entry.type === "wheel").every(entry => entry.trusted),
		dy: wheelDelta(),
	});

	// 5. A pinch multiplies the page's zoom and the viewer is told.
	const zoomBefore = (await lastState())?.zoom;
	await input({ t: "pinch", scale: 1.5 });
	await waitFor("the zoom", async () => (await lastState())?.zoom !== zoomBefore);
	const zoom = step("zoom", { before: zoomBefore, after: (await lastState())?.zoom });
	await input({ t: "pinch", scale: 1 / 1.5 });
	await waitFor("the zoom to come back", async () => (await lastState())?.zoom === zoomBefore);

	// 6. A still page costs nothing: the poll is held and answers empty. The textarea typed into above still has the
	// focus, and on the Tauri host's Chromium the page is focused, so its caret blinks a repaint about every 500 ms
	// (Windows run 44084284161: 7 frames in 3.2 s idle, 779 KB). A tap on the list below the fields takes the focus
	// off it, as a person's tap would, so the page is still.
	log.length = 0;
	await input({ t: "tap", x: 200 / 390, y: 650 / 700 });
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
	const idleCpuMeasureStart = workerCpuSeconds();
	while (Date.now() - idleMeasureStart < 3000) {
		const idle = await poll(seq, 1000);
		if (idle.frame) {
			idleFrames += 1;
			idleBytes += decode(idle.frame).bytes;
			seq = idle.frame.seq;
		}
	}
	const idle = step("idle", {
		seconds: (Date.now() - idleMeasureStart) / 1000,
		frames: idleFrames,
		bytes: idleBytes,
		workerCpuCorePercent:
			((workerCpuSeconds() - idleCpuMeasureStart) / ((Date.now() - idleMeasureStart) / 1000)) * 100,
	});

	// 7. A busy page (every pixel changing each frame), acknowledged at once: at most 12 frames a second.
	await loaded(`${origin}/?busy=1`);
	const drain = await poll(null, 3000);
	if (drain.frame) seq = drain.frame.seq;
	const seconds = 6;
	const cpuStart = workerCpuSeconds();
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
	const busy = step("busy", {
		seconds: elapsed,
		frames,
		fps: frames / elapsed,
		maxFramesInAnySecond: Math.max(...perSecond),
		bytesPerFrame: Math.round(bytes / Math.max(1, frames)),
		kbitPerSecond: Math.round((bytes * 8) / elapsed / 1000),
		workerCpuCorePercent: ((workerCpuSeconds() - cpuStart) / elapsed) * 100,
		sizes: [...sizes],
	});

	// 8. No acknowledgement, no frame: polling with the frame before the last leaves the busy page unsent.
	const heldStart = Date.now();
	const held = await poll((seq ?? 1) - 1, 1200);
	const ackHold = step("ackHold", { frameWithoutAck: held.frame !== null, heldMs: Date.now() - heldStart });
	const released = await poll(seq, 3000);
	const ackRelease = step("ackRelease", { frameAfterAck: released.frame !== null });
	if (released.frame) seq = released.frame.seq;

	// 9. A page's confirm, prompt and alert wait for the viewer; the page's script resumes with the answers.
	await loaded(`${origin}/?dialog=1`);
	const settle = await poll(null, 3000);
	if (settle.frame) seq = settle.frame.seq;
	log.length = 0;
	// A tap sent while the freshly loaded page cannot hit-test yet is lost, as on any browser (nightly 39467829687 on a
	// loaded runner: no click, so no dialog). While no dialog came and the page logged no click, tap again; the count
	// goes in the result.
	await input({ t: "tap", x: 100 / 390, y: 58 / 700 });
	let dialogTaps = 1;
	let tappedAt = Date.now();
	let blockedBeforeAnswer = false;
	const asks: Array<{ kind: string; message: string; initial: string | null }> = [];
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
					`No dialog arrived (answered ${asks.length} of ${answers.length}, taps ${dialogTaps}, page log ${JSON.stringify(log.map(entry => `${entry.type}${entry.target ? `:${entry.target}` : ""}`))})`,
				);
			const lost = asks.length === 0 && !log.some(entry => entry.type === "click" && entry.target === "btn");
			if (lost && Date.now() - tappedAt > 2500 && dialogTaps < 3) {
				await input({ t: "tap", x: 100 / 390, y: 58 / 700 });
				dialogTaps++;
				tappedAt = Date.now();
			}
			opened = await poll(seq, 1500);
			if (opened.frame) seq = opened.frame.seq;
		}
		const dialog = opened.dialogs[0];
		if (!dialog) throw new Error("No dialog");
		asks.push({ kind: dialog.kind, message: dialog.message, initial: dialog.initial });
		// While the dialog is open the page is blocked: its script has not logged the result yet.
		if (dialog.kind === "confirm") blockedBeforeAnswer = !log.some(entry => entry.type === "confirm");
		await phone.evaluate(({ id, answer }) => window.omp.preview.stream.answerDialog(id, answer), {
			id: dialog.id,
			answer,
		});
	}
	await waitFor("the page to resume", () => log.some(entry => entry.type === "alert-returned"));
	step("dialogTaps", dialogTaps);
	const dialogs = step("dialogs", {
		asked: asks,
		confirm: log.find(entry => entry.type === "confirm")?.result,
		prompt: log.find(entry => entry.type === "prompt")?.result,
		resumed: true,
	});

	// 10. Closing the preview ends the offscreen windows.
	await command({ action: "dispose" });
	await state.evaluate(s => s.unsubscribe());
	await state.dispose();
	return {
		firstFrame,
		click,
		typing,
		enter,
		wheel,
		zoom,
		idle,
		busy,
		ackHold,
		ackRelease,
		blockedBeforeAnswer,
		dialogTaps,
		dialogs,
	};
}
