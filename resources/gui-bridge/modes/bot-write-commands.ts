import { matchesShellCommand, plainWords, readOnlyCommand } from "../turn-scope";
import POLICY from "./bot-write-policy.json" with { type: "json" };

/** The command after Git's working-directory option. The invoked command keeps the original -C. */
export function coordinatorWords(command: string): string[] | undefined {
	const words = plainWords(command);
	return words?.[0] === "git" && words[1] === "-C" && words[2] ? ["git", ...words.slice(3)] : words;
}

export function coordinatorQueries(command: string): boolean {
	return !/[\r\n]/.test(command) && command.split(/&&|\|/).every(segment => coordinatorQuery(segment.trim()));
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
	if (!words?.length) return false;
	if (/^[a-z0-9 /_.\t-]+$/i.test(cmd) && POLICY.readCommands.includes(words[0])) return true;
	// These three queries also spell '-n 5' as '-5' or '-n5'.
	const compactLimit = words[0] === "head" || words[0] === "tail" || (words[0] === "git" && words[1] === "log");
	const options = compactLimit
		? words.flatMap(word => (/^-n?\d+$/.test(word) ? ["-n", word.replace(/^-n?/, "")] : [word]))
		: words;
	return matchesShellCommand(options, POLICY.queries);
}
