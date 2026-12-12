import * as fs from "node:fs/promises";
import * as path from "node:path";
import { setTimeout as wait } from "node:timers/promises";
import type { ElectronApplication } from "playwright";
import { mailbox } from "./shell-launch";

type App = ElectronApplication;
type NativePage = {
	id: number;
	wcId: number;
	preview: boolean;
	url: string;
	title: string;
	partition: string;
	zoom: number;
	loading: boolean;
};
export async function ask<T = void>(app: App, method: string, data: object = {}): Promise<T> {
	const key = path.join(mailbox(app), crypto.randomUUID());
	await fs.writeFile(key, JSON.stringify({ method, ...data }));
	await fs.rename(key, `${key}.request`);
	const deadline = Date.now() + 15000;
	while (Date.now() < deadline) {
		const reply = await fs.readFile(`${key}.reply`, "utf8").catch(error => {
			if (error.code !== "ENOENT") throw error;
			return null;
		});
		if (reply !== null) {
			await fs.unlink(`${key}.reply`);
			const result = JSON.parse(reply);
			if (result.error) throw new Error(result.error);
			return result.value;
		}
		await wait(20);
	}
	throw new Error(`Native test request timed out ${method}`);
}
export function pages(app: App) {
	return ask<NativePage[]>(app, "pages");
}
export async function first(app: App) {
	const item = (await pages(app)).find(p => !p.preview);
	if (!item) throw new Error("No app window");
	return item;
}
export function theme(app: App) {
	return ask<{ dark: boolean; source: string }>(app, "theme.facts");
}
export function notices(app: App) {
	return ask<{ title: string; body: string }[]>(app, "notifications");
}
export function dialog(app: App, method: string, answer: object) {
	return ask(app, "dialog", { dialog: { method: `dialog.${method}`, answer } });
}
export function save(app: App, filePath: string) {
	return dialog(app, "saveDialog", { canceled: false, filePath });
}
export async function quit(app: App) {
	await dialog(app, "messageBox", { response: 0, checkboxChecked: false });
	await ask(app, "quit");
}
export async function preview(app: App, match: (p: NativePage) => boolean = () => true) {
	const item = (await pages(app)).find(p => p.preview && match(p));
	if (!item) throw new Error("No matching Preview page");
	const { wcId, zoom } = item;
	const evaluate = async (code: string) =>
		(
			await ask<{ result: unknown }>(app, "wc.op", {
				wcId,
				op: "executeJavaScript",
				args: { code, userGesture: true },
			})
		).result;
	const command = async (command: string, params: object = {}) =>
		(await ask<{ result: unknown }>(app, "wc.cdp.send", { wcId, command, params })).result;
	async function click(selector: string) {
		const rect = (await evaluate(
			`(()=>{const r=document.querySelector(${JSON.stringify(selector)}).getBoundingClientRect();return {x:r.left+r.width/2,y:r.top+r.height/2}})()`,
		)) as { x: number; y: number };
		for (const type of ["mouseMove", "mouseDown", "mouseUp"])
			await ask(app, "wc.input", {
				wcId,
				event: { type, x: Math.round(rect.x * zoom), y: Math.round(rect.y * zoom), button: "left", clickCount: 1 },
			});
	}
	return { ...item, evaluate, command, click };
}
export async function visual(app: App, address?: string) {
	return preview(app, p => (address ? p.url === address : p.url.startsWith("omp-visual://")));
}
export async function peer(app: App, url: string) {
	const a = await visual(app, url);
	const b = await preview(app, p => p.url !== url && p.url.startsWith("omp-visual://"));
	if (!a.partition || !b.partition) throw new Error("Missing Preview partition");
	return { canonical: b.url, sameSession: a.partition === b.partition };
}
export async function cookies(app: App, webUrl: string, url: string) {
	const web = await preview(app, p => p.url === webUrl && !p.loading);
	await web.command("Network.setCookie", { name: "web_partition", value: "web", url, path: "/" });
	return web.command("Network.getCookies", { urls: [url] });
}
export async function inspect(app: App, action: { run: string; code?: string; text?: string }) {
	const child = await preview(app);
	if (action.run === "eval") return child.evaluate(action.code ?? "");
	if (action.run === "text") return child.command("Input.insertText", { text: action.text });
	if (action.run === "focus") return ask(app, "wc.op", { wcId: child.wcId, op: "focus", args: {} });
	return ask<string>(app, "wc.frame", { wcId: child.wcId, format: "png" }).catch(error => {
		if (String(error).includes("no painted frame")) return null;
		throw error;
	});
}
