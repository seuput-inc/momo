import { matchesShellCommand, plainWords, readOnlyCommand } from "../turn-scope";
import POLICY from "./bot-write-policy.json" with { type: "json" };

/** The command after Git's working-directory option. The invoked command keeps the original -C. */
export function coordinatorWords(command: string): string[] | undefined {
	const words = quotedWords(command);
	return words?.[0] === "git" && words[1] === "-C" && words[2] ? ["git", ...words.slice(3)] : words;
}

/** The steps of a `&&` / `|` chain. An operator inside quotes (a search pattern such as `'a|b'`) belongs to its
 * word. Undefined when a quote is never closed. Mirrors `bot_guard::chain_segments`. */
export function chainSegments(command: string): string[] | undefined {
	const segments: string[] = [];
	let start = 0;
	let quote: string | undefined;
	for (let i = 0; i < command.length; i++) {
		const c = command[i];
		if (quote) {
			if (c === quote) quote = undefined;
		} else if (c === "'" || c === '"') {
			quote = c;
		} else if (c === "|") {
			segments.push(command.slice(start, i));
			start = i + 1;
		} else if (c === "&" && command[i + 1] === "&") {
			segments.push(command.slice(start, i));
			start = i + 2;
			i++;
		}
	}
	if (quote) return undefined;
	segments.push(command.slice(start));
	return segments;
}

/** The words of a coordinator query. Outside quotes it takes `plainWords`'s syntax. A quoted pattern may hold
 * characters a shell only reads unquoted: in single quotes every character is literal, in double quotes all but
 * the expansions (`$`, a backquote, `\`, and cmd's `%` and `!`). Mirrors `bot_guard::quoted_words`. */
export function quotedWords(command: string): string[] | undefined {
	const words: string[] = [];
	let word = "";
	let inWord = false;
	// The line with each quoted part replaced by a plain letter, checked by `plainWords`.
	let outside = "";
	const chars = [...command];
	for (let i = 0; i < chars.length; i++) {
		const c = chars[i];
		if (c === " " || c === "\t") {
			if (inWord) words.push(word);
			word = "";
			inWord = false;
			outside += c;
		} else if (c === "'" || c === '"') {
			inWord = true;
			for (i++; ; i++) {
				if (i >= chars.length) return undefined;
				const inner = chars[i];
				if (inner === c) break;
				if (c === '"' && "$`\\%!".includes(inner)) return undefined;
				word += inner;
			}
			outside += "q";
		} else {
			inWord = true;
			word += c;
			outside += c;
		}
	}
	if (inWord) words.push(word);
	return plainWords(outside) ? words : undefined;
}

/** `git fetch` updates only remote-tracking refs unless a refspec names a local destination (`main:main`,
 * `+refs/...`). Only remote and branch names are admitted. */
function fetchRefspecsOnlyRead(words: string[]): boolean {
	return (
		!(words[0] === "git" && words[1] === "fetch") ||
		words.slice(2).every(w => !!w && !w.includes(":") && !w.startsWith("+"))
	);
}

/** Search and count tools take bundled one-letter options (`grep -rn`). Each letter is then checked against the
 * listed options on its own, before any `--`. Mirrors `bot_guard::bundled_letters`. */
function bundledLetters(words: string[]): string[] {
	if (!["grep", "rg", "wc", "df"].includes(words[0])) return words;
	const end = words.indexOf("--");
	const options = end < 0 ? words : words.slice(0, end);
	const tail = end < 0 ? [] : words.slice(end);
	return [
		...options.flatMap(word => (/^-[a-z]{2,}$/i.test(word) ? [...word.slice(1)].map(c => `-${c}`) : [word])),
		...tail,
	];
}

export function coordinatorQueries(command: string): boolean {
	if (/[\r\n]/.test(command)) return false;
	const segments = chainSegments(command);
	return !!segments && segments.every(segment => coordinatorQuery(segment.trim()));
}

function coordinatorQuery(cmd: string): boolean {
	const prefix = POLICY.cliPrefixes.find(p => cmd.startsWith(p));
	if (prefix) {
		const args = cmd.slice(prefix.length);
		if (POLICY.discovery.includes(args)) return true;
		if (
			POLICY.namedDiscovery.some(start => {
				if (!args.startsWith(start)) return false;
				const words = plainWords(args.slice(start.length));
				return words?.length === 1 && !!words[0] && !words[0].startsWith("-");
			})
		)
			return true;
		return matchesShellCommand(plainWords(`momo ${args}`), POLICY.queries);
	}
	if (readOnlyCommand(cmd)) return true;
	const words = coordinatorWords(cmd);
	if (!words?.length || !fetchRefspecsOnlyRead(words)) return false;
	if (/^[a-z0-9 /_.\t-]+$/i.test(cmd) && POLICY.readCommands.includes(words[0])) return true;
	// These three queries also spell '-n 5' as '-5' or '-n5'.
	const compactLimit = words[0] === "head" || words[0] === "tail" || (words[0] === "git" && words[1] === "log");
	const options = compactLimit
		? words.flatMap(word => (/^-n?\d+$/.test(word) ? ["-n", word.replace(/^-n?/, "")] : [word]))
		: bundledLetters(words);
	return matchesShellCommand(options, POLICY.queries);
}
