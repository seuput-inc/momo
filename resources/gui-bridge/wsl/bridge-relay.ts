import { lstatSync } from "node:fs";
import { createConnection } from "node:net";
import { SESSION_TAG_PATTERN } from "../runtime-identifiers";

const id = process.argv[2];
if (process.platform !== "linux" || !process.getuid || process.argv.length !== 3 || !SESSION_TAG_PATTERN.test(id)) {
	throw new Error("Expected a Linux bridge spawn ID");
}

const uid = process.getuid();
const runtime = `/run/user/${uid}`;
const app = `${runtime}/momo`;
const spawn = `${app}/${id}`;
for (const dir of ["/run", "/run/user", runtime, app, spawn]) {
	const stat = lstatSync(dir);
	const system = dir === "/run" || dir === "/run/user";
	if (
		!stat.isDirectory() ||
		stat.uid !== (system ? 0 : uid) ||
		(system ? (stat.mode & 0o022) !== 0 : (stat.mode & 0o777) !== 0o700)
	) {
		throw new Error("Unsafe Linux bridge directory");
	}
}
const path = `${spawn}/bridge.sock`;
const stat = lstatSync(path);
if (!stat.isSocket() || stat.uid !== uid) throw new Error("Unsafe Linux bridge socket");

const socket = createConnection({ path, allowHalfOpen: true });
const fail = () => process.exit(1);
socket.on("error", fail);
process.stdin.on("error", fail);
process.stdout.on("error", fail);

let stdoutPending = 0;
let closing = false;
let endingStdout = false;
let stdinEnded = false;

function finishStdout(): void {
	if (!closing || endingStdout || stdoutPending > 0) return;
	endingStdout = true;
	// Flush Bun's FileSink before exiting: an empty process.stdout.write("") can settle synchronously while earlier
	// writes are still draining to the pipe, whereas end() invokes _final -> fileSink.flush().
	process.stdout.end(() => process.exit(0));
}

function writeStdout(chunk: string | Buffer): boolean {
	stdoutPending += 1;
	return process.stdout.write(chunk, error => {
		if (error) fail();
		stdoutPending -= 1;
		finishStdout();
	});
}

function shutdown(): void {
	if (closing) return;
	closing = true;
	process.stdin.destroy();
	socket.destroy();
	finishStdout();
}

socket.once("connect", () => {
	writeStdout("OK\n");
	socket.on("data", (chunk: Buffer) => {
		if (!writeStdout(chunk)) {
			socket.pause();
			process.stdout.once("drain", () => {
				if (!closing) socket.resume();
			});
		}
	});
	// EOF on either side ends this connection; don't wait for a half-open peer, and never destroy the socket on
	// writable finish before stdin has ended or readable data has finished draining to stdout.
	socket.once("end", shutdown);
	socket.once("close", shutdown);
	socket.once("finish", () => {
		if (stdinEnded) shutdown();
	});
	process.stdin.once("end", () => {
		stdinEnded = true;
	});
	process.stdin.once("close", () => {
		stdinEnded = true;
		socket.end();
	});
	process.stdin.pipe(socket);
});
