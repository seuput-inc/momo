import { ompModuleFile } from "../omp-package";

/** The pi-natives grep surface the Files panel's content search uses (gitignore-aware, the agent's own engine). */
interface StockGrep {
	grep(options: {
		pattern: string;
		path: string;
		glob?: string;
		ignoreCase?: boolean;
		hidden?: boolean;
		gitignore?: boolean;
		maxCount?: number;
		maxColumns?: number;
		maxCountPerFile?: number;
		timeoutMs?: number;
	}): Promise<{
		matches: { path: string; lineNumber: number; line: string; column?: number }[];
		totalMatches: number;
		filesWithMatches: number;
		limitReached?: boolean;
	}>;
}

let natives: Promise<StockGrep> | null = null;
function stockGrep(): Promise<StockGrep> {
	natives ??= (async () => {
		const stock = await import(ompModuleFile("pi-natives"));
		if (typeof stock.grep !== "function") throw new Error("Installed omp has no native grep");
		return stock as StockGrep;
	})();
	return natives;
}

// The desktop no longer has a V8 callback. Keep the established diagnostics for common
// JavaScriptCore syntax errors, and pass through details we do not recognize.
const REGEXP_ERRORS: Record<string, string> = {
	"missing )": "Unterminated group",
	"missing terminating ] for character class": "Unterminated character class",
	"nothing to repeat": "Nothing to repeat",
	"unmatched parentheses": "Unmatched ')'",
	"range out of order in character class": "Range out of order in character class",
	"numbers out of order in {} quantifier": "numbers out of order in {} quantifier",
	"unrecognized character after (?": "Invalid group",
	"invalid group specifier name": "Invalid capture group name",
};

export const methods: Record<string, (params: unknown) => Promise<unknown>> = {
	/** The core supplies the complete, capped pi-natives options on this request. */
	"search.text": async params => {
		const options = params as Parameters<StockGrep["grep"]>[0];
		try {
			new RegExp(options.pattern);
		} catch (error) {
			const message = error instanceof Error ? error.message : String(error);
			const reason = message.replace(/^Invalid regular expression: /, "");
			const detail = REGEXP_ERRORS[reason];
			return { invalidRegex: detail ? `Invalid regular expression: /${options.pattern}/: ${detail}` : message };
		}
		const result = await (await stockGrep()).grep(options);
		return {
			matches: result.matches.map(match => ({
				path: match.path.split("\\").join("/"),
				line: match.lineNumber,
				text: match.line,
				...(match.column ? { column: match.column } : {}),
			})),
			totalMatches: result.totalMatches,
			files: result.filesWithMatches,
			limited: result.limitReached === true,
		};
	},
};
