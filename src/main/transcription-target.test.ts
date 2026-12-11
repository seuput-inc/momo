/**
 * Dictation's transcription target end to end on this computer: the core's settings channel
 * (`transcription-target:command`, crates/core/src/transcription_target.rs), main's `TranscriptionTargets`, the local
 * handlers that route a take (`local/misc.ts`) and the core's `transcription.take`, against a real HTTP server on
 * loopback standing in for an OpenAI-compatible service. The local default must send nothing to it. A key Electron's
 * `safeStorage` kept before #403 moves to the core's vault once, on the first take that needs it.
 */
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer, type IncomingMessage, type Server, type ServerResponse } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it } from "vitest";
import type { TranscriptionProviderDraft, TranscriptionTargetState } from "../shared/transcription-target";
import { CoreProcess } from "./core/process";
import { handlers } from "./local/misc";
import type { LocalCommandContext } from "./local/types";
import { nativeBinPath } from "./native-bin";
import type { SecretBox } from "./secret-files";
import { setTranscriptionTargets, TranscriptionTargets } from "./transcription-target";
import { IPC_POLICY } from "./web/ipc-policy";

const KEY = "sk-test-transcription-secret-42";
/** A canonical 16 kHz mono PCM16 WAV of a tenth of a second. */
const WAV = (() => {
	const samples = 1600;
	const bytes = Buffer.alloc(44 + samples * 2);
	bytes.write("RIFF", 0);
	bytes.writeUInt32LE(36 + samples * 2, 4);
	bytes.write("WAVEfmt ", 8);
	bytes.writeUInt32LE(16, 16);
	bytes.writeUInt16LE(1, 20);
	bytes.writeUInt16LE(1, 22);
	bytes.writeUInt32LE(16_000, 24);
	bytes.writeUInt32LE(32_000, 28);
	bytes.writeUInt16LE(2, 32);
	bytes.writeUInt16LE(16, 34);
	bytes.write("data", 36);
	bytes.writeUInt32LE(samples * 2, 40);
	for (let i = 0; i < samples; i++) bytes.writeInt16LE(i % 200, 44 + i * 2);
	return bytes;
})();

const box: SecretBox = {
	available: () => true,
	encrypt: text => Buffer.from(`sealed:${Buffer.from(text).toString("hex")}`),
	decrypt: data => Buffer.from(data.toString().slice(7), "hex").toString(),
};

interface Seen {
	method: string;
	url: string;
	authorization: string | undefined;
	contentType: string | undefined;
	body: Buffer;
}

/** A stand-in service: `answer` decides each reply; every request it got is in `seen`. */
async function service(answer: (request: Seen, response: ServerResponse) => void) {
	const seen: Seen[] = [];
	const closed: Promise<void>[] = [];
	const server: Server = createServer((request: IncomingMessage, response) => {
		const chunks: Buffer[] = [];
		closed.push(new Promise(resolve => request.socket.once("close", () => resolve())));
		request.on("data", chunk => chunks.push(chunk));
		request.on("end", () => {
			const entry: Seen = {
				method: request.method ?? "",
				url: request.url ?? "",
				authorization: request.headers.authorization,
				contentType: request.headers["content-type"],
				body: Buffer.concat(chunks),
			};
			seen.push(entry);
			answer(entry, response);
		});
	});
	await new Promise<void>(resolve => server.listen(0, "127.0.0.1", resolve));
	const port = (server.address() as AddressInfo).port;
	return {
		seen,
		closed,
		baseUrl: `http://127.0.0.1:${port}/v1///`,
		close: () => new Promise<void>(resolve => server.close(() => resolve())),
	};
}

function json(response: ServerResponse, status: number, body: unknown): void {
	response.writeHead(status, { "content-type": "application/json" });
	response.end(JSON.stringify(body));
}

/** A tab's context whose bridge records what it was asked: the local path's stand-in for stock's speech model. */
function context() {
	const bridged: string[] = [];
	const ctx = {
		cwd: "/",
		bridge: {
			connected: true,
			request: async (method: string) => {
				bridged.push(method);
				if (method === "transcribe_audio") return { text: "heard locally" };
				if (method === "stt_stream_start") return { streamId: "local-stream" };
				if (method === "stt_prepare") return { language: "en", modelKey: "parakeet", state: "ready" };
				return { warmed: true };
			},
		},
	} as unknown as LocalCommandContext;
	return { ctx, bridged };
}

const call = (type: string, fields: Record<string, unknown>, ctx: LocalCommandContext) => {
	const handler = handlers[type];
	if (!handler) throw new Error(`no handler ${type}`);
	return handler({ type, ...fields }, ctx);
};

let dir: string;
let targets: TranscriptionTargets;
let core: CoreProcess;
const servers: { close(): Promise<void> }[] = [];
const desktop = { caller: { key: "w1", window: 1, connId: null, deviceId: null }, dir: "invoke" };

/** Settings › Dictation's channel, as a desktop window calls it (the core answers it; main is not on the way). */
async function settings(request: Record<string, unknown>): Promise<TranscriptionTargetState> {
	const { result } = await core.call<{ value: TranscriptionTargetState }>("ipc.call", {
		...desktop,
		channel: "transcription-target:command",
		args: [request],
	});
	return result.value;
}
const save = (provider: TranscriptionProviderDraft) => settings({ action: "save", provider });

function targetsWith(secretBox: SecretBox): TranscriptionTargets {
	return new TranscriptionTargets({
		dir,
		box: secretBox,
		core: async (method, params, options) => (await core.call(method, params, options)).result,
		proxyPref: () => undefined,
	});
}

beforeAll(() => {
	core = new CoreProcess({ binary: () => nativeBinPath("momo-core") });
});

afterAll(async () => {
	await core.stop();
});

beforeEach(async () => {
	dir = mkdtempSync(join(tmpdir(), "momo-transcription-"));
	await core.call("ipc.start", { policy: IPC_POLICY, userData: dir });
	targets = targetsWith(box);
	setTranscriptionTargets(targets);
});

afterEach(async () => {
	setTranscriptionTargets(null);
	await Promise.all(servers.splice(0).map(server => server.close()));
	rmSync(dir, { recursive: true, force: true });
});

async function serve(answer: (request: Seen, response: ServerResponse) => void) {
	const stub = await service(answer);
	servers.push(stub);
	return stub;
}

describe("the local default", () => {
	it("sends nothing to any service: every dictation command goes to the bridge, even with a service saved", async () => {
		const stub = await serve((_request, response) => json(response, 200, { text: "from the service" }));
		const { ctx, bridged } = context();
		const audioBase64 = WAV.toString("base64");
		expect(await settings({ action: "get" })).toEqual({ active: "local", provider: null });

		await expect(call("transcribe_audio", { audioBase64, mimeType: "audio/wav" }, ctx)).resolves.toEqual({
			text: "heard locally",
		});
		await call("stt_prepare", {}, ctx);
		await call("stt_warm", {}, ctx);
		await expect(call("stt_stream_start", {}, ctx)).resolves.toEqual({ streamId: "local-stream" });

		// A service saved, then the person goes back to this computer: still nothing leaves it.
		await save({ baseUrl: stub.baseUrl, model: "whisper-1", apiKey: KEY });
		await settings({ action: "use", target: "local" });
		await expect(call("transcribe_audio", { audioBase64, mimeType: "audio/wav" }, ctx)).resolves.toEqual({
			text: "heard locally",
		});
		expect(bridged).toEqual(["transcribe_audio", "stt_prepare", "stt_warm", "stt_stream_start", "transcribe_audio"]);
		expect(stub.seen).toHaveLength(0);
	});
});

describe("an OpenAI-compatible service", () => {
	it("posts the take with its model and key, answers the words, and needs no local model or stream", async () => {
		const stub = await serve((_request, response) => json(response, 200, { text: "hello from the service" }));
		const { ctx, bridged } = context();
		await save({ baseUrl: stub.baseUrl, model: "whisper-large-v3-turbo", apiKey: KEY });

		await expect(
			call("transcribe_audio", { audioBase64: WAV.toString("base64"), mimeType: "audio/wav", requestId: "t1" }, ctx),
		).resolves.toEqual({ text: "hello from the service" });
		await expect(call("stt_stream_start", {}, ctx)).resolves.toEqual({ streamId: null });
		await expect(call("stt_prepare", {}, ctx)).resolves.toMatchObject({ state: "ready" });
		expect(bridged).toEqual([]);

		const [request] = stub.seen;
		// The trailing slashes of the base are dropped and the transcription path added once.
		expect(request?.method).toBe("POST");
		expect(request?.url).toBe("/v1/audio/transcriptions");
		expect(request?.authorization).toBe(`Bearer ${KEY}`);
		expect(request?.contentType).toMatch(/^multipart\/form-data; boundary=/);
		const body = request?.body.toString("latin1") ?? "";
		expect(body).toContain('name="model"\r\n\r\nwhisper-large-v3-turbo\r\n');
		expect(request?.body.includes(WAV)).toBe(true);
	});

	it("cancels a take mid-request: the connection closes at once and the late words never come back", async () => {
		let reply: ServerResponse | null = null;
		const stub = await serve((_request, response) => {
			reply = response;
		});
		const { ctx } = context();
		await save({ baseUrl: stub.baseUrl, model: "whisper-1" });
		const sent = call(
			"transcribe_audio",
			{ audioBase64: WAV.toString("base64"), mimeType: "audio/wav", requestId: "take-cancel" },
			ctx,
		);
		const outcome = sent.then(
			() => "answered",
			(error: { code?: string }) => error.code,
		);
		await expect.poll(() => stub.seen.length).toBe(1);
		await expect(call("transcribe_cancel", { requestId: "take-cancel" }, ctx)).resolves.toEqual({ cancelled: true });
		await expect(outcome).resolves.toBe("transcription_cancelled");
		// The core dropped the request: the service's socket closed without an answer being read.
		await stub.closed[0];
		(reply as ServerResponse | null)?.destroy();
		// A cancel that comes before its take refuses the take when it arrives.
		await call("transcribe_cancel", { requestId: "take-early" }, ctx);
		await expect(
			call(
				"transcribe_audio",
				{ audioBase64: WAV.toString("base64"), mimeType: "audio/wav", requestId: "take-early" },
				ctx,
			),
		).rejects.toMatchObject({ code: "transcription_cancelled" });
		expect(stub.seen).toHaveLength(1);
	});

	it("words a refused key, a network failure and an empty transcript by code, never with the key, and retries", async () => {
		let status = 401;
		const stub = await serve((_request, response) => {
			if (status === 401) json(response, 401, { error: { message: `Incorrect API key provided: ${KEY}` } });
			else if (status === 200) json(response, 200, { text: "second try" });
			else json(response, 200, { text: " " });
		});
		const { ctx } = context();
		await save({ baseUrl: stub.baseUrl, model: "whisper-1", apiKey: KEY });
		const take = { audioBase64: WAV.toString("base64"), mimeType: "audio/wav" };

		const refused = await call("transcribe_audio", take, ctx).catch((error: Error & { code: string }) => error);
		expect(refused).toMatchObject({ code: "transcription_auth" });
		expect((refused as Error).message).toContain("HTTP 401");
		expect((refused as Error).message).not.toContain(KEY);

		status = 0;
		await expect(call("transcribe_audio", take, ctx)).rejects.toMatchObject({ code: "transcription_empty" });

		// The service goes away: a network failure, then the same take succeeds once it is back.
		await stub.close();
		servers.splice(servers.indexOf(stub), 1);
		const failed = await call("transcribe_audio", take, ctx).catch((error: Error & { code: string }) => error);
		expect(failed).toMatchObject({ code: "transcription_network" });
		status = 200;
		const back = await serve((_request, response) => json(response, 200, { text: "second try" }));
		await save({ baseUrl: back.baseUrl, model: "whisper-1", apiKey: KEY });
		await expect(call("transcribe_audio", take, ctx)).resolves.toEqual({ text: "second try" });
		expect(back.seen[0]?.body.includes(WAV)).toBe(true);
	});
});

describe("the settings", () => {
	it("keeps the key out of state, the saved file and errors, and only for the endpoint it was saved for", async () => {
		const state = await save({ baseUrl: "https://api.example.com/v1/", model: " whisper-1 ", apiKey: KEY });
		expect(state).toEqual({
			active: "openai-compatible",
			provider: { baseUrl: "https://api.example.com/v1/", model: "whisper-1", hasApiKey: true, needsReentry: false },
		});
		expect(JSON.stringify(state)).not.toContain(KEY);
		expect(readFileSync(join(dir, "transcription-target.json"), "utf8")).not.toContain(KEY);
		const vault = join(dir, "accounts", ".vault");
		expect(readdirSync(vault)).toContain("transcription-openai-compatible.enc");
		for (const file of readdirSync(vault)) expect(readFileSync(join(vault, file), "latin1")).not.toContain(KEY);

		// An edit without a key keeps it for the same endpoint (slashes aside).
		expect((await save({ baseUrl: "https://api.example.com/v1", model: "whisper-2" })).provider?.hasApiKey).toBe(
			true,
		);
		// Another server never gets the key that was typed for the first one.
		expect((await save({ baseUrl: "https://evil.example.net/v1", model: "whisper-2" })).provider?.hasApiKey).toBe(
			false,
		);
		expect((await settings({ action: "use", target: "local" })).active).toBe("local");
		expect(await settings({ action: "remove" })).toEqual({ active: "local", provider: null });
	});

	it("refuses an address that is not http or https, one with credentials, and a key a header cannot carry", async () => {
		const refusal = (draft: TranscriptionProviderDraft | Record<string, unknown>, action = "save") =>
			settings(action === "save" ? { action, provider: draft } : { action, ...draft }).then(
				() => "",
				(error: Error) => error.message,
			);
		for (const baseUrl of ["ftp://example.com/v1", "file:///etc/passwd", "javascript:alert(1)", "example.com"])
			expect(await refusal({ baseUrl, model: "m" }), baseUrl).toMatch(/https?:\/\/|full base URL/);
		expect(await refusal({ baseUrl: "https://user:pw@example.com/v1", model: "m" })).toMatch(/API Key field/);
		expect(await refusal({ baseUrl: "https://example.com/v1", model: "" })).toMatch(/model/);
		expect(await refusal({ baseUrl: "https://example.com/v1", model: "m", apiKey: "sk-a\r\nx: y" })).toMatch(
			/header/,
		);
		expect(await refusal({ target: "openai-compatible" }, "use")).toMatch(/Set up/);
		expect(await settings({ action: "get" })).toEqual({ active: "local", provider: null });
	});
});

describe("a key Electron's safeStorage kept before the core owned it", () => {
	/** The choice and the encrypted key as main left them (`<userData>/transcription-target/openai-compatible.bin`). */
	function legacy(baseUrl: string, sealed: Buffer): string {
		writeFileSync(
			join(dir, "transcription-target.json"),
			JSON.stringify({ active: "openai-compatible", provider: { baseUrl, model: "whisper-1" } }),
		);
		mkdirSync(join(dir, "transcription-target"), { recursive: true });
		const file = join(dir, "transcription-target", "openai-compatible.bin");
		writeFileSync(file, sealed.toString("base64"));
		return file;
	}

	it("moves to the core's vault on the first take, once, and the take goes with it", async () => {
		const stub = await serve((_request, response) => json(response, 200, { text: "from the service" }));
		const file = legacy(stub.baseUrl, box.encrypt(KEY));
		let opened = 0;
		const counting: SecretBox = {
			...box,
			decrypt: data => {
				opened++;
				return box.decrypt(data);
			},
		};
		setTranscriptionTargets(targetsWith(counting));
		expect((await settings({ action: "get" })).provider).toMatchObject({ hasApiKey: true, needsReentry: false });
		const { ctx, bridged } = context();
		const take = { audioBase64: WAV.toString("base64"), mimeType: "audio/wav" };

		await expect(call("transcribe_audio", take, ctx)).resolves.toEqual({ text: "from the service" });
		expect(stub.seen[0]?.authorization).toBe(`Bearer ${KEY}`);
		expect(existsSync(file)).toBe(false);
		expect(readdirSync(join(dir, "accounts", ".vault"))).toContain("transcription-openai-compatible.enc");

		// Later takes read the vault: the keystore is never opened again.
		await expect(call("transcribe_audio", take, ctx)).resolves.toEqual({ text: "from the service" });
		expect(stub.seen[1]?.authorization).toBe(`Bearer ${KEY}`);
		expect(opened).toBe(1);
		expect(bridged).toEqual([]);
		expect((await settings({ action: "get" })).provider?.hasApiKey).toBe(true);
	});

	it("drops a file that no longer decrypts and asks for the key again, sending nothing", async () => {
		const stub = await serve((_request, response) => json(response, 200, { text: "from the service" }));
		const file = legacy(stub.baseUrl, Buffer.from("not sealed by this computer"));
		const broken: SecretBox = {
			...box,
			decrypt: () => {
				throw new Error("bad decrypt");
			},
		};
		setTranscriptionTargets(targetsWith(broken));
		const { ctx } = context();

		await expect(
			call("transcribe_audio", { audioBase64: WAV.toString("base64"), mimeType: "audio/wav" }, ctx),
		).rejects.toMatchObject({ code: "transcription_auth", message: expect.stringMatching(/enter it again/) });
		expect(existsSync(file)).toBe(false);
		expect(stub.seen).toHaveLength(0);
		expect((await settings({ action: "get" })).provider?.hasApiKey).toBe(false);
	});

	it("keeps the file while the keystore would ask, for a run that can open it", async () => {
		const stub = await serve((_request, response) => json(response, 200, { text: "from the service" }));
		const file = legacy(stub.baseUrl, box.encrypt(KEY));
		setTranscriptionTargets(targetsWith({ ...box, blocked: () => "keychain-would-ask" }));
		const { ctx } = context();

		await expect(
			call("transcribe_audio", { audioBase64: WAV.toString("base64"), mimeType: "audio/wav" }, ctx),
		).rejects.toMatchObject({ code: "transcription_auth" });
		expect(existsSync(file)).toBe(true);
		expect(stub.seen).toHaveLength(0);
	});
});
