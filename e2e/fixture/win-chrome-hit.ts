/** Playwright runs under Node. This short-lived Bun process queries only its fixture's top-level HWND. */
import { dlopen, ptr, FFIType as T } from "bun:ffi";

const { symbols: win } = dlopen("user32.dll", {
	FindWindowExW: { args: [T.u64, T.u64, T.ptr, T.ptr], returns: T.u64 },
	GetGUIThreadInfo: { args: [T.u32, T.ptr], returns: T.i32 },
	GetWindowThreadProcessId: { args: [T.u64, T.ptr], returns: T.u32 },
	SetThreadDpiAwarenessContext: { args: [T.i64], returns: T.i64 },
	ClientToScreen: { args: [T.u64, T.ptr], returns: T.i32 },
	IsIconic: { args: [T.u64], returns: T.i32 },
	IsZoomed: { args: [T.u64], returns: T.i32 },
	SendMessageTimeoutW: { args: [T.u64, T.u32, T.u64, T.i64, T.u32, T.u32, T.ptr], returns: T.i64 },
});
const { hwnd, pid, scale, points, click } = JSON.parse(process.argv[2]) as {
	hwnd: number;
	pid: number;
	scale: number;
	points?: Record<string, { x: number; y: number }>;
	click?: { x: number; y: number; expectedHt: number };
};
const handle = BigInt(hwnd);
const owner = Buffer.alloc(4);
if (!win.GetWindowThreadProcessId(handle, ptr(owner)) || owner.readUInt32LE() !== pid)
	throw new Error(`HWND ${hwnd} does not belong to the test shell PID ${pid}`);
if (!points && !click) {
	process.stdout.write(win.IsIconic(handle) ? "minimized" : win.IsZoomed(handle) ? "maximized" : "normal");
	process.exit(0);
}
// Per-monitor V2 prevents ClientToScreen from returning virtualized coordinates on scaled monitors.
if (!win.SetThreadDpiAwarenessContext(-4n)) throw new Error("Cannot set per-monitor DPI awareness");
const origin = Buffer.alloc(8);
if (!win.ClientToScreen(handle, ptr(origin))) throw new Error("Cannot locate the test window's client area");
const x0 = origin.readInt32LE();
const y0 = origin.readInt32LE(4);
const result = Buffer.alloc(8);
if (click) {
	if (![8, 9, 20].includes(click.expectedHt))
		throw new Error(`click.expectedHt must be a caption button hit code (8, 9, 20), got ${click.expectedHt}`);
	const className = Buffer.from("MomoTitleBarInput\0", "utf16le");
	const child = win.FindWindowExW(handle, 0n, ptr(className), null);
	if (!child) throw new Error(`MomoTitleBarInput child HWND missing under ${hwnd}`);
	const threadId = win.GetWindowThreadProcessId(child, ptr(owner));
	if (!threadId || owner.readUInt32LE() !== pid)
		throw new Error(`Child HWND ${child} does not belong to the test shell PID ${pid}`);
	const cx = Math.round(click.x * scale);
	const cy = Math.round(click.y * scale);
	const sx = x0 + cx;
	const sy = y0 + cy;
	const screenLp = BigInt(((sy & 0xffff) << 16) | (sx & 0xffff));
	const clientLp = BigInt(((cy & 0xffff) << 16) | (cx & 0xffff));
	if (!win.SendMessageTimeoutW(child, 0x84, 0n, screenLp, 2, 1000, ptr(result)))
		throw new Error(`Child WM_NCHITTEST did not return at (${sx}, ${sy})`);
	const ht = Number(result.readBigInt64LE());
	// Guard before WM_NCLBUTTONDOWN so an unexpected HTCAPTION/HTTOP can never enter a modal move/resize loop.
	if (ht !== click.expectedHt)
		throw new Error(`Expected WM_NCHITTEST=${click.expectedHt} before click, got ${ht} at (${sx}, ${sy})`);
	if (!win.SendMessageTimeoutW(child, 0xa1, BigInt(ht), screenLp, 2, 1000, ptr(result)))
		throw new Error(`Child WM_NCLBUTTONDOWN(ht=${ht}) timed out at (${sx}, ${sy})`);
	// GUITHREADINFO on x64 is 72 bytes; hwndCapture sits at byte offset 24.
	const readCapture = () => {
		const info = Buffer.alloc(72);
		info.writeUInt32LE(72, 0);
		if (!win.GetGUIThreadInfo(threadId, ptr(info)))
			throw new Error(`GetGUIThreadInfo failed for UI thread ${threadId}`);
		return info.readBigUInt64LE(24);
	};
	const captured = readCapture();
	if (captured !== child) throw new Error(`Expected caption click capture on child HWND ${child}, got ${captured}`);
	if (!win.SendMessageTimeoutW(captured, 0x202, 0n, clientLp, 2, 1000, ptr(result)))
		throw new Error(`Captured HWND WM_LBUTTONUP timed out at (${cx}, ${cy})`);
	const afterUp = readCapture();
	if (afterUp !== 0n) throw new Error(`Expected capture released after WM_LBUTTONUP, still held by ${afterUp}`);
	process.stdout.write(JSON.stringify({ ht, captured: true }));
	process.exit(0);
}
const hits: Record<string, number> = {};
for (const [name, point] of Object.entries(points ?? {})) {
	const x = x0 + Math.round(point.x * scale);
	const y = y0 + Math.round(point.y * scale);
	const lParam = BigInt(((y & 0xffff) << 16) | (x & 0xffff));
	// WM_NCHITTEST is a read, not a mouse event. SMTO_ABORTIFHUNG bounds a stalled window procedure.
	if (!win.SendMessageTimeoutW(handle, 0x84, 0n, lParam, 2, 1000, ptr(result)))
		throw new Error(`WM_NCHITTEST did not return at ${name} (${x}, ${y})`);
	hits[name] = Number(result.readBigInt64LE());
}
process.stdout.write(JSON.stringify({ origin: { x: x0, y: y0 }, maximized: !!win.IsZoomed(handle), hits }));
