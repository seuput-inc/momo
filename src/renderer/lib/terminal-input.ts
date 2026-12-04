/**
 * Input for one terminal goes out one write at a time, in the order it was typed. Each `onData` sent as its own
 * request raced the others: over the web link a same-tick burst (fast typing, a phone keyboard's correction, a paste
 * cut into pieces) reached the PTY reordered (`clear` → `eclar`). The first chunk leaves at once; what arrives while
 * a write is in flight waits and leaves as one write after it.
 */
export function orderedTerminalInput(send: (data: string) => Promise<unknown>): (data: string) => void {
	let pending = "";
	let sending = false;
	const drain = async () => {
		sending = true;
		try {
			while (pending) {
				const data = pending;
				pending = "";
				await send(data).catch(() => {});
			}
		} finally {
			sending = false;
		}
	};
	return data => {
		if (!data) return;
		pending += data;
		if (!sending) void drain();
	};
}
