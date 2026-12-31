import { githubConclusionPassed } from "../../src/shared/github-checks";
import { shellKindOf } from "../../src/shared/shell-quote";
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
}
