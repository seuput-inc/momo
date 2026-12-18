/** Direct probes of the GUI bridge in a fake or stock omp launched by a test, outside the app's core. */
import { randomBytes } from "node:crypto";
import { rmSync } from "node:fs";
import { connect } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";

export function newBridgeAddress(): string {
	// Leave room for the runner's private temp directory under the macOS socket path limit.
	const name = `momo-${randomBytes(8).toString("hex")}`;
	return process.platform === "win32" ? `\\\\.\\pipe\\${name}` : join(tmpdir(), name);
}

export function removeBridgeAddress(address: string): void {
	if (process.platform !== "win32") rmSync(address, { force: true });
}

/** One request per connection. The bridge can push unsolicited events before its reply. */
export async function bridgeRequest<T>(
	address: string,
	method:
		| "agent_control.bot"
		| "agent_control.item_notice"
		| "browser.relay_start"
		| "browser.relay_stop"
		| "next_prompt_children"
		| "settings_get",
	params?: unknown,
): Promise<T> {
	const socket = connect(address);
	const reply = Promise.withResolvers<T>();
	const reader = createInterface({ input: socket });
	const timeout = setTimeout(() => reply.reject(new Error(`Bridge timed out on ${method}`)), 30_000);
	try {
		socket.on("error", reply.reject);
		reader.on("error", reply.reject);
		reader.on("close", () => reply.reject(new Error(`Bridge closed before answering ${method}`)));
		reader.on("line", line => {
			try {
				const frame = JSON.parse(line) as { id?: number; ok?: boolean; result: T; error?: string };
				if (frame.id !== 1) return;
				if (frame.ok) reply.resolve(frame.result);
				else reply.reject(new Error(frame.error ?? `Bridge failed on ${method}`));
			} catch (error) {
				reply.reject(error);
			}
		});
		socket.write(`${JSON.stringify({ id: 1, method, params })}\n`);
		return await reply.promise;
	} finally {
		clearTimeout(timeout);
		reader.close();
		socket.destroy();
	}
}
