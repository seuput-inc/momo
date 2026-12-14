import { spawn } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { expect, it } from "vitest";
import { bunBin } from "../test-bun";

it("isolates a stock image request and returns only image data or a status", async () => {
	const dir = mkdtempSync(join(tmpdir(), "image-request-"));
	const write = (name: string, text: string) => {
		const path = join(dir, "node_modules", "@oh-my-pi", name);
		mkdirSync(dirname(path), { recursive: true });
		writeFileSync(path, text);
	};
	write(
		"pi-ai/index.js",
		`export function generateImage(model,input,options){
        if(input.prompt==="reject")throw Object.assign(new Error(options.apiKey),{status:429});
        if(input.prompt==="busy")throw Object.assign(new Error("antigravity-cli/gemini-4-neon returned no image: 503 UNAVAILABLE"),{status:502});
        if(input.prompt==="refused")throw Object.assign(new Error("antigravity-cli/gemini-4-neon returned no image: I can't draw that."),{status:502});
        if(input.prompt!=="나무" || (model.api==="antigravity-acp" ? JSON.parse(options.apiKey).token!=="grant" : options.apiKey!=="fixture" || options.carrier.id!==(model.kind==="image"?"carrier":model.id) || model.api!=="openai-codex-responses"))throw Error();
        return {images:[{data:"cG5n"}]};
    }`,
	);
	write(
		"pi-ai/providers/antigravity-cli/credentials.js",
		"export const parseAgyStoredCredentials=grant=>grant; export const refreshAgyCredentials=()=>({access:'grant'})",
	);
	write(
		"pi-catalog/models.js",
		`export const getBundledModel=(provider,id)=>id==="gpt-6.3-astra"?undefined:({provider,id,kind:id==="gpt-image-2"?"image":"chat",api:"openai-codex-responses"});
        export const getBundledModels=provider=>[{provider,id:"carrier",api:"openai-codex-responses",hostedImage:true}]`,
	);
	write(
		"pi-coding-agent/sdk.js",
		`export function discoverAuthStorage(dir){
        if(dir!=="selected")throw Error();
        return {credentials:{reload(){},list(){return [{provider:"openai-codex"}]}},keys:{get(){return "fixture"}},close(){}};
    }`,
	);
	const call = async (provider: string, prompt = "나무", id = "chat") => {
		const child = spawn(bunBin(), [resolve("resources/gui-bridge/stock-helper/image-request.ts")], {
			cwd: dir,
			env: { ...process.env, OMP_PACKAGE_ROOT: dir },
			timeout: 4000,
		});
		const result = new Promise<string>((resolve, reject) => {
			let text = "";
			child.stdout.on("data", data => {
				text += data;
			});
			child.on("error", reject);
			child.on("close", code => (code === 0 ? resolve(text) : reject(new Error("image process failed"))));
		});
		child.stdin.write(
			`${JSON.stringify({
				provider,
				id,
				request: { prompt, inputImages: [] },
				agentDir: "selected",
				grant: JSON.stringify({ access: "expired", expires: 1 }),
			})}\n`,
		);
		return JSON.parse(await result);
	};
	try {
		expect(await call("openai-codex")).toEqual({ data: "cG5n" });
		expect(await call("openai-codex", "나무", "gpt-6.3-astra")).toEqual({ data: "cG5n" });
		expect(await call("openai-codex", "나무", "gpt-image-2")).toEqual({ data: "cG5n" });
		expect(await call("antigravity-cli", "나무", "gemini-4-neon")).toEqual({ data: "cG5n" });
		// Antigravity relays the image model's 503 inside a 502 "no image" turn: the core may try another subscription.
		expect(await call("antigravity-cli", "busy", "gemini-4-neon")).toEqual({ status: 503 });
		expect(await call("antigravity-cli", "refused", "gemini-4-neon")).toEqual({ status: 502 });
		expect(await call("missing")).toEqual({ status: 401 });
		expect(await call("openai-codex", "reject")).toEqual({ status: 429 });
	} finally {
		rmSync(dir, { recursive: true, force: true });
	}
});
