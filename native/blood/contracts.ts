import { githubConclusionPassed } from "../../src/shared/github-checks";
import { machineCpuShare } from "../../src/shared/machine-resources";
import { previewMemorySaverHours } from "../../src/shared/preview-memory-saver";
import { isReplyLanguagePref, parseReplyLanguagePref, REPLY_LANGUAGE_CHOICES } from "../../src/shared/reply-language";
import { shellKindOf, shellQuote } from "../../src/shared/shell-quote";
import { commandInput, commandsFor, parseTerminalCommands } from "../../src/shared/terminal-commands";
import { isUiLanguage, nextUiLanguage, uiLanguageFromLocale } from "../../src/shared/ui-language";
import type { Compare } from "./verify";

export function verifyContracts(compare: Compare) {
	const conclusions = new Set([
		"",
		"failure",
		"cancelled",
		"error",
		"timed_out",
		"action_required",
		"stale",
		"sKipped",
	]);
	for (const word of ["success", "neutral", "skipped"]) {
		for (let mask = 0; mask < 1 << word.length; mask++) {
			conclusions.add([...word].map((c, i) => (mask & (1 << i) ? c.toUpperCase() : c)).join(""));
		}
		conclusions.add(" " + word);
		conclusions.add(word + "\n");
	}
	compare("check_result", [...conclusions], githubConclusionPassed);

	const shells = [];
	for (const dir of ["", "/bin/", "C:\\Tools\\", "한글/😀\\", "cmd.exe/"]) {
		for (const name of [
			"",
			"cmd",
			"CMD.exe",
			"pwsh",
			"PowerShell.EXE",
			"powershell",
			"PwSh.ExE",
			"sh",
			"cmd.bat",
			"cmd.exe.exe",
			"mycmd",
			"cmd ",
			"bash.exe",
			".exe",
		]) {
			for (const windows of [false, true]) shells.push({ shell: dir + name, windows });
		}
	}
	compare("shell_kind", shells, ({ shell, windows }) => shellKindOf(shell, windows));

	const values = new Set(["", "C:\\Tools\\demo.exe", "./bin/demo-1@x:y", "한 글", "😀"]);
	for (let code = 1; code < 128; code++) {
		const c = String.fromCharCode(code);
		for (const value of [c, "a" + c + "b", c + c, "'" + c + '"']) values.add(value);
	}
	const argumentsToQuote = [...values].flatMap(value =>
		(["posix", "windows"] as const).map(kind => ({ value, kind })),
	);
	compare("shell_quote", argumentsToQuote, ({ value, kind }) => shellQuote(value, kind));

	const samples = [];
	for (const cpuCores of [null, -1, 0, 1, 2, 3, 4, 8, 12, 16, 32, 64]) {
		const rates = new Set([null, -1, 0, 0.125, 99.99, 100, 103, 12800]);
		for (let cores = 1; cores <= 64; cores *= 2) {
			for (const offset of [-0.25, 0, 0.25]) rates.add(cores * 100 + offset);
		}
		for (const cpuPercent of rates) samples.push({ cpuCores, cpuPercent });
	}
	compare("cpu_share", samples, machineCpuShare);

	const hours = [null, -1000, 1000, 1.4999999999999998];
	for (let hour = -1; hour <= 169; hour++) {
		for (const offset of [0, 0.49, 0.5, 0.51]) hours.push(hour + offset);
	}
	compare("preview_hours", hours, previewMemorySaverHours);

	const lines = new Set<string>();
	for (const prefix of ["", "a", "  ", "한😀", "x\r"]) {
		for (const gap of ["", "\r", "\n", "\r\n", "\r\r\n", "\n\r", "\n\n", "\u2028"]) {
			for (const tail of ["", " ", "b", "b\r", "b\n", "b\r\n", "\r\n\r\n", "\n\n\n"]) lines.add(prefix + gap + tail);
		}
	}
	compare("command_input", [...lines], commandInput);

	const selections = [];
	const folders = ["", "a", "A", "팀"];
	for (const folder of [...folders, "missing"]) {
		for (const first of folders)
			for (const second of folders)
				for (const third of folders) {
					selections.push({ folder, scopes: [first, second, third] });
				}
		selections.push({ folder, scopes: [] });
	}
	compare("command_order", selections, ({ folder, scopes }) =>
		commandsFor(
			scopes.map((scope, index) => ({
				id: String(index),
				label: "item",
				command: "text",
				folder: scope || undefined,
			})),
			folder || undefined,
		).map(item => Number(item.id)),
	);

	const row = (id: string, label: string, command: string, folder = "") => ({ id, label, command, folder });
	const batches = [[], ...[199, 200, 201].map(n => Array.from({ length: n }, (_, i) => row(String(i), "L", "x")))];
	for (const id of ["", "a", "b", " "])
		for (const label of ["", " \n", " A ", "\ufeff팀😀\u3000", "x".repeat(79) + "😀"]) {
			for (const command of ["", "  ", " x\n", "\u00a0줄\t", "x".repeat(3999) + "😀"]) {
				batches.push([row(id, label, command, "팀"), row("a", "later", " y"), row("b", "B", "z")]);
			}
		}
	const units = (s: string) => Array.from({ length: s.length }, (_, i) => s.charCodeAt(i));
	compare("command_rows", batches, batch =>
		parseTerminalCommands(batch).map(({ id, label, command, folder }) => ({
			id,
			label: units(label),
			command: units(command),
			folder: folder ?? "",
		})),
	);

	const prefs = new Set(["", "ko", "한국어", "English (US)", "auto\n"]);
	for (const choice of ["auto", "off", ...REPLY_LANGUAGE_CHOICES]) {
		for (const variant of [choice, choice.toUpperCase(), choice.toLowerCase(), " " + choice, choice + " "])
			prefs.add(variant);
		for (let i = 0; i < choice.length; i++) prefs.add(choice.slice(0, i) + choice.slice(i + 1));
	}
	compare("reply_pref", [...prefs], value => ({
		valid: isReplyLanguagePref(value),
		parsed: parseReplyLanguagePref(value),
	}));

	const locales = new Set<string>();
	for (const prefix of ["", "k", "ko", "KO", "Ko", "kO", "Ko", "en", "EN", "ja", "한국어", " ko"]) {
		for (const suffix of ["", "-KR", "_KR", "-US", "-Latn", " ", "\n", "rea", "😀"]) locales.add(prefix + suffix);
	}
	compare("ui_locale", [...locales], raw => {
		const language = uiLanguageFromLocale(raw);
		return { valid: isUiLanguage(raw), language, next: nextUiLanguage(language) };
	});
}
