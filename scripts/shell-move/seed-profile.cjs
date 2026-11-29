// <released Electron> seed-profile.cjs --user-data-dir=<dir>: a test profile written the way Momo's Electron writes
// it, by the same Electron (scripts/shell-move/run-move.ts runs it with the released app's own executable): a stand-in
// update token through safeStorage (DPAPI on Windows) into update-token.bin, and file:// Local Storage keys (a composer
// draft, Korean text, a 200 000-character value). The shell must read all of it after the move.
const { app, BrowserWindow, safeStorage } = require("electron");
const fs = require("node:fs");
const path = require("node:path");
app.setName("momo");
app.whenReady().then(async () => {
	const dir = app.getPath("userData");
	const token = process.env.STAND_IN_TOKEN || "ghp_STANDIN_not_a_real_token_0123456789";
	fs.mkdirSync(dir, { recursive: true });
	fs.writeFileSync(path.join(dir, "update-token.bin"), safeStorage.encryptString(token), { mode: 0o600 });
	fs.writeFileSync(path.join(dir, "deleted-sessions.json"), JSON.stringify({ version: 1, entries: [] }));
	const page = path.join(dir, "seed.html");
	fs.writeFileSync(page, "<!doctype html><title>seed</title>");
	const win = new BrowserWindow({ show: false });
	await win.loadFile(page);
	await win.webContents.executeJavaScript(`
		localStorage.setItem("momo.seed.draft", "a draft typed in Electron");
		localStorage.setItem("momo.seed.korean", "한국어 초안 ✓");
		localStorage.setItem("momo.seed.large", "x".repeat(200000));
		localStorage.length`);
	win.destroy();
	fs.unlinkSync(page);
	const blob = fs.readFileSync(path.join(dir, "update-token.bin"));
	console.log(JSON.stringify({ userData: dir, prefix: blob.subarray(0, 3).toString("latin1"), bytes: blob.length }));
	app.quit();
});
