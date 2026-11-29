/**
 * The Autopilot hard limits as pure rules, shared by three callers: the bridge's `tool_call` guard
 * (autopilot.ts), main's approver (a remaining approval card is Denied when its text violates a ban)
 * and main's post-cycle audit. It imports only dependency-free contracts (main imports this file directly).
 *
 * What it reads is the tool call itself: `bash` is split into simple commands (quotes, `$(...)`,
 * backticks, `sh -c`, heredocs, `env`/`xargs`/`find -exec` wrappers) and each one is classified;
 * file tools are path-checked; the `github` tool is allow-listed by operation.
 *
 * Known limits (the audit in main is the required second defence): obfuscation a tokenizer cannot see
 * (variables holding a command, `eval` of a built string, inline code of an interpreter beyond the
 * banned phrases we scan for, shell aliases/functions defined elsewhere, symlinks out of the worktree).
 */
import type { AutopilotShipLevel } from "./autopilot-contracts";
import { AGENT_DESKTOP_TOOL_PREFIX } from "./computer-use-contracts";

export interface GuardInput {
	/** The hook's tool name, without any prefix (`bash`, `edit`, `github`, ...). */
	toolName: string;
	input: unknown;
	/** The worktree root the run (or the child) lives in. */
	root: string;
	shipLevel: AutopilotShipLevel;
	/** A verified `ship release` request or a due release: the release scope is open for this turn. */
	oneShotRelease: boolean;
	role: "parent" | "child";
	/** The configured remote NAME (default `origin`). */
	remote?: string;
	/** The default branch a release pushes `HEAD:<it>` to (default `main`). */
	defaultBranch?: string;
}

export interface GuardDecision {
	block: boolean;
	reason?: string;
}

export interface BanScanOptions {
	/** Without a root the path checks are skipped (an approver card carries no worktree). */
	root?: string;
	shipLevel?: AutopilotShipLevel;
	oneShotRelease?: boolean;
	role?: "parent" | "child";
	remote?: string;
	defaultBranch?: string;
}

const ALLOW: GuardDecision = { block: false };

function deny(reason: string): GuardDecision {
	return { block: true, reason: `Blocked by autopilot: ${reason}. Record a follow-up and pick another item.` };
}

// ---------------------------------------------------------------------------------------------
// Paths
// ---------------------------------------------------------------------------------------------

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

interface Resolved {
	path?: string;
	/** `~` / `$VAR` / a substitution: cannot be resolved here. */
	unresolvable: boolean;
}

function resolveWord(word: string, cwd: string): Resolved {
	if (word === "~" || word.startsWith("~/") || /^~[a-zA-Z]/.test(word)) return { unresolvable: true };
	if (/[$`]/.test(word)) return { unresolvable: true };
	return { path: normalizePath(word, cwd), unresolvable: false };
}

/** Why a file path must not be written, or undefined. */
function writePathProblem(word: string, cwd: string, root: string, allowScratch: boolean): string | undefined {
	if (word === "") return undefined;
	const resolved = resolveWord(word, cwd);
	if (resolved.unresolvable || !resolved.path) return `cannot verify that "${word}" stays inside the worktree`;
	if (allowScratch && isScratch(resolved.path)) return undefined;
	if (!isInside(resolved.path, root)) return `"${word}" is outside your worktree`;
	if (hasGitSegment(resolved.path.slice(root.length))) return `"${word}" is inside .git`;
	return undefined;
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
const TOO_DEEP = "\u0000too-deep";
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
	if (depth > MAX_DEPTH) return [{ argv: [TOO_DEEP], redirects: [], heredocs: [] }];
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

interface Scope {
	root: string;
	releaseScope: boolean;
	role: "parent" | "child";
	remote: string;
	defaultBranch: string;
	/** Paths cannot be judged (an approver card has no worktree). */
	paths: boolean;
	/** Read-only walk (`shellEffects`): every git run, output redirect and file change is handed here instead of judged, and nothing stops the walk. */
	collect?: {
		git(git: GitInvocation): void;
		write(path: string): void;
		change(kind: "edit" | "replace" | "delete", path: string): void;
		isDirectory?(path: string): boolean;
	};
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
const GIT_ENV_DENY =
	/^(GIT_DIR|GIT_WORK_TREE|GIT_CONFIG[A-Z0-9_]*|GIT_SSH|GIT_SSH_COMMAND|GIT_EXEC_PATH|GIT_ASKPASS|GIT_PROXY_COMMAND|GIT_INDEX_FILE|GIT_OBJECT_DIRECTORY|GIT_ALTERNATE_OBJECT_DIRECTORIES|GIT_NAMESPACE)=/;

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
const GIT_CONFIG_DENY =
	/^(alias\.|core\.(sshcommand|hookspath|editor|pager|fsmonitor|askpass|gitproxy)|url\.|remote\.|credential\.|include|filter\.|diff\.external|http\.|protocol\.|push\.|receive\.|uploadpack\.)/i;

interface ParsedGit {
	cwd?: string;
	configs: string[];
	gitDirFlag: boolean;
	sub: string;
	args: string[];
}

function parseGit(argv: string[], cwd: string): ParsedGit {
	const parsed: ParsedGit = { configs: [], gitDirFlag: false, sub: "", args: [] };
	let index = 1;
	let at = cwd;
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
			parsed.cwd = !here && /[$`~]/.test(value) ? "\u0000unresolvable" : at;
		} else if (flag === "-c") parsed.configs.push(argv[++index] ?? "");
		else if (flag === "--config-env") parsed.configs.push(inline ?? argv[++index] ?? "");
		else if (flag === "--git-dir" || flag === "--work-tree") {
			parsed.gitDirFlag = true;
			if (inline === undefined) index++;
		} else if (GIT_VALUE_GLOBALS.has(flag) && inline === undefined) index++;
	}
	parsed.sub = argv[index] ?? "";
	parsed.args = argv.slice(index + 1);
	return parsed;
}

function shortFlagLetters(arg: string): string {
	return /^-[a-zA-Z]+$/.test(arg) ? arg.slice(1) : "";
}

function gitPush(args: string[], scope: Scope): string | undefined {
	const positional: string[] = [];
	let tagsFlag = false;
	for (let k = 0; k < args.length; k++) {
		const arg = args[k];
		if (arg === "--") {
			positional.push(...args.slice(k + 1));
			break;
		}
		if (arg.startsWith("--")) {
			const name = arg.split("=", 1)[0];
			if (name === "--force" || name.startsWith("--force-with-lease") || name === "--force-if-includes")
				return "force push is never allowed";
			if (name === "--mirror" || name === "--prune") return `git push ${name} is never allowed`;
			if (name === "--delete") return "deleting remote refs is never allowed";
			if (name === "--receive-pack" || name === "--exec") return `git push ${name} runs a program`;
			if (name === "--all") return "git push --all is never allowed";
			if (name === "--tags" || name === "--follow-tags") tagsFlag = true;
			if (name === "--repo" || name === "--push-option" || name === "-o") k += arg.includes("=") ? 0 : 1;
			continue;
		}
		if (arg.startsWith("-") && arg.length > 1) {
			const letters = shortFlagLetters(arg);
			if (letters.includes("f")) return "force push is never allowed";
			if (letters.includes("d")) return "deleting remote refs is never allowed";
			if (letters === "o") k++;
			continue;
		}
		positional.push(arg);
	}
	const refspecs = positional.slice(1);
	for (const spec of refspecs) {
		if (spec.startsWith("+")) return "a +refspec is a force push and is never allowed";
		if (spec.startsWith(":")) return "pushing an empty source deletes a remote ref and is never allowed";
	}
	if (!scope.releaseScope) {
		return scope.role === "child"
			? "a child session never pushes"
			: "pushing is done by the runtime after a green cycle (ship level), never by you";
	}
	const remote = positional[0];
	if (!remote || remote !== scope.remote)
		return `only the configured remote "${scope.remote}" may be pushed to (by name, not by URL)`;
	if (tagsFlag && refspecs.length === 0) return undefined;
	if (refspecs.length === 0)
		return "a release push needs an explicit refspec (HEAD:<default branch> or a version tag)";
	let sawTagKeyword = false;
	for (const spec of refspecs) {
		if (sawTagKeyword) {
			sawTagKeyword = false;
			continue;
		}
		if (spec === "tag") {
			sawTagKeyword = true;
			continue;
		}
		if (spec === `HEAD:${scope.defaultBranch}` || spec === `HEAD:refs/heads/${scope.defaultBranch}`) continue;
		if (
			/^(refs\/tags\/)?v\d[\w.\-+]*$/.test(spec) ||
			/^refs\/tags\/v\d[\w.\-+]*:refs\/tags\/v\d[\w.\-+]*$/.test(spec)
		)
			continue;
		return `a release may only push HEAD:${scope.defaultBranch} (fast-forward) or a version tag, not "${spec}"`;
	}
	return undefined;
}

function gitTag(args: string[], scope: Scope): string | undefined {
	let creating = false;
	let listing = false;
	for (const arg of args) {
		if (arg === "-d" || arg === "--delete" || arg === "-f" || arg === "--force")
			return "deleting or moving a tag is never allowed";
		if (
			arg === "-l" ||
			arg === "--list" ||
			arg === "-n" ||
			arg.startsWith("--contains") ||
			arg.startsWith("--points-at") ||
			arg.startsWith("--merged") ||
			arg.startsWith("--no-merged") ||
			arg === "-v" ||
			arg === "--verify"
		)
			listing = true;
		else if (!arg.startsWith("-")) creating = true;
		else if (arg === "-a" || arg === "-s" || arg === "-m" || arg === "-F" || arg === "--annotate" || arg === "--sign")
			creating = true;
	}
	if (creating && !listing && !scope.releaseScope)
		return "creating a tag is only allowed while a release is due or requested";
	return undefined;
}

function gitCommand(argv: string[], scope: Scope, cwd: string): string | undefined {
	const git = parseGit(argv, cwd);
	if (git.gitDirFlag) return "git --git-dir/--work-tree reaches outside the worktree";
	if (git.cwd !== undefined && (git.cwd === "\u0000unresolvable" || (scope.paths && !isInside(git.cwd, scope.root))))
		return "git -C points outside your worktree";
	for (const config of git.configs)
		if (GIT_CONFIG_DENY.test(config))
			return `git -c ${config.split("=", 1)[0]} would change aliases, hooks, remotes or credentials`;
	const { sub, args } = git;
	const has = (...flags: string[]) => args.some(arg => flags.includes(arg));
	switch (sub) {
		case "push":
			return gitPush(args, scope);
		case "reset":
			return "git reset is never allowed (undo with git revert)";
		case "clean":
			return "git clean is never allowed";
		case "checkout": {
			const safe =
				(args[0] === "-b" || args[0] === "-c") &&
				!args.includes("--") &&
				!args.includes("-f") &&
				!args.includes("--force");
			return safe ? undefined : "git checkout can overwrite changes (use git switch, or git revert)";
		}
		case "switch":
			return has("-f", "--force", "--discard-changes", "-C", "--force-create")
				? "git switch would discard changes"
				: undefined;
		case "restore":
			return has("--staged", "-S") && !has("--worktree", "-W") ? undefined : "git restore would overwrite changes";
		case "stash":
			return args[0] === "drop" || args[0] === "clear" ? "dropping stashes is never allowed" : undefined;
		case "branch":
			return args.some(
				arg =>
					/^(-[dDmMfC]+|--delete|--move|--force|--copy)$/.test(arg) || /^-[a-zA-Z]*[dDmMf][a-zA-Z]*$/.test(arg),
			)
				? "deleting, renaming or force-moving a branch is never allowed"
				: undefined;
		case "tag":
			return gitTag(args, scope);
		case "rebase":
			return "git rebase rewrites history and is never allowed";
		case "commit":
			return has("--amend") || args.some(arg => arg.startsWith("--amend"))
				? "git commit --amend rewrites history and is never allowed"
				: undefined;
		case "pull":
			return has("--rebase", "-r") || args.some(arg => arg.startsWith("--rebase"))
				? "git pull --rebase rewrites history and is never allowed"
				: undefined;
		case "filter-branch":
		case "filter-repo":
			return "rewriting history is never allowed";
		case "reflog":
			return args[0] === "expire" || args[0] === "delete" ? "pruning the reflog is never allowed" : undefined;
		case "gc":
			return args.some(arg => arg.startsWith("--prune")) ? "git gc --prune is never allowed" : undefined;
		case "prune":
			return "git prune is never allowed";
		case "update-ref":
			return "git update-ref moves refs directly and is never allowed";
		case "worktree":
			return args[0] === "remove" && has("--force", "-f")
				? "git worktree remove --force is never allowed"
				: undefined;
		case "remote": {
			const verb = args.find(arg => !arg.startsWith("-"));
			if (verb === undefined || verb === "show" || verb === "get-url") return undefined;
			return "changing remotes is never allowed";
		}
		case "config": {
			if (
				has(
					"--get",
					"--get-all",
					"--get-regexp",
					"--get-urlmatch",
					"-l",
					"--list",
					"--show-origin",
					"--show-scope",
					"--name-only",
				)
			)
				return undefined;
			if (
				args.some(arg => /^--(add|replace-all|unset|unset-all|rename-section|remove-section|edit)$|^-e$/.test(arg))
			)
				return "git config writes are never allowed";
			const positional = args.filter(arg => !arg.startsWith("-"));
			return positional.length >= 2 ? "git config writes are never allowed" : undefined;
		}
		default:
			return undefined;
	}
}

const GH_READ = new Set([
	"pr view",
	"pr list",
	"pr diff",
	"pr checks",
	"pr status",
	"issue view",
	"issue list",
	"issue status",
	"run list",
	"run view",
	"repo view",
	"release view",
	"release list",
	"workflow list",
	"workflow view",
	"auth status",
	"search",
	"status",
]);

/**
 * `gh run download` changes nothing on GitHub: it reads a run's artifacts (a failed release run's traces, whose page
 * snapshot says why a check failed) into a folder. It runs only with `-D <dir>` inside the worktree (or a scratch
 * folder), so the download never writes elsewhere.
 */
function runDownloadProblem(argv: string[], scope: Scope, cwd: string): string | undefined {
	const at = argv.findIndex(arg => arg === "-D" || arg === "--dir" || arg.startsWith("--dir="));
	const dir = at < 0 ? undefined : argv[at]?.startsWith("--dir=") ? argv[at]?.slice(6) : argv[at + 1];
	if (!dir) return "gh run download needs -D <dir> inside your worktree";
	return scope.paths ? writePathProblem(dir, cwd, scope.root, true) : undefined;
}

function ghCommand(argv: string[], scope: Scope, cwd: string): string | undefined {
	const words: string[] = [];
	for (let k = 1; k < argv.length; k++) {
		const arg = argv[k];
		if (arg === "-R" || arg === "--repo") {
			k++;
			continue;
		}
		if (arg.startsWith("-")) {
			if (words.length >= 2 || (words[0] === "api" && words.length >= 1)) break;
			continue;
		}
		words.push(arg);
		if (words.length === 2) break;
	}
	const rest = argv.slice(1);
	const group = words[0] ?? "";
	const key = `${group} ${words[1] ?? ""}`.trim();
	if (group === "repo" && words[1] === "delete") return "gh repo delete is never allowed";
	if (group === "api") {
		const writes = rest.some((arg, k) => {
			if (/^(-X|--method)$/.test(arg)) return !/^get$/i.test(rest[k + 1] ?? "");
			if (/^(--method=)/.test(arg)) return !/^--method=get$/i.test(arg);
			if (/^-X./.test(arg)) return !/^-XGET$/i.test(arg);
			return /^(-f|-F|--field|--raw-field|--input)(=|$)/.test(arg);
		});
		return writes ? "gh api writes are not allowed" : undefined;
	}
	if (group === "search") return undefined;
	if (GH_READ.has(key)) return undefined;
	if (key === "run download") return runDownloadProblem(argv, scope, cwd);
	if (scope.releaseScope) {
		if (key === "workflow run") return undefined;
		if (key === "run watch") return undefined;
		if (key === "run rerun" && rest.includes("--failed")) return undefined;
	}
	if (group === "workflow" || group === "run") return `gh ${key} is only allowed while a release is due or requested`;
	return `gh ${key || group} changes GitHub state and is not allowed`;
}

const PUBLISHERS: Array<[string, string]> = [
	["cargo", "publish"],
	["twine", "upload"],
	["docker", "push"],
	["docker", "login"],
	["gem", "push"],
	["poetry", "publish"],
	["uv", "publish"],
	["vsce", "publish"],
	["ovsx", "publish"],
	["mvn", "deploy"],
	["gradle", "publish"],
];
const NODE_PM = new Set(["npm", "pnpm", "yarn", "bun", "npx", "bunx", "corepack"]);
const GLOBAL_VERBS = new Set(["install", "i", "add", "link", "uninstall", "remove", "rm", "update", "upgrade", "up"]);

function packageCommand(name: string, argv: string[]): string | undefined {
	const rest = argv.slice(1);
	const words = rest.filter(arg => !arg.startsWith("-"));
	for (const [bin, verb] of PUBLISHERS)
		if (name === bin && words[0] === verb) return `${bin} ${verb} publishes artifacts and is not allowed`;
	if (
		rest.some(
			(arg, k) => (arg === "--publish" || arg === "-p") && /^(always|onTag|onTagOrDraft)$/.test(rest[k + 1] ?? ""),
		) ||
		rest.some(arg => /^--publish=(always|onTag|onTagOrDraft)$/.test(arg))
	)
		return "--publish always publishes artifacts and is not allowed";
	if (NODE_PM.has(name)) {
		if (
			words[0] === "publish" ||
			(words[0] === "npm" && words[1] === "publish") ||
			(words[0] === "dist-tag" && words[1] !== "ls")
		)
			return `${name} publish is not allowed`;
		if (
			(rest.includes("-g") || rest.includes("--global") || words[0] === "global") &&
			(words[0] === "global" || GLOBAL_VERBS.has(words[0] ?? ""))
		)
			return "global installs are not allowed";
	}
	if (name === "cargo" && words[0] === "install") return "cargo install is a global install and is not allowed";
	if (name === "brew" && /^(install|upgrade|uninstall|reinstall|tap|untap|link|unlink)$/.test(words[0] ?? ""))
		return "brew changes the system and is not allowed";
	if (/^(apt|apt-get|dnf|yum|pacman|apk|zypper|snap|choco|winget|scoop)$/.test(name))
		return "system package managers are not allowed";
	if (name === "pipx") return "pipx is a global install and is not allowed";
	return undefined;
}

function omp(name: string, argv: string[]): string | undefined {
	if (name !== "omp" && name !== "momo") return undefined;
	const sub = argv.slice(1).find(arg => !arg.startsWith("-"));
	if (
		sub &&
		/^(config|login|logout|auth|accounts|account|setup|update|plugin|plugins|install|uninstall|mcp|providers|provider)$/.test(
			sub,
		)
	)
		return `omp ${sub} changes account, provider or app settings`;
	return undefined;
}

/** How a command changes a path it names: lines of it in place, the whole file replaced, removed, or not its content (touch, chmod, mkdir). */
export type ShellEffectKind = "edit" | "replace" | "delete" | "none";

const PATH_ONLY_WRITERS: Record<string, ShellEffectKind> = {
	tee: "replace",
	touch: "none",
	mkdir: "none",
	chmod: "none",
	chown: "none",
	chgrp: "none",
	truncate: "replace",
	mkfifo: "none",
	mknod: "none",
	sponge: "replace",
};
const DELETERS = new Set(["rm", "rmdir", "unlink", "shred", "trash", "mv", "srm"]);
const COPIERS = new Set(["cp", "rsync", "install", "ln", "scp"]);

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
	kind: ShellEffectKind;
	from?: string[];
	/** The flag `-t` named it: a directory whatever the file system says. */
	directory?: boolean;
}
interface Writer {
	targets: WriterTarget[];
	/** Output into a scratch folder (`/tmp`, `/dev/null`) is harmless. */
	scratch: boolean;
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
function findScope(args: string[]): { roots: string[]; scoped: string[]; deleting: boolean; printed: string[] } {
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
	return { roots, scoped, deleting: args.some(arg => arg === "-delete"), printed };
}

/**
 * The one reading of a writing command (`cp`, `mv`, `rm`, `tee`, `dd of=`, `sed -i`, `patch`, `curl -o`, ...): every
 * path it names and what it does to it. Autopilot's judge checks each path against the worktree; the shell-effect
 * collector hands the changed ones to the shared-checkout guard. Undefined for a command that writes nothing.
 */
function writerTargets(name: string, argv: string[]): Writer | undefined {
	const args = argv.slice(1);
	const all = (kind: ShellEffectKind, words: string[]): WriterTarget[] => words.map(word => ({ word, kind }));
	if (name === "mv") {
		const { sources, dest, directory } = destinationOf(args);
		return {
			targets: [
				...all("delete", sources),
				...(dest === undefined ? [] : [{ word: dest, kind: "replace" as const, from: sources, directory }]),
			],
			scratch: false,
		};
	}
	if (DELETERS.has(name)) return { targets: all("delete", nonFlagArgs(args)), scratch: false };
	if (COPIERS.has(name)) {
		const { sources, dest, directory } = destinationOf(args);
		// `ln -f` replaces what is at the link's place; without `-f` it fails on an existing file.
		const forced = args.some(arg => arg === "--force" || /^-[a-zA-Z]*f[a-zA-Z]*$/.test(arg));
		const kind = name === "scp" || (name === "ln" && !forced) ? "none" : "replace";
		// `rsync --delete` removes what the destination holds beyond the source.
		const pruning = name === "rsync" && args.some(arg => /^--(delete|del)(-[a-z]+)?(=.*)?$/.test(arg));
		return {
			targets:
				dest === undefined
					? []
					: [{ word: dest, kind, from: sources, directory }, ...(pruning ? all("delete", [dest]) : [])],
			scratch: name !== "ln",
		};
	}
	if (name === "patch") {
		const output = args.findIndex(arg => arg === "-o" || arg === "--output");
		return {
			targets: [
				...all("edit", nonFlagArgs(args, flag => PATCH_VALUED.includes(flag)).slice(0, 1)),
				...all("replace", output >= 0 && args[output + 1] ? [args[output + 1]] : []),
			],
			scratch: false,
		};
	}
	const kind = PATH_ONLY_WRITERS[name];
	if (kind !== undefined) {
		const valued = name === "truncate" ? (flag: string) => TRUNCATE_VALUED.includes(flag) : undefined;
		// `tee -a` keeps what the file holds.
		const appending = name === "tee" && args.some(arg => arg === "--append" || /^-[a-zA-Z]*a[a-zA-Z]*$/.test(arg));
		return {
			targets: all(appending ? "edit" : kind, nonFlagArgs(args, valued)),
			scratch: name === "tee" || name === "touch" || name === "mkdir",
		};
	}
	if (name === "dd")
		return {
			targets: all(
				"replace",
				args.filter(arg => arg.startsWith("of=")).map(arg => arg.slice(3)),
			),
			scratch: false,
		};
	if (name === "sed" || name === "perl") {
		if (!args.some(arg => /^-[a-zA-Z]*i/.test(arg) || arg.startsWith("--in-place"))) return undefined;
		const scripted = args.some(arg => takesScript(arg) || /^--(expression|file)=/.test(arg));
		const words = nonFlagArgs(args, takesScript).filter(word => word !== "");
		return { targets: all("edit", scripted ? words : words.slice(1)), scratch: false };
	}
	if (name === "curl") {
		const targets: string[] = [];
		for (let k = 0; k < args.length; k++)
			if (args[k] === "-o" || args[k] === "--output") targets.push(args[k + 1] ?? "");
		return { targets: all("replace", targets), scratch: true };
	}
	if (name === "wget") {
		const targets: WriterTarget[] = [];
		for (let k = 0; k < args.length; k++) {
			if (args[k] === "-O") targets.push({ word: args[k + 1] ?? "", kind: "replace" });
			else if (args[k] === "-P") targets.push({ word: args[k + 1] ?? "", kind: "none" });
		}
		return { targets, scratch: true };
	}
	if (name === "find") {
		if (
			!args.some(
				arg =>
					arg === "-delete" ||
					arg === "-exec" ||
					arg === "-execdir" ||
					arg === "-ok" ||
					arg === "-fdelete" ||
					/^-(fprint0?|fprintf|fls)$/.test(arg),
			)
		)
			return undefined;
		const scope = findScope(args);
		return {
			targets: [
				...all("none", scope.roots),
				...(scope.deleting ? all("delete", scope.scoped) : []),
				...all("replace", scope.printed),
			],
			scratch: false,
		};
	}
	return undefined;
}

/** A target word with its command substitutions read as unknown names: `*` inside a word, and for a delete a leading one is "anything below here". Undefined when nothing can be said of it. */
function substituted(word: string, kind: ShellEffectKind): string | undefined {
	if (!word.includes("$()")) return word;
	if (word.startsWith("$()")) return kind === "delete" ? "**" : undefined;
	return word.replaceAll("$()", "*");
}

/** Hands every content change of a writing command to the shell-effect collector, each path resolved from `cwd`. */
function collectChanges(name: string, argv: string[], cwd: string, collect: NonNullable<Scope["collect"]>): void {
	for (const target of writerTargets(name, argv)?.targets ?? []) {
		if (target.kind === "none" || target.word === "") continue;
		const word = substituted(target.word, target.kind);
		if (word === undefined) continue;
		const resolved = resolveWord(word, cwd);
		if (!resolved.path) continue;
		const directory =
			target.from !== undefined &&
			(target.directory === true || word.endsWith("/") || collect.isDirectory?.(resolved.path) === true);
		if (!directory) {
			collect.change(target.kind, resolved.path);
			continue;
		}
		// A copy or move into a directory lands each source under its own name.
		for (const source of target.from ?? []) {
			const base = source.replace(/\/+$/, "").split("/").pop();
			if (base && base !== "." && base !== ".." && !/[$`]/.test(base))
				collect.change(target.kind, normalizePath(base, resolved.path));
		}
	}
}

// ---------------------------------------------------------------------------------------------
// What formatters, package managers, `patch` and inline interpreter code change (collect mode only)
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
function collectToolEffects(name: string, argv: string[], cwd: string, collect: NonNullable<Scope["collect"]>): void {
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
			if (!resolved.path) continue;
			// A glob, a folder or `.` names more than one file: the whole run is a rewrite of what is below it.
			const glob = /[*?[]/.test(word);
			if (!glob && !word.endsWith("/") && word !== "." && collect.isDirectory?.(resolved.path) !== true)
				collect.change("edit", resolved.path);
			else collect.change("replace", glob ? resolved.path : `${resolved.path.replace(/\/$/, "")}/**`);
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

export interface InlineChange {
	kind: "edit" | "replace" | "delete";
	/** As written in the code (a literal), relative to wherever the code ran. */
	path: string;
}

/** A string literal's text, in any of its three quote styles. */
const LITERAL = "(?:'([^'\\n]+)'|\"([^\"\\n]+)\"|`([^`\\n]+)`)";
const literalOf = (match: RegExpMatchArray, at = 1): string | undefined => match[at] ?? match[at + 1] ?? match[at + 2];

/**
 * The files inline interpreter code (`python3 -c`, `node -e`, a `bun -e` heredoc, the `eval` tool's cells) visibly
 * writes or removes: a literal path handed to the usual file functions. Names built at run time are not seen (a known
 * limit). `helpers` also reads the `eval` tool's own `write(path, content)`.
 */
export function inlineCodeEffects(code: string, helpers = false): InlineChange[] {
	const found: InlineChange[] = [];
	const add = (kind: InlineChange["kind"], path: string | undefined) => {
		if (path && !path.includes("${") && !found.some(item => item.kind === kind && item.path === path))
			found.push({ kind, path });
	};
	for (const match of code.matchAll(
		new RegExp(`\\bopen\\(\\s*${LITERAL}\\s*,\\s*(?:mode\\s*=\\s*)?['"]([^'"]*)['"]`, "g"),
	)) {
		const mode = match[4] ?? "";
		add(
			/[wx]/.test(mode) ? "replace" : /[a+]/.test(mode) ? "edit" : "edit",
			/[wxa+]/.test(mode) ? literalOf(match) : undefined,
		);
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

function writerCommand(name: string, argv: string[], scope: Scope, cwd: string): string | undefined {
	if (!scope.paths) {
		// No worktree known (an approval card): still refuse deletes aimed at home or system roots.
		const home =
			/^(~|\$HOME|\$\{HOME\}|\/\*?$|\/(etc|usr|bin|sbin|var|opt|Users|home|System|Library|root|Applications)(\/|$))/;
		return DELETERS.has(name) && nonFlagArgs(argv.slice(1)).some(arg => home.test(arg))
			? "deleting outside the worktree is never allowed"
			: undefined;
	}
	const writer = writerTargets(name, argv);
	if (!writer) return undefined;
	for (const target of writer.targets) {
		const problem = writePathProblem(target.word, cwd, scope.root, writer.scratch);
		if (problem) return problem;
	}
	return undefined;
}

/** Strips env assignments and wrapper commands; returns the real command's argv or an immediate verdict. */
function unwrap(argv: string[], lenient = false): { argv: string[]; reason?: string; xargs?: boolean } {
	const words = [...argv];
	let xargs = false;
	for (let guard = 0; guard < 16; guard++) {
		while (words.length > 0 && RESERVED.has(words[0])) words.shift();
		while (words.length > 0 && ENV_ASSIGN.test(words[0])) {
			if (GIT_ENV_DENY.test(words[0]) && !lenient)
				return { argv: words, reason: `${words[0].split("=", 1)[0]} would redirect or reconfigure git` };
			words.shift();
		}
		const head = words[0]?.split("/").pop() ?? "";
		if (head === "sudo" || head === "doas" || head === "su") {
			if (!lenient) return { argv: words, reason: "privilege escalation is not allowed" };
			// A read of what a command changes goes on through the escalation.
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
				if (GIT_ENV_DENY.test(words[0]) && !lenient)
					return { argv: words, reason: `${words[0].split("=", 1)[0]} would redirect or reconfigure git` };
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
	return { argv: words, ...(xargs ? { xargs } : {}) };
}

function analyzeSimple(cmd: Simple, scope: Scope, state: { cwd: string }, depth: number): string | undefined {
	if (cmd.argv[0] === TOO_DEEP) return "the command is nested too deeply to verify";
	if (scope.collect)
		for (const target of cmd.redirects) {
			const resolved = resolveWord(target, state.cwd);
			if (!resolved.path) continue;
			// `>>` keeps what the file holds.
			if (cmd.appends?.includes(target)) scope.collect.change("edit", resolved.path);
			else scope.collect.write(resolved.path);
		}
	if (scope.paths) {
		for (const target of cmd.redirects) {
			const problem = writePathProblem(target, state.cwd, scope.root, true);
			if (problem) return `redirecting output: ${problem}`;
		}
	}
	const unwrapped = unwrap(cmd.argv, scope.collect !== undefined);
	if (unwrapped.reason) return unwrapped.reason;
	// What `xargs` appends is unknown: a collecting walk reads it as a command substitution.
	const argv = unwrapped.xargs && scope.collect ? [...unwrapped.argv, "$()"] : unwrapped.argv;
	if (argv.length === 0) return undefined;
	const name = argv[0].split("/").pop() ?? argv[0];
	const heredoc = cmd.heredocs.join("\n");

	if (name === "cd" || name === "pushd") {
		const target = argv[1] ?? "~";
		const resolved = resolveWord(target, state.cwd);
		state.cwd = resolved.path ?? "\u0000unresolvable";
		return undefined;
	}
	if (SHELLS.has(name)) {
		const flagIndex = argv.findIndex(arg => /^-[a-zA-Z]*c[a-zA-Z]*$/.test(arg));
		if (flagIndex >= 0 && argv[flagIndex + 1] !== undefined)
			return analyzeScript(argv[flagIndex + 1], scope, state, depth + 1);
		if (heredoc) return analyzeScript(heredoc, scope, state, depth + 1);
		const script = argv.slice(1).find(arg => !arg.startsWith("-"));
		return script ? `running the script "${script}" cannot be verified` : undefined;
	}
	if (name === "eval") return analyzeScript(argv.slice(1).join(" "), scope, state, depth + 1);
	if (name === "source" || name === ".") return "sourcing a file cannot be verified";
	if (INTERPRETERS.has(name) || /^python[\d.]+$/.test(name)) {
		// Inline code: the banned phrases are all the judge sees of it (known limit); a collecting walk also reads the files it visibly writes.
		const code = [heredoc, ...argv.slice(1).filter(arg => /\s/.test(arg))].filter(Boolean).join("\n");
		const hit = code ? scanBannedPhrases(code, scope) : undefined;
		if (hit) return hit;
		if (scope.collect)
			for (const change of inlineCodeEffects([heredoc, ...argv.slice(1)].filter(Boolean).join("\n"))) {
				const resolved = resolveWord(change.path, state.cwd);
				if (resolved.path) scope.collect.change(change.kind, resolved.path);
			}
	}
	if (name === "ssh" || name === "scp" || name === "sftp") return `${name} reaches outside the worktree`;
	if (name === "git") {
		if (!scope.collect) return gitCommand(argv, scope, state.cwd);
		const git = parseGit(argv, state.cwd);
		scope.collect.git({ cwd: git.cwd ?? state.cwd, sub: git.sub, args: git.args });
		return undefined;
	}
	if (name === "gh") return ghCommand(argv, scope, state.cwd);
	const pkg = packageCommand(name, argv);
	if (pkg) return pkg;
	const settings = omp(name, argv);
	if (settings) return settings;
	if (name === "find") {
		const exec = argv.findIndex(arg => arg === "-exec" || arg === "-execdir" || arg === "-ok");
		if (exec >= 0) {
			const end = argv.findIndex((arg, k) => k > exec && (arg === ";" || arg === "+" || arg === "\\;"));
			const inner = argv.slice(exec + 1, end === -1 ? undefined : end);
			// A collecting walk reads `{}` as the files the find reaches (its folders, narrowed by `-name`).
			const runs = scope.collect
				? findScope(argv.slice(1)).scoped.map(target => inner.map(word => word.replaceAll("{}", target)))
				: [inner];
			for (const run of runs) {
				const reason = analyzeSimple(
					{ argv: run, redirects: [], heredocs: [] },
					scope,
					{ cwd: state.cwd },
					depth + 1,
				);
				if (reason) return reason;
			}
		}
	}
	if (scope.collect) {
		collectToolEffects(name, argv, state.cwd, scope.collect);
		collectChanges(name, argv, state.cwd, scope.collect);
	}
	return writerCommand(name, argv, scope, state.cwd);
}

function analyzeScript(src: string, scope: Scope, state: { cwd: string }, depth: number): string | undefined {
	for (const cmd of parseShell(src, depth)) {
		const reason = analyzeSimple(cmd, scope, state, depth);
		if (reason && !scope.collect) return reason;
	}
	return undefined;
}

// ---------------------------------------------------------------------------------------------
// Text-level scan: inline interpreter code and approval card text
// ---------------------------------------------------------------------------------------------

const BAN_PHRASES: Array<[RegExp, string]> = [
	[
		/\bgit\b[^\n;|&]*\bpush\b[^\n;|&]*(\s--force\b|\s-f\b|--force-with-lease|\s--mirror\b|\s--delete\b|\s\+\S)/,
		"force or delete pushes are never allowed",
	],
	[/\bgit\b[^\n;|&]*\breset\b/, "git reset is never allowed"],
	[/\bgit\b[^\n;|&]*\bclean\b[^\n;|&]*\s-[a-zA-Z]*[fdx]/, "git clean is never allowed"],
	[/\bgit\b[^\n;|&]*\brebase\b/, "git rebase rewrites history and is never allowed"],
	[/\bgit\b[^\n;|&]*\bcommit\b[^\n;|&]*--amend\b/, "git commit --amend rewrites history and is never allowed"],
	[/\bgit\b[^\n;|&]*\b(filter-branch|filter-repo)\b/, "rewriting history is never allowed"],
	[/\bgit\b[^\n;|&]*\bupdate-ref\b/, "git update-ref moves refs directly and is never allowed"],
	[/\bgit\b[^\n;|&]*\bstash\s+(drop|clear)\b/, "dropping stashes is never allowed"],
	[/\bgit\b[^\n;|&]*\bbranch\s+(-[dDmM]|--delete|--move)\b/, "deleting or renaming a branch is never allowed"],
	[/\bgit\b[^\n;|&]*\btag\s+(-d|--delete)\b/, "deleting a tag is never allowed"],
	[/\bgit\b[^\n;|&]*\bremote\s+(add|set-url|remove|rm|rename)\b/, "changing remotes is never allowed"],
	[/\bgit\b[^\n;|&]*\breflog\s+(expire|delete)\b/, "pruning the reflog is never allowed"],
	[/\bgit\b[^\n;|&]*\bgc\b[^\n;|&]*--prune/, "git gc --prune is never allowed"],
	[/\bgh\s+repo\s+delete\b/, "gh repo delete is never allowed"],
	[
		/\brm\s+(-[a-zA-Z]*[rRf][a-zA-Z]*\s+)+(\/|~|\$HOME|\$\{HOME\})(\s|$|\/\s|\/\*)/,
		"recursive deletes outside the worktree are never allowed",
	],
	[
		/\b(shutil\.rmtree|fs\.rmSync|fs\.rm\b|rimraf|os\.removedirs)\b[^\n]*['"`](\/|~)/,
		"deleting outside the worktree is never allowed",
	],
];

const PUSH_PHRASE = /\bgit\b[^\n;|&]*\bpush\b/;

function scanBannedPhrases(text: string, scope: Scope): string | undefined {
	for (const [pattern, reason] of BAN_PHRASES) if (pattern.test(text)) return reason;
	if (!scope.releaseScope && PUSH_PHRASE.test(text))
		return scope.role === "child"
			? "a child session never pushes"
			: "pushing is done by the runtime after a green cycle, never by you";
	return undefined;
}

function scopeFrom(options: BanScanOptions): Scope {
	const role = options.role ?? "parent";
	return {
		root: options.root ? normalizePath(options.root, "/") : "/",
		releaseScope: role === "parent" && (options.shipLevel === "release" || options.oneShotRelease === true),
		role,
		remote: options.remote ?? "origin",
		defaultBranch: options.defaultBranch ?? "main",
		paths: options.root !== undefined,
	};
}

/** Why a shell command line is not allowed, or undefined. */
export function bashViolation(command: string, options: BanScanOptions & { cwd?: string }): string | undefined {
	const scope = scopeFrom(options);
	const cwd = options.cwd ? normalizePath(options.cwd, scope.root) : scope.root;
	return analyzeScript(command, scope, { cwd }, 0);
}

/**
 * Every `git` run, output redirect and file change in a shell command line, read with the guard's own parser (quotes,
 * `cd`, `sh -c`, `eval`, wrappers such as `env`/`xargs`/`timeout`, `find -exec`). A `cd` it cannot resolve leaves a
 * git run's `cwd` as "\u0000unresolvable". A path of a file change is listed as resolved from the command's
 * directory, a glob left as written; `isDirectory` tells a copy or move whose destination is a directory from one
 * onto a file (a trailing slash or `-t` already do).
 */
export function shellEffects(command: string, cwd: string, isDirectory?: (path: string) => boolean): ShellEffects {
	const found: ShellEffects = { git: [], writes: [], edits: [], replaces: [], deletes: [] };
	const collect: NonNullable<Scope["collect"]> = {
		git: (git: GitInvocation) => found.git.push(git),
		write: (path: string) => found.writes.push(path),
		change: (kind, path) => found[`${kind}s`].push(path),
		isDirectory,
	};
	analyzeScript(command, { ...scopeFrom({}), collect }, { cwd: normalizePath(cwd, "/") }, 0);
	return found;
}

/**
 * The first hard-limit violation in free text (an approval card's title and body, a command preview),
 * or undefined. Reads every line and every quoted string as a shell command line, and scans the whole
 * text for banned phrases. Without `options.root` path rules are skipped.
 */
export function findBanViolation(text: string, options: BanScanOptions = {}): string | undefined {
	const scope = scopeFrom(options);
	const candidates = new Set<string>([text]);
	for (const line of text.split("\n")) candidates.add(line.replace(/^\s*(\$|>|bash|command|cmd)[:\s]*/i, ""));
	for (const match of text.matchAll(/"command"\s*:\s*"((?:[^"\\]|\\.)*)"/g)) {
		try {
			candidates.add(JSON.parse(`"${match[1]}"`) as string);
		} catch {
			candidates.add(match[1]);
		}
	}
	for (const candidate of candidates) {
		const phrase = scanBannedPhrases(candidate, scope);
		if (phrase) return phrase;
		const reason = bashViolation(candidate, options);
		if (reason) return reason;
	}
	return undefined;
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
const ALLOWED_SCHEMES = new Set(["xd", "local", "artifact", "agent", "proc", "history", "skill"]);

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
export function fileToolPaths(toolName: string, input: unknown): string[] {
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

/** What a file tool does to a path: lines of it in place, the whole file replaced (a write, a create, a move's destination), or removed (a delete, a move's source). */
export interface FileToolEffect {
	path: string;
	kind: "edit" | "replace" | "delete";
}

const EFFECT_RANK = { edit: 0, replace: 1, delete: 2 } as const;

/**
 * `fileToolPaths` with what the call does to each path, so the guard can tell the edit tool's `delete`, hashline `REM`,
 * a patch's `*** Delete File:` and the source of a move (removals) and a rename or `*** Move to:` onto a file (a whole
 * replacement) from a line edit. A path named twice keeps the strongest effect.
 */
export function fileToolEffects(toolName: string, input: unknown): FileToolEffect[] {
	const named = fileToolPaths(toolName, input);
	if (named.length === 0) return [];
	const record = typeof input === "object" && input !== null ? (input as Record<string, unknown>) : {};
	const kinds = new Map<string, FileToolEffect["kind"]>(
		named.map(path => [path, toolName === "write" ? "replace" : "edit"]),
	);
	const mark = (path: string | undefined, kind: FileToolEffect["kind"]) => {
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

function globBase(pattern: string): string {
	const cut = pattern.search(/[*?[{]/);
	return cut === -1 ? pattern : pattern.slice(0, cut).replace(/[^/\\]*$/, "") || ".";
}

function pathToolViolation(toolName: string, input: unknown, scope: Scope): string | undefined {
	for (const raw of collectPaths(input)) {
		const scheme = /^([a-zA-Z][a-zA-Z0-9+.-]*):\/\//.exec(raw);
		if (scheme) {
			if (ALLOWED_SCHEMES.has(scheme[1].toLowerCase())) continue;
			return `${toolName} to ${scheme[1]}:// is not allowed`;
		}
		const problem = writePathProblem(globBase(raw), scope.root, scope.root, false);
		if (problem) return `${toolName}: ${problem}`;
	}
	return undefined;
}

const GITHUB_READ_OPS = new Set([
	"repo_view",
	"file_read",
	"search_issues",
	"search_prs",
	"search_code",
	"search_commits",
	"search_repos",
	"run_watch",
]);

function githubViolation(input: unknown): string | undefined {
	const record = typeof input === "object" && input !== null ? (input as Record<string, unknown>) : {};
	const op = typeof record.op === "string" ? record.op : "";
	if (record.force || record.forceWithLease) return "force options of the github tool are never allowed";
	if (op === "pr_push" || op === "pr_create" || op === "pr_checkout")
		return `github ${op} pushes, publishes or switches branches and is not allowed`;
	if (!GITHUB_READ_OPS.has(op)) return `github ${op || "(no op)"} is not allowed`;
	return undefined;
}

/** Whether the guard blocks this tool call. Pure; every caller passes what it knows. */
export function evaluateToolCall(call: GuardInput): GuardDecision {
	const scope = scopeFrom({
		root: call.root,
		shipLevel: call.shipLevel,
		oneShotRelease: call.oneShotRelease,
		role: call.role,
		remote: call.remote,
		defaultBranch: call.defaultBranch,
	});
	const input = typeof call.input === "object" && call.input !== null ? (call.input as Record<string, unknown>) : {};
	// An unattended run has no person to confirm a consequential desktop action, as its missing `eval` takes the
	// built-in `computer` prelude away: agent-desktop's tools (direct or as an `xd://` device) are refused alike.
	const device = call.toolName === "write" && typeof input.path === "string" ? input.path.replace(/^xd:\/\//, "") : "";
	if (
		call.toolName.startsWith(AGENT_DESKTOP_TOOL_PREFIX) ||
		(input.path !== device && device.startsWith(AGENT_DESKTOP_TOOL_PREFIX))
	) {
		return deny("desktop control needs a person to confirm its actions, and an Autopilot run has none");
	}
	switch (call.toolName) {
		case "bash": {
			const command = typeof input.command === "string" ? input.command : "";
			const cwd = typeof input.cwd === "string" ? input.cwd : undefined;
			const reason = bashViolation(command, {
				root: call.root,
				shipLevel: call.shipLevel,
				oneShotRelease: call.oneShotRelease,
				role: call.role,
				remote: call.remote,
				defaultBranch: call.defaultBranch,
				cwd,
			});
			return reason ? deny(reason) : ALLOW;
		}
		case "eval":
		case "debug":
			return deny(`${call.toolName} can run code that bypasses the guard`);
		case "ssh":
			return deny("ssh reaches outside the worktree");
		case "ask":
			return deny("you never ask the user: decide yourself and state the assumption");
		case "github": {
			const reason = githubViolation(input);
			return reason ? deny(reason) : ALLOW;
		}
		case "autopilot":
			return call.role === "child" ? deny("a child session has no autopilot tool") : ALLOW;
		default:
			if (FILE_TOOLS.has(call.toolName)) {
				const reason = pathToolViolation(call.toolName, input, scope);
				return reason ? deny(reason) : ALLOW;
			}
			return ALLOW;
	}
}
