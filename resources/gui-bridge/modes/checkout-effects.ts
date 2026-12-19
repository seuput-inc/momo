/**
 * File changes and git commands visible to the shared-checkout guard. The parser follows literal paths, redirects,
 * nested shell commands and inline code. The checkout ledger decides which paths to claim and which steps to refuse.
 */
function slashes(value: string): string {
	return value.replace(/\\/g, "/");
}

/** Collapses `.`/`..`/`//`; an absolute result keeps its drive/root. Relative input is resolved against `base`. */
export function normalizePath(value: string, base: string): string {
	const raw = slashes(value);
	const joined = /^([a-zA-Z]:)?\//.test(raw) ? raw : `${slashes(base).replace(/\/+$/, "")}/${raw}`;
	const drive = /^[a-zA-Z]:/.test(joined) ? joined.slice(0, 2).toLowerCase() : "";
	const rest = drive ? joined.slice(2) : joined;
	const out: string[] = [];
	for (const part of rest.split("/")) {
		if (part === "" || part === ".") continue;
		if (part === "..") out.pop();
		else out.push(part);
	}
	return `${drive}/${out.join("/")}`;
}

/** Whether paths differ only by case on this platform's file systems (macOS and Windows fold case by default, Linux does not). */
export function foldsCase(platform: string = typeof process === "undefined" ? "linux" : process.platform): boolean {
	return platform === "win32" || platform === "darwin";
}

export function isInside(target: string, root: string, platform?: string): boolean {
	const fold = foldsCase(platform);
	const t = fold ? target.toLowerCase() : target;
	const r = fold ? root.replace(/\/+$/, "").toLowerCase() : root.replace(/\/+$/, "");
	return t === r || t.startsWith(`${r}/`);
}

export function hasGitSegment(path: string): boolean {
	return path.split("/").includes(".git");
}

const SCRATCH_PREFIXES = ["/dev/", "/tmp/", "/private/tmp/", "/var/folders/", "/private/var/folders/"];

export function isScratch(path: string): boolean {
	return SCRATCH_PREFIXES.some(prefix => path.startsWith(prefix)) || path === "/dev/null";
}

/** A literal path, or undefined for a home expansion, variable or command substitution. */
function resolveWord(word: string, cwd: string): string | undefined {
	if (word === "~" || word.startsWith("~/") || /^~[a-zA-Z]/.test(word) || /[$`]/.test(word)) return undefined;
	return normalizePath(word, cwd);
}

// ---------------------------------------------------------------------------------------------
// Shell parsing: a command line -> simple commands
// ---------------------------------------------------------------------------------------------

interface Simple {
	argv: string[];
	redirects: string[];
	/** The targets of `redirects` that append (`>>`): they keep the file's content. */
	appends?: string[];
	heredocs: string[];
}

const MAX_DEPTH = 6;
const OPERATOR_CHARS = new Set([" ", "\t", "\n", ";", "&", "|", "(", ")", "<", ">"]);

/** The end of the heredoc bodies that start at `from` (just after a newline): past each one's delimiter line. */
function skipHeredocBodies(src: string, from: number, docs: Array<{ delimiter: string; strip: boolean }>): number {
	let pos = from;
	for (const doc of docs) {
		while (pos < src.length) {
			let end = src.indexOf("\n", pos);
			if (end === -1) end = src.length;
			const line = src.slice(pos, end);
			pos = Math.min(end + 1, src.length);
			if ((doc.strip ? line.replace(/^\t+/, "") : line) === doc.delimiter) break;
		}
	}
	return pos;
}

/** The index of the `)` closing the `(` at `open`; quotes and heredoc text (an apostrophe in a commit message) never count. */
function matchParen(src: string, open: number): number {
	let depth = 0;
	const docs: Array<{ delimiter: string; strip: boolean }> = [];
	// `$(( 1 << 2 ))` shifts bits; it starts no heredoc.
	const arithmetic = src[open + 1] === "(";
	for (let i = open; i < src.length; i++) {
		const c = src[i];
		if (c === "\\") i++;
		else if (c === "'") {
			const end = src.indexOf("'", i + 1);
			if (end === -1) return src.length;
			i = end;
		} else if (c === '"') {
			for (i++; i < src.length && src[i] !== '"'; i++) if (src[i] === "\\") i++;
		} else if (!arithmetic && c === "<" && src[i + 1] === "<" && src[i + 2] !== "<") {
			const here = /^<<(-?)[ \t]*(?:'([^']*)'|"([^"]*)"|\\?([^\s;&|()<>'"]+))/.exec(src.slice(i, i + 256));
			if (here) {
				docs.push({ delimiter: here[2] ?? here[3] ?? here[4] ?? "", strip: here[1] === "-" });
				i += here[0].length - 1;
			} else i++;
		} else if (c === "\n" && docs.length > 0) i = skipHeredocBodies(src, i + 1, docs.splice(0)) - 1;
		else if (c === "(") depth++;
		else if (c === ")" && --depth === 0) return i;
	}
	return src.length;
}

function parseShell(src: string, depth: number): Simple[] {
	if (depth > MAX_DEPTH) return [];
	const out: Simple[] = [];
	let current: Simple = { argv: [], redirects: [], heredocs: [] };
	const pendingHeredocs: Array<{ delimiter: string; strip: boolean; target: Simple }> = [];
	let i = 0;
	const n = src.length;

	const endCommand = () => {
		if (current.argv.length > 0 || current.redirects.length > 0 || current.heredocs.length > 0) out.push(current);
		current = { argv: [], redirects: [], heredocs: [] };
	};
	const substitution = (inner: string) => {
		for (const nested of parseShell(inner, depth + 1)) out.push(nested);
	};

	const readWord = (): string => {
		let word = "";
		while (i < n) {
			const c = src[i];
			if (c === "\\") {
				if (src[i + 1] === "\n") {
					i += 2;
					continue;
				}
				word += src[i + 1] ?? "";
				i += 2;
				continue;
			}
			if (c === "'") {
				const end = src.indexOf("'", i + 1);
				const stop = end === -1 ? n : end;
				word += src.slice(i + 1, stop);
				i = stop + 1;
				continue;
			}
			if (c === '"') {
				i++;
				while (i < n && src[i] !== '"') {
					if (src[i] === "\\") {
						word += src[i + 1] ?? "";
						i += 2;
					} else if (src[i] === "$" && src[i + 1] === "(") {
						const end = matchParen(src, i + 1);
						substitution(src.slice(i + 2, end));
						word += "$()";
						i = end + 1;
					} else if (src[i] === "`") {
						const end = src.indexOf("`", i + 1);
						const stop = end === -1 ? n : end;
						substitution(src.slice(i + 1, stop));
						word += "$()";
						i = stop + 1;
					} else {
						word += src[i];
						i++;
					}
				}
				i++;
				continue;
			}
			if (c === "$" && src[i + 1] === "(") {
				const end = matchParen(src, i + 1);
				substitution(src.slice(i + 2, end));
				word += "$()";
				i = end + 1;
				continue;
			}
			if ((c === "<" || c === ">") && src[i + 1] === "(") {
				const end = matchParen(src, i + 1);
				substitution(src.slice(i + 2, end));
				word += "$()";
				i = end + 1;
				continue;
			}
			if (c === "`") {
				const end = src.indexOf("`", i + 1);
				const stop = end === -1 ? n : end;
				substitution(src.slice(i + 1, stop));
				word += "$()";
				i = stop + 1;
				continue;
			}
			if (OPERATOR_CHARS.has(c)) break;
			word += c;
			i++;
		}
		return word;
	};

	const readHeredocBodies = () => {
		for (const pending of pendingHeredocs.splice(0)) {
			const lines: string[] = [];
			while (i < n) {
				let end = src.indexOf("\n", i);
				if (end === -1) end = n;
				const line = src.slice(i, end);
				i = Math.min(end + 1, n);
				if ((pending.strip ? line.replace(/^\t+/, "") : line) === pending.delimiter) break;
				lines.push(line);
			}
			pending.target.heredocs.push(lines.join("\n"));
		}
	};

	while (i < n) {
		const c = src[i];
		if (c === " " || c === "\t") {
			i++;
			continue;
		}
		if (c === "\n") {
			i++;
			if (pendingHeredocs.length > 0) {
				// The heredoc belongs to the command of the line that just ended.
				endCommand();
				readHeredocBodies();
			} else endCommand();
			continue;
		}
		if (c === "#" && (i === 0 || /\s/.test(src[i - 1] ?? " ")) && current.argv.length === 0) {
			// A comment runs to the end of the line.
			while (i < n && src[i] !== "\n") i++;
			continue;
		}
		if (c === ";" || c === "(" || c === ")") {
			endCommand();
			i++;
			continue;
		}
		if (c === "&" && src[i + 1] !== ">") {
			endCommand();
			i += src[i + 1] === "&" ? 2 : 1;
			continue;
		}
		if (c === "|") {
			endCommand();
			i += src[i + 1] === "|" || src[i + 1] === "&" ? 2 : 1;
			continue;
		}
		if (c === "<" || c === ">" || c === "&") {
			// Redirection operator.
			let op = c;
			i++;
			if (c === "&") {
				op = "&>";
				i++;
			}
			while (i < n && (src[i] === ">" || src[i] === "<" || src[i] === "|" || src[i] === "&" || src[i] === "-")) {
				if (src[i] === "-" && op !== "<<") break;
				op += src[i];
				i++;
			}
			while (i < n && (src[i] === " " || src[i] === "\t")) i++;
			if (op === "<<" || op === "<<-") {
				const delimiter = readWord();
				pendingHeredocs.push({ delimiter, strip: op === "<<-", target: current });
				continue;
			}
			const target = readWord();
			if (op.endsWith("&") || op.includes(">&") || op.includes("<&")) {
				if (/^(\d+|-)$/.test(target)) continue;
			}
			if (op.startsWith(">") || op.startsWith("&>") || op.startsWith("<>")) {
				current.redirects.push(target);
				if (op.includes(">>")) current.appends = [...(current.appends ?? []), target];
			}
			continue;
		}
		const word = readWord();
		if (word === "" && i < n && !OPERATOR_CHARS.has(src[i])) i++;
		if (/^\d+$/.test(word) && (src[i] === ">" || src[i] === "<")) continue; // fd prefix of a redirection
		current.argv.push(word);
	}
	// Bodies of a heredoc whose line never ended are empty by definition.
	endCommand();
	return out;
}

// ---------------------------------------------------------------------------------------------
// Command rules
// ---------------------------------------------------------------------------------------------

type ChangeKind = "edit" | "replace" | "delete";

export interface FileEffect {
	/** As written by the file tool or inline code, relative to its working directory. */
	path: string;
	kind: ChangeKind;
}

interface Collector {
	git(git: GitInvocation): void;
	write(path: string): void;
	change(kind: ChangeKind, path: string): void;
	isDirectory?(path: string): boolean;
}

/** One `git` run a command line makes: where it runs (after `cd` and `-C`), its subcommand and the rest. */
export interface GitInvocation {
	cwd: string;
	sub: string;
	args: string[];
	/** What names the run in a refusal when it is not a `git` command (`patch -p1` is read like `git apply`). */
	label?: string;
}

/** What a command line does that another session in the checkout could feel: its git runs, the files it redirects output into, and the files it changes. */
export interface ShellEffects {
	git: GitInvocation[];
	/** Absolute targets of `>`, `>|`, `&>` (a target naming a variable or `~` is left out: it cannot be resolved here); `>>` appends are in `edits`. */
	writes: string[];
	/** Files a command changes in place or appends to (`>>`, `tee -a`, `sed -i`, `perl -i`, `patch`, a formatter naming the file), same spelling and limits as `writes`. */
	edits: string[];
	/** Files a command replaces whole (`cp`/`install`/`rsync` destination, `mv` destination, `tee`, `dd of=`, `truncate`, `curl -o`, `wget -O`, `ln -f`). `touch`, `mkdir`, `chmod` change no content and are in no list. A glob (a formatter run on a folder) is listed as one. */
	replaces: string[];
	/** Files a command removes (`rm`, `unlink`, `rmdir`, `shred`, `trash`, a `mv` source, `find … -delete`, `rsync --delete`'s destination). A target the command line cannot name (xargs input, `$(…)`) is the folder it runs in, as a glob. */
	deletes: string[];
}

const RESERVED = new Set([
	"if",
	"then",
	"else",
	"elif",
	"fi",
	"do",
	"done",
	"while",
	"until",
	"!",
	"{",
	"}",
	"time",
	"case",
	"esac",
	"for",
	"in",
	"select",
	"coproc",
]);
const SHELLS = new Set(["sh", "bash", "zsh", "dash", "ksh", "fish"]);
const INTERPRETERS = new Set([
	"python",
	"python3",
	"node",
	"bun",
	"deno",
	"perl",
	"ruby",
	"php",
	"osascript",
	"pwsh",
	"powershell",
	"lua",
	"tsx",
	"ts-node",
]);
const ENV_ASSIGN = /^[A-Za-z_][A-Za-z0-9_]*=/;

const GIT_VALUE_GLOBALS = new Set([
	"-C",
	"-c",
	"--git-dir",
	"--work-tree",
	"--namespace",
	"--super-prefix",
	"--config-env",
	"--exec-path",
]);

function parseGit(argv: string[], cwd: string): GitInvocation {
	let index = 1;
	let at = cwd;
	let folder = cwd;
	for (; index < argv.length; index++) {
		const word = argv[index];
		if (!word.startsWith("-")) break;
		const [flag, inline] = word.startsWith("--")
			? (word.split(/=(.*)/s, 2) as [string, string | undefined])
			: [word, undefined];
		if (flag === "-C") {
			const value = argv[++index] ?? "";
			const here = /^\$(PWD|\{PWD\})$/.test(value);
			at = here ? at : normalizePath(value, at);
			folder = !here && /[$`~]/.test(value) ? "\u0000unresolvable" : at;
		} else if (GIT_VALUE_GLOBALS.has(flag) && inline === undefined) index++;
	}
	return { cwd: folder, sub: argv[index] ?? "", args: argv.slice(index + 1) };
}

const DELETERS = new Set(["rm", "rmdir", "unlink", "shred", "trash", "srm"]);
const COPIERS = new Set(["cp", "rsync", "install", "ln", "mv"]);

/** Arguments that are no flag and no value of a flag `valued` names (a flag whose value is the next word); all after `--`. */
function nonFlagArgs(args: string[], valued: (flag: string) => boolean = () => false): string[] {
	const out: string[] = [];
	let afterDashes = false;
	for (let index = 0; index < args.length; index++) {
		const arg = args[index];
		if (!afterDashes && arg === "--") afterDashes = true;
		else if (!afterDashes && arg.startsWith("-")) {
			if (valued(arg)) index++;
		} else out.push(arg);
	}
	return out;
}

const PATCH_VALUED = ["-i", "--input", "-d", "--directory", "-p", "--strip", "-r", "--reject-file", "-o", "--output"];
const TRUNCATE_VALUED = ["-s", "--size", "-r", "--reference"];
/** `sed`/`perl` flags that take the script (or script file) as the next word. */
const takesScript = (flag: string) =>
	flag === "-f" || flag === "--file" || flag === "--expression" || /^-[a-hj-zA-Z]*e$/.test(flag);

/** One path a writing command names: how it changes it, and for a copy or move, the sources that land in it when it is a directory. */
interface WriterTarget {
	word: string;
	kind: ChangeKind;
	from?: string[];
	/** The flag `-t` named it: a directory whatever the file system says. */
	directory?: boolean;
}

/** A copy or move's sources and destination: the last word, or the value of `-t`/`--target-directory`. */
function destinationOf(args: string[]): { sources: string[]; dest?: string; directory: boolean } {
	const rest = nonFlagArgs(args);
	const flag = args.findIndex(arg => arg === "-t" || arg === "--target-directory");
	const joined = args.find(arg => arg.startsWith("--target-directory="))?.slice("--target-directory=".length);
	const named = joined ?? (flag >= 0 ? args[flag + 1] : undefined);
	if (named === undefined) return { sources: rest.slice(0, -1), dest: rest.at(-1), directory: false };
	const own = joined === undefined ? rest.indexOf(named) : -1;
	return { sources: rest.filter((_, index) => index !== own), dest: named, directory: true };
}

const FIND_PREDICATE_VALUES = ["-name", "-iname"];

/** What a `find` line walks: its start folders, the `-name` patterns it narrows to, and what it writes or removes. */
function findScope(args: string[]): { scoped: string[]; deleting: boolean; printed: string[] } {
	const roots: string[] = [];
	for (const arg of args) {
		if (arg.startsWith("-") || arg === "(" || arg === "!") break;
		roots.push(arg);
	}
	if (roots.length === 0) roots.push(".");
	const names: string[] = [];
	const printed: string[] = [];
	for (let k = 0; k < args.length; k++) {
		if (FIND_PREDICATE_VALUES.includes(args[k]) && args[k + 1] !== undefined) names.push(args[k + 1]);
		if (/^-(fprint0?|fprintf|fls)$/.test(args[k]) && args[k + 1] !== undefined) printed.push(args[k + 1]);
	}
	const scoped =
		names.length === 0 ? roots : roots.flatMap(root => names.map(name => `${root.replace(/\/+$/, "")}/**/${name}`));
	return { scoped, deleting: args.some(arg => arg === "-delete"), printed };
}

/** How each writing command changes the files it names. */
function writerTargets(name: string, argv: string[]): WriterTarget[] {
	const args = argv.slice(1);
	const all = (kind: ChangeKind, words: string[]): WriterTarget[] => words.map(word => ({ word, kind }));
	if (DELETERS.has(name)) return all("delete", nonFlagArgs(args));
	if (COPIERS.has(name)) {
		const { sources, dest, directory } = destinationOf(args);
		const targets = name === "mv" ? all("delete", sources) : [];
		if (dest === undefined) return targets;
		// Without -f, ln fails on an existing file.
		if (name === "ln" && !args.some(arg => arg === "--force" || /^-[a-zA-Z]*f[a-zA-Z]*$/.test(arg))) return [];
		targets.push({ word: dest, kind: "replace", from: sources, directory });
		if (name === "rsync" && args.some(arg => /^--(delete|del)(-[a-z]+)?(=.*)?$/.test(arg)))
			targets.push({ word: dest, kind: "delete" });
		return targets;
	}
	if (name === "patch") {
		const output = args.findIndex(arg => arg === "-o" || arg === "--output");
		return [
			...all("edit", nonFlagArgs(args, flag => PATCH_VALUED.includes(flag)).slice(0, 1)),
			...all("replace", output >= 0 && args[output + 1] ? [args[output + 1]] : []),
		];
	}
	if (name === "tee" || name === "sponge" || name === "truncate") {
		const valued = name === "truncate" ? (flag: string) => TRUNCATE_VALUED.includes(flag) : undefined;
		// `tee -a` keeps what the file holds.
		const appending = name === "tee" && args.some(arg => arg === "--append" || /^-[a-zA-Z]*a[a-zA-Z]*$/.test(arg));
		return all(appending ? "edit" : "replace", nonFlagArgs(args, valued));
	}
	if (name === "dd")
		return all(
			"replace",
			args.filter(arg => arg.startsWith("of=")).map(arg => arg.slice(3)),
		);
	if (name === "sed" || name === "perl") {
		if (!args.some(arg => /^-[a-zA-Z]*i/.test(arg) || arg.startsWith("--in-place"))) return [];
		const scripted = args.some(arg => takesScript(arg) || /^--(expression|file)=/.test(arg));
		const words = nonFlagArgs(args, takesScript).filter(word => word !== "");
		return all("edit", scripted ? words : words.slice(1));
	}
	if (name === "curl" || name === "wget") {
		const targets: WriterTarget[] = [];
		for (let k = 0; k < args.length; k++) {
			const output = name === "wget" ? args[k] === "-O" : args[k] === "-o" || args[k] === "--output";
			if (output) targets.push({ word: args[k + 1] ?? "", kind: "replace" });
		}
		return targets;
	}
	if (name === "find") {
		const scope = findScope(args);
		return [...(scope.deleting ? all("delete", scope.scoped) : []), ...all("replace", scope.printed)];
	}
	return [];
}

/** A target word with its command substitutions read as unknown names: `*` inside a word, and for a delete a leading one is "anything below here". Undefined when nothing can be said of it. */
function substituted(word: string, kind: ChangeKind): string | undefined {
	if (!word.includes("$()")) return word;
	if (word.startsWith("$()")) return kind === "delete" ? "**" : undefined;
	return word.replaceAll("$()", "*");
}

/** Hands every content change of a writing command to the shell-effect collector, each path resolved from `cwd`. */
function collectChanges(name: string, argv: string[], cwd: string, collect: Collector): void {
	for (const target of writerTargets(name, argv)) {
		if (target.word === "") continue;
		const word = substituted(target.word, target.kind);
		if (word === undefined) continue;
		const resolved = resolveWord(word, cwd);
		if (!resolved) continue;
		const directory =
			target.from !== undefined &&
			(target.directory === true || word.endsWith("/") || collect.isDirectory?.(resolved) === true);
		if (!directory) {
			collect.change(target.kind, resolved);
			continue;
		}
		// A copy or move into a directory lands each source under its own name.
		for (const source of target.from ?? []) {
			const base = source.replace(/\/+$/, "").split("/").pop();
			if (base && base !== "." && base !== ".." && !/[$`]/.test(base))
				collect.change(target.kind, normalizePath(base, resolved));
		}
	}
}

// ---------------------------------------------------------------------------------------------
// What formatters, package managers, `patch` and inline interpreter code change
// ---------------------------------------------------------------------------------------------

const hasFlagNamed = (args: string[], flags: readonly string[]) =>
	args.some(arg => flags.includes(arg.split("=", 1)[0]));

interface Formatter {
	/** Whether this run rewrites files (most formatters only report with `--check`). */
	writes(args: string[]): boolean;
	/** Flags that take the next word as their value. */
	valued?: readonly string[];
	/** Subcommand words before the targets (`biome format`, `ruff check`). */
	skip?: number;
}

/** The formatters and fixers a session runs over files: measured, a shared formatter rewrote the other session's files every time. */
const FORMATTERS: Record<string, Formatter> = {
	prettier: {
		writes: args => hasFlagNamed(args, ["--write", "-w"]),
		valued: [
			"--config",
			"--ignore-path",
			"--parser",
			"--plugin",
			"--log-level",
			"--cache-location",
			"--stdin-filepath",
		],
	},
	biome: {
		skip: 1,
		writes: args =>
			["format", "check", "lint"].includes(args[0] ?? "") &&
			hasFlagNamed(args, ["--write", "--fix", "--apply", "--apply-unsafe", "--fix-unsafe"]),
		valued: ["--config-path", "--log-level", "--files-max-size"],
	},
	eslint: {
		writes: args => hasFlagNamed(args, ["--fix"]),
		valued: [
			"-c",
			"--config",
			"--ext",
			"--rulesdir",
			"--parser",
			"--plugin",
			"--ignore-path",
			"-f",
			"--format",
			"-o",
			"--output-file",
		],
	},
	oxlint: { writes: args => hasFlagNamed(args, ["--fix", "--fix-suggestions"]) },
	ruff: {
		skip: 1,
		writes: args =>
			(args[0] === "format" && !hasFlagNamed(args, ["--check", "--diff"])) ||
			(args[0] === "check" && hasFlagNamed(args, ["--fix", "--unsafe-fixes"])),
		valued: [
			"--config",
			"--select",
			"--ignore",
			"--exclude",
			"--extend-exclude",
			"--target-version",
			"--line-length",
		],
	},
	black: {
		writes: args => !hasFlagNamed(args, ["--check", "--diff"]),
		valued: [
			"-l",
			"--line-length",
			"-t",
			"--target-version",
			"--config",
			"--include",
			"--exclude",
			"--extend-exclude",
		],
	},
	isort: {
		writes: args => !hasFlagNamed(args, ["--check", "--check-only", "-c", "--diff"]),
		valued: ["--profile", "--settings-path", "-l", "--line-length"],
	},
	autopep8: { writes: args => hasFlagNamed(args, ["-i", "--in-place"]) },
	gofmt: { writes: args => hasFlagNamed(args, ["-w"]) },
	goimports: { writes: args => hasFlagNamed(args, ["-w"]) },
	shfmt: { writes: args => hasFlagNamed(args, ["-w"]) },
	rustfmt: { writes: args => !hasFlagNamed(args, ["--check"]), valued: ["--edition", "--config-path", "--config"] },
	stylua: { writes: args => !hasFlagNamed(args, ["--check"]), valued: ["--config-path", "-f"] },
	"clang-format": { writes: args => hasFlagNamed(args, ["-i"]), valued: ["-style", "--style"] },
	swiftformat: { writes: args => !hasFlagNamed(args, ["--lint", "--dryrun"]) },
	dprint: { skip: 1, writes: args => args[0] === "fmt" },
	deno: { skip: 1, writes: args => args[0] === "fmt" && !hasFlagNamed(args, ["--check"]) },
	cargo: {
		skip: 1,
		writes: args =>
			(args[0] === "fmt" && !hasFlagNamed(args, ["--check"])) ||
			(args[0] === "clippy" && hasFlagNamed(args, ["--fix"])),
	},
};

/** The command a package runner (`npx`, `bunx`, `pnpm dlx`, `npm exec`, `bun x`) starts, or undefined for any other command. */
function runnerCommand(name: string, argv: string[]): string[] | undefined {
	const rest = argv.slice(1);
	let words: string[];
	if (name === "npx" || name === "bunx" || name === "pnpx") words = rest;
	else if ((name === "pnpm" || name === "yarn") && (rest[0] === "dlx" || rest[0] === "exec")) words = rest.slice(1);
	else if (name === "npm" && rest[0] === "exec") words = rest.slice(1);
	else if (name === "bun" && rest[0] === "x") words = rest.slice(1);
	else return undefined;
	let at = 0;
	while (at < words.length && words[at].startsWith("-")) at += words[at] === "-p" || words[at] === "--package" ? 2 : 1;
	if (words[at] === "--") at++;
	return words.slice(at);
}

const PM_LOCKFILES: Record<string, string> = {
	bun: "bun.lock",
	npm: "package-lock.json",
	pnpm: "pnpm-lock.yaml",
	yarn: "yarn.lock",
};
const PM_CHANGING = /^(add|remove|rm|uninstall|un|install|i|update|upgrade|up|link|unlink|version|dedupe|prune)$/;

/** Files the shell-effect collector learns of from commands whose paths are not plain arguments. */
function collectToolEffects(name: string, argv: string[], cwd: string, collect: Collector): void {
	const args = argv.slice(1);
	const runner = runnerCommand(name, argv);
	if (runner && runner.length > 0) {
		collectToolEffects(runner[0].split("/").pop() ?? runner[0], runner, cwd, collect);
		return;
	}
	if (name === "patch") {
		// Which files a patch changes is in the patch, which this reads no further than its name: read it like `git apply`.
		const dry = hasFlagNamed(args, ["--dry-run", "-C", "--check"]);
		if (!dry && nonFlagArgs(args, flag => PATCH_VALUED.includes(flag)).length === 0)
			collect.git({ cwd, sub: "apply", args: [], label: "patch" });
		return;
	}
	const formatter = FORMATTERS[name];
	if (formatter?.writes(args)) {
		const targets = nonFlagArgs(args.slice(formatter.skip ?? 0), flag => formatter.valued?.includes(flag) === true);
		for (const word of targets.length > 0 ? targets : ["."]) {
			const resolved = resolveWord(word, cwd);
			if (!resolved) continue;
			// A glob, a folder or `.` names more than one file: the whole run is a rewrite of what is below it.
			const glob = /[*?[]/.test(word);
			if (!glob && !word.endsWith("/") && word !== "." && collect.isDirectory?.(resolved) !== true)
				collect.change("edit", resolved);
			else collect.change("replace", glob ? resolved : `${resolved.replace(/\/$/, "")}/**`);
		}
		return;
	}
	const lockfile = PM_LOCKFILES[name];
	if (lockfile) {
		const verb = args.find(arg => !arg.startsWith("-")) ?? (name === "yarn" ? "install" : "");
		if (PM_CHANGING.test(verb) && !hasFlagNamed(args, ["-g", "--global", "--frozen-lockfile", "--dry-run"]))
			for (const file of ["package.json", lockfile]) collect.change("edit", normalizePath(file, cwd));
	}
}

/** A string literal's text, in any of its three quote styles. */
const LITERAL = "(?:'([^'\\n]+)'|\"([^\"\\n]+)\"|`([^`\\n]+)`)";
const literalOf = (match: RegExpMatchArray, at = 1): string | undefined => match[at] ?? match[at + 1] ?? match[at + 2];

/**
 * The files inline interpreter code (`python3 -c`, `node -e`, a `bun -e` heredoc, the `eval` tool's cells) visibly
 * writes or removes: a literal path handed to the usual file functions. Names built at run time are not seen (a known
 * limit). `helpers` also reads the `eval` tool's own `write(path, content)`.
 */
export function inlineCodeEffects(code: string, helpers = false): FileEffect[] {
	const found: FileEffect[] = [];
	const add = (kind: ChangeKind, path: string | undefined) => {
		if (path && !path.includes("${") && !found.some(item => item.kind === kind && item.path === path))
			found.push({ kind, path });
	};
	for (const match of code.matchAll(
		new RegExp(`\\bopen\\(\\s*${LITERAL}\\s*,\\s*(?:mode\\s*=\\s*)?['"]([^'"]*)['"]`, "g"),
	)) {
		const mode = match[4] ?? "";
		add(/[wx]/.test(mode) ? "replace" : "edit", /[wxa+]/.test(mode) ? literalOf(match) : undefined);
	}
	for (const match of code.matchAll(
		new RegExp(`\\bopen\\(\\s*${LITERAL}[^)\\n]*?mode\\s*=\\s*['"]([^'"]*)['"]`, "g"),
	)) {
		const mode = match[4] ?? "";
		add(/[wx]/.test(mode) ? "replace" : "edit", /[wxa+]/.test(mode) ? literalOf(match) : undefined);
	}
	for (const match of code.matchAll(
		new RegExp(`\\bPath\\(\\s*${LITERAL}\\s*\\)\\.(write_text|write_bytes|unlink)`, "g"),
	))
		add(match[4] === "unlink" ? "delete" : "replace", literalOf(match));
	for (const match of code.matchAll(
		new RegExp(`\\b(?:os\\.(?:remove|unlink|rmdir)|shutil\\.rmtree)\\(\\s*${LITERAL}`, "g"),
	))
		add("delete", literalOf(match));
	for (const match of code.matchAll(new RegExp(`\\bshutil\\.move\\(\\s*${LITERAL}\\s*,\\s*${LITERAL}`, "g"))) {
		add("delete", literalOf(match));
		add("replace", literalOf(match, 4));
	}
	for (const match of code.matchAll(
		new RegExp(`\\bshutil\\.(?:copy|copy2|copyfile|copytree)\\(\\s*[^,()\\n]+,\\s*${LITERAL}`, "g"),
	))
		add("replace", literalOf(match));
	for (const match of code.matchAll(
		new RegExp(`\\b(?:writeFileSync|writeFile|createWriteStream)\\(\\s*${LITERAL}`, "g"),
	))
		add("replace", literalOf(match));
	for (const match of code.matchAll(new RegExp(`\\bBun\\.write\\(\\s*${LITERAL}`, "g")))
		add("replace", literalOf(match));
	for (const match of code.matchAll(new RegExp(`\\b(?:appendFileSync|appendFile)\\(\\s*${LITERAL}`, "g")))
		add("edit", literalOf(match));
	for (const match of code.matchAll(
		new RegExp(`\\b(?:rmSync|unlinkSync|rmdirSync|(?:fs|fsp|promises)\\.(?:rm|unlink|rmdir))\\(\\s*${LITERAL}`, "g"),
	))
		add("delete", literalOf(match));
	for (const match of code.matchAll(new RegExp(`\\brenameSync\\(\\s*${LITERAL}\\s*,\\s*${LITERAL}`, "g"))) {
		add("delete", literalOf(match));
		add("replace", literalOf(match, 4));
	}
	for (const match of code.matchAll(
		new RegExp(`\\b(?:copyFileSync|copyFile|cpSync)\\(\\s*[^,()\\n]+,\\s*${LITERAL}`, "g"),
	))
		add("replace", literalOf(match));
	if (helpers)
		for (const match of code.matchAll(new RegExp(`(?:^|[^.\\w])write\\(\\s*${LITERAL}`, "gm")))
			add("replace", literalOf(match));
	return found;
}

/** Strip env assignments and wrapper commands. Treat the unknown input to xargs as a substitution. */
function unwrap(argv: string[]): string[] {
	const words = [...argv];
	let xargs = false;
	for (let guard = 0; guard < 16; guard++) {
		while (words.length > 0 && RESERVED.has(words[0])) words.shift();
		while (words.length > 0 && ENV_ASSIGN.test(words[0])) words.shift();
		const head = words[0]?.split("/").pop() ?? "";
		if (head === "sudo" || head === "doas" || head === "su") {
			if (head === "su") {
				const at = words.findIndex(word => word === "-c" || word === "--command");
				const script = at >= 0 ? words[at + 1] : undefined;
				words.splice(0, words.length, ...(script === undefined ? [] : ["sh", "-c", script]));
			} else {
				words.shift();
				while (words.length > 0 && words[0].startsWith("-")) {
					const flag = words.shift() as string;
					if (/^-[ughCprtTUD]$/.test(flag)) words.shift();
				}
			}
			continue;
		}
		if (head === "env") {
			words.shift();
			while (words.length > 0 && (words[0].startsWith("-") || ENV_ASSIGN.test(words[0]))) {
				const flag = words.shift() as string;
				if (flag === "-u" || flag === "-C" || flag === "-S") words.shift();
			}
			continue;
		}
		if (
			[
				"command",
				"builtin",
				"exec",
				"nohup",
				"setsid",
				"caffeinate",
				"stdbuf",
				"ionice",
				"chronic",
				"unbuffer",
			].includes(head)
		) {
			words.shift();
			while (words.length > 0 && words[0].startsWith("-")) words.shift();
			continue;
		}
		if (head === "nice") {
			words.shift();
			while (words.length > 0 && words[0].startsWith("-")) {
				const flag = words.shift() as string;
				if (flag === "-n") words.shift();
			}
			continue;
		}
		if (head === "timeout") {
			words.shift();
			while (words.length > 0 && words[0].startsWith("-")) {
				const flag = words.shift() as string;
				if (flag === "-s" || flag === "-k") words.shift();
			}
			words.shift();
			continue;
		}
		if (head === "xargs") {
			xargs = true;
			words.shift();
			while (words.length > 0 && words[0].startsWith("-")) {
				const flag = words.shift() as string;
				if (/^-[IniPLdEsa]$/.test(flag)) words.shift();
			}
			continue;
		}
		if (head === "watch") {
			words.shift();
			while (words.length > 0 && words[0].startsWith("-")) {
				const flag = words.shift() as string;
				if (flag === "-n" || flag === "-d") words.shift();
			}
			continue;
		}
		break;
	}
	if (xargs) words.push("$()");
	return words;
}

function analyzeSimple(cmd: Simple, collect: Collector, state: { cwd: string }, depth: number): void {
	for (const target of cmd.redirects) {
		const resolved = resolveWord(target, state.cwd);
		if (!resolved) continue;
		// `>>` keeps what the file holds.
		if (cmd.appends?.includes(target)) collect.change("edit", resolved);
		else collect.write(resolved);
	}
	const argv = unwrap(cmd.argv);
	if (!argv.length) return;
	const name = argv[0].split("/").pop() ?? argv[0];
	const heredoc = cmd.heredocs.join("\n");

	if (name === "cd" || name === "pushd") {
		const target = argv[1] ?? "~";
		state.cwd = resolveWord(target, state.cwd) ?? "\u0000unresolvable";
		return;
	}
	if (SHELLS.has(name)) {
		const flagIndex = argv.findIndex(arg => /^-[a-zA-Z]*c[a-zA-Z]*$/.test(arg));
		if (flagIndex >= 0 && argv[flagIndex + 1] !== undefined)
			return analyzeScript(argv[flagIndex + 1], collect, state, depth + 1);
		if (heredoc) return analyzeScript(heredoc, collect, state, depth + 1);
		return;
	}
	if (name === "eval") return analyzeScript(argv.slice(1).join(" "), collect, state, depth + 1);
	if (INTERPRETERS.has(name) || /^python[\d.]+$/.test(name)) {
		for (const change of inlineCodeEffects([heredoc, ...argv.slice(1)].filter(Boolean).join("\n"))) {
			const resolved = resolveWord(change.path, state.cwd);
			if (resolved) collect.change(change.kind, resolved);
		}
	}
	if (name === "git") {
		collect.git(parseGit(argv, state.cwd));
		return;
	}
	if (name === "find") {
		const exec = argv.findIndex(arg => arg === "-exec" || arg === "-execdir" || arg === "-ok");
		if (exec >= 0) {
			const end = argv.findIndex((arg, k) => k > exec && (arg === ";" || arg === "+" || arg === "\\;"));
			const inner = argv.slice(exec + 1, end === -1 ? undefined : end);
			for (const target of findScope(argv.slice(1)).scoped) {
				const run = inner.map(word => word.replaceAll("{}", target));
				analyzeSimple({ argv: run, redirects: [], heredocs: [] }, collect, { cwd: state.cwd }, depth + 1);
			}
		}
	}
	collectToolEffects(name, argv, state.cwd, collect);
	collectChanges(name, argv, state.cwd, collect);
}

function analyzeScript(src: string, collect: Collector, state: { cwd: string }, depth: number): void {
	for (const cmd of parseShell(src, depth)) analyzeSimple(cmd, collect, state, depth);
}

/**
 * Every `git` run, output redirect and file change in a shell command line, including nested commands (quotes,
 * `cd`, `sh -c`, `eval`, wrappers such as `env`/`xargs`/`timeout`, `find -exec`). A `cd` it cannot resolve leaves a
 * git run's `cwd` as "\u0000unresolvable". A path of a file change is listed as resolved from the command's
 * directory, a glob left as written; `isDirectory` tells a copy or move whose destination is a directory from one
 * onto a file (a trailing slash or `-t` already do).
 */
export function shellEffects(command: string, cwd: string, isDirectory?: (path: string) => boolean): ShellEffects {
	const found: ShellEffects = { git: [], writes: [], edits: [], replaces: [], deletes: [] };
	const collect: Collector = {
		git: (git: GitInvocation) => found.git.push(git),
		write: (path: string) => found.writes.push(path),
		change: (kind, path) => found[`${kind}s`].push(path),
		isDirectory,
	};
	analyzeScript(command, collect, { cwd: normalizePath(cwd, "/") }, 0);
	return found;
}

// ---------------------------------------------------------------------------------------------
// Tool-level rules
// ---------------------------------------------------------------------------------------------

const FILE_TOOLS = new Set(["write", "edit", "ast_edit", "notebook", "lsp"]);
const PATH_KEYS = [
	"path",
	"file",
	"file_path",
	"filePath",
	"notebook_path",
	"notebookPath",
	"target",
	"dest",
	"destination",
	"glob",
];
const PATH_LIST_KEYS = ["paths", "files"];

function collectPaths(input: unknown): string[] {
	const found: string[] = [];
	if (typeof input !== "object" || input === null) return found;
	const record = input as Record<string, unknown>;
	for (const key of PATH_KEYS) if (typeof record[key] === "string") found.push(record[key] as string);
	for (const key of PATH_LIST_KEYS)
		if (Array.isArray(record[key]))
			for (const item of record[key] as unknown[]) if (typeof item === "string") found.push(item);
	for (const value of Object.values(record)) {
		if (typeof value !== "string" || value.length < 4) continue;
		for (const match of value.matchAll(/^\[([^\]#\n]+)#[0-9A-Fa-f]{2,8}\]/gm)) found.push(match[1]);
		for (const match of value.matchAll(/^\*\*\* (?:Add|Update|Delete) File:\s*(.+)$/gm)) found.push(match[1].trim());
		for (const match of value.matchAll(/^\+\+\+ (?:b\/)?(\S+)/gm)) found.push(match[1]);
		for (const match of value.matchAll(/^MV\s+(\S+)\s*$/gm)) found.push(match[1].replace(/^["']|["']$/g, ""));
	}
	return found;
}

/**
 * The paths a file-changing tool call (`write`, `edit` in any mode incl. its `apply_patch` form, `ast_edit`, `notebook`,
 * `lsp`) names, as written, including the destination of a rename; none for any other tool and for an `lsp` action
 * that only reads. Stock's `tool_call` hook always names the tool by its registered name (`edit`), never by the wire
 * name `apply_patch` a provider may see, so no second name is listed.
 */
function fileToolPaths(toolName: string, input: unknown): string[] {
	if (!FILE_TOOLS.has(toolName)) return [];
	const record = typeof input === "object" && input !== null ? (input as Record<string, unknown>) : {};
	if (toolName === "lsp") {
		// `rename` and `rename_file` apply unless `apply` is false; `code_actions` only with `apply` true; the rest read.
		const action = record.action;
		const changes =
			action === "rename" || action === "rename_file"
				? record.apply !== false
				: action === "code_actions" && record.apply === true;
		if (!changes) return [];
		const destination = action === "rename_file" && typeof record.new_name === "string" ? [record.new_name] : [];
		return [...collectPaths(input), ...destination];
	}
	const renamed: string[] = [];
	if (Array.isArray(record.edits))
		for (const edit of record.edits) {
			const rename = typeof edit === "object" && edit !== null && "rename" in edit ? edit.rename : undefined;
			if (typeof rename === "string") renamed.push(rename);
		}
	for (const value of Object.values(record))
		if (typeof value === "string")
			for (const match of value.matchAll(/^\*\*\* Move to:\s*(.+)$/gm)) renamed.push(match[1].trim());
	return [...collectPaths(input), ...renamed];
}

const EFFECT_RANK = { edit: 0, replace: 1, delete: 2 } as const;

/**
 * `fileToolPaths` with what the call does to each path, so the guard can tell the edit tool's `delete`, hashline `REM`,
 * a patch's `*** Delete File:` and the source of a move (removals) and a rename or `*** Move to:` onto a file (a whole
 * replacement) from a line edit. A path named twice keeps the strongest effect.
 */
export function fileToolEffects(toolName: string, input: unknown): FileEffect[] {
	const named = fileToolPaths(toolName, input);
	if (named.length === 0) return [];
	const record = typeof input === "object" && input !== null ? (input as Record<string, unknown>) : {};
	const kinds = new Map<string, ChangeKind>(named.map(path => [path, toolName === "write" ? "replace" : "edit"]));
	const mark = (path: string | undefined, kind: ChangeKind) => {
		if (path !== undefined && EFFECT_RANK[kind] > EFFECT_RANK[kinds.get(path) ?? "edit"]) kinds.set(path, kind);
	};
	const target = typeof record.path === "string" ? record.path : undefined;
	if (Array.isArray(record.edits))
		for (const edit of record.edits) {
			if (typeof edit !== "object" || edit === null) continue;
			const { op, rename } = edit as { op?: unknown; rename?: unknown };
			if (op === "delete") mark(target, "delete");
			else if (op === "create") mark(target, "replace");
			if (typeof rename === "string") {
				mark(target, "delete");
				mark(rename, "replace");
			}
		}
	if (toolName === "lsp" && record.action === "rename_file") {
		mark(typeof record.file === "string" ? record.file : undefined, "delete");
		mark(typeof record.new_name === "string" ? record.new_name : undefined, "replace");
	}
	for (const value of Object.values(record)) {
		if (typeof value !== "string") continue;
		let current: string | undefined;
		for (const line of value.split("\n")) {
			const header = /^\[([^\]#\n]+)#[0-9A-Fa-f]{2,8}\]/.exec(line);
			const patch = /^\*\*\* (Update|Add|Delete) File:\s*(.+)$/.exec(line);
			const moved = /^\*\*\* Move to:\s*(.+)$/.exec(line);
			const hashMove = /^MV\s+(\S+)\s*$/.exec(line);
			if (header) current = header[1];
			else if (patch) {
				current = patch[2].trim();
				if (patch[1] === "Delete") mark(current, "delete");
				else if (patch[1] === "Add") mark(current, "replace");
			} else if (moved) {
				mark(current, "delete");
				mark(moved[1].trim(), "replace");
			} else if (/^REM\s*$/.test(line)) mark(current, "delete");
			else if (hashMove) {
				mark(current, "delete");
				mark(hashMove[1].replace(/^["']|["']$/g, ""), "replace");
			}
		}
	}
	return [...kinds].map(([path, kind]) => ({ path, kind }));
}
