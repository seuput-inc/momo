#!/usr/bin/env bun
/**
 * Deterministic, idempotent OMPdesk -> Momo rebranding engine.
 *
 * Usage:
 *   bun scripts/rebrand-momo/apply.ts [--dry-run] [--root <dir>] [--json]
 *   bun scripts/rebrand-momo/apply.ts --apply [--root <dir>] [--json]
 *
 * Defaults to `--dry-run`: computes the full deletion, file/directory move, structured
 * reset, and content diff plan without modifying a single byte on disk.
 */

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import {
	BLUEPRINT_STEPS,
	CONTENT_RULES,
	type ContentRule,
	IGNORED_WALK_DIRS,
	isBinaryBuffer,
	isExternalOmpAdapterPath,
	isSkippedContentPath,
	MANUAL_FOLLOW_UPS,
	matchesPathFilter,
	PATH_DELETIONS,
	PATH_RENAMES,
	POST_DELETION_TRANSFORMS,
	PROTECTED_LITERALS,
	STRUCTURED_FILE_RESETS,
	toPosixPath,
} from "./manifest";

export interface PlannedDeletion {
	readonly path: string;
	readonly kind: "file" | "directory";
	readonly fileCount: number;
	readonly step: number;
	readonly category: "legacy-migration" | "omp-compat" | "crate-notices";
	readonly reason: string;
}

export interface PlannedMove {
	readonly from: string;
	readonly to: string;
	readonly kind: "file" | "directory";
	readonly fileCount: number;
	readonly step: number;
	readonly category: "rust-workspace" | "data-paths" | "builtin-skills" | "agent-tools";
	readonly reason: string;
}

export interface PlannedFileEdit {
	readonly sourcePath: string;
	readonly targetPath: string;
	readonly structuredReset: boolean;
	readonly postDeletionTransform: boolean;
	readonly externalOmpAdapter: boolean;
	readonly replacements: number;
	readonly linesChanged: number;
	readonly rulesApplied: readonly string[];
	readonly protectedHits: readonly string[];
}

export interface RebrandOptions {
	readonly root: string;
	/** When false (default), executes read-only dry-run planning without touching disk. */
	readonly apply?: boolean;
}

export interface RebrandReport {
	readonly mode: "dry-run" | "apply";
	readonly root: string;
	readonly discoveryMethod: "git" | "fs";
	readonly summary: {
		readonly totalFilesScanned: number;
		readonly binaryFilesSkipped: number;
		readonly skippedContentPaths: number;
		readonly externalOmpAdapterFiles: number;
		readonly protectedLiteralPreservations: number;
		readonly deletionEntries: number;
		readonly deletedFilesTotal: number;
		readonly moveEntries: number;
		readonly movedFilesTotal: number;
		readonly structuredResets: number;
		readonly postDeletionTransforms: number;
		readonly filesToEdit: number;
		readonly totalReplacements: number;
		readonly totalLinesChanged: number;
	};
	readonly deletions: readonly PlannedDeletion[];
	readonly moves: readonly PlannedMove[];
	readonly edits: readonly PlannedFileEdit[];
	readonly ruleHitCounts: Readonly<Record<string, number>>;
	readonly protectedLiteralCounts: Readonly<Record<string, number>>;
	readonly stepCoverage: readonly {
		readonly step: number;
		readonly id: string;
		readonly title: string;
		readonly automated: boolean;
	}[];
	readonly manualFollowUps: typeof MANUAL_FOLLOW_UPS;
}

interface InternalEditPlan {
	readonly edit: PlannedFileEdit;
	readonly nextContent: string;
}

/**
 * Verify that `candidateCanonical` (an already-resolved real or normalized absolute path) lies
 * strictly inside `canonicalRoot` (or equals it only when `allowEqual` is true).
 */
function isWithinCanonicalRoot(canonicalRoot: string, candidateCanonical: string, allowEqual = false): boolean {
	const normRoot = process.platform === "win32" ? canonicalRoot.toLowerCase() : canonicalRoot;
	const normCandidate = process.platform === "win32" ? candidateCanonical.toLowerCase() : candidateCanonical;
	const rel = path.relative(normRoot, normCandidate);
	if (rel === "") return allowEqual;
	if (rel === ".." || rel.startsWith(`..${path.sep}`) || rel.startsWith("../") || path.isAbsolute(rel)) {
		return false;
	}
	return true;
}

/** `lstatSync` that returns `null` when a path does not exist (never follows symlinks). */
function lstatIfExists(targetPath: string): fs.Stats | null {
	try {
		return fs.lstatSync(targetPath);
	} catch (error) {
		const code = (error as NodeJS.ErrnoException).code;
		if (code === "ENOENT" || code === "ENOTDIR") return null;
		throw error;
	}
}

/**
 * Validate that `relPosix` resolves strictly inside `canonicalRoot`, contains zero symlinks along
 * any existing path component, and that the canonical `realpath` of the target (or its deepest
 * existing ancestor when creating a new file/move target) stays within `canonicalRoot`.
 */
export function assertSafeRepoTarget(
	canonicalRoot: string,
	relPosix: string,
	op: string,
	options?: { readonly mustExist?: boolean; readonly verifiedDirs?: Set<string> },
): string {
	return inspectSafeRepoTarget(canonicalRoot, relPosix, op, options).absTarget;
}

function inspectSafeRepoTarget(
	canonicalRoot: string,
	relPosix: string,
	op: string,
	options?: { readonly mustExist?: boolean; readonly verifiedDirs?: Set<string> },
): { readonly absTarget: string; readonly finalStat: fs.Stats | null } {
	if (!relPosix || path.isAbsolute(relPosix)) {
		throw new Error(`Refusing to ${op} non-relative path: ${relPosix}`);
	}
	const absTarget = path.resolve(canonicalRoot, relPosix);
	if (!isWithinCanonicalRoot(canonicalRoot, absTarget, false)) {
		throw new Error(`Refusing to ${op} outside repository root: ${relPosix}`);
	}

	const verifiedDirs = options?.verifiedDirs;
	const segments = path.relative(canonicalRoot, absTarget).split(path.sep).filter(Boolean);
	let current = canonicalRoot;
	let deepestExisting = canonicalRoot;
	let finalStat: fs.Stats | null = null;
	for (let i = 0; i < segments.length; i++) {
		current = path.join(current, segments[i]!);
		const isLast = i === segments.length - 1;
		if (!isLast && verifiedDirs?.has(current)) {
			deepestExisting = current;
			continue;
		}
		const stat = lstatIfExists(current);
		if (!stat) break;
		if (stat.isSymbolicLink()) {
			throw new Error(`Refusing to ${op} through symlink: ${relPosix}`);
		}
		deepestExisting = current;
		if (isLast) {
			finalStat = stat;
		} else if (stat.isDirectory() && verifiedDirs) {
			const realDir = fs.realpathSync(current);
			if (!isWithinCanonicalRoot(canonicalRoot, realDir, false)) {
				throw new Error(`Refusing to ${op} outside canonical repository root: ${relPosix}`);
			}
			verifiedDirs.add(current);
		}
	}

	if (options?.mustExist && !finalStat) {
		throw new Error(`Refusing to ${op} missing path: ${relPosix}`);
	}

	const realDeepest = fs.realpathSync(deepestExisting);
	const allowEqual = deepestExisting === canonicalRoot;
	if (!isWithinCanonicalRoot(canonicalRoot, realDeepest, allowEqual)) {
		throw new Error(`Refusing to ${op} outside canonical repository root: ${relPosix}`);
	}
	return { absTarget, finalStat };
}

/**
 * Check whether `relPosix` is a real regular file strictly inside `canonicalRoot` with no symlinks
 * on the file itself or any ancestor directory. Returns `false` for symlinks, broken links, or
 * targets resolving outside `canonicalRoot`.
 */
function isSafeRegularFile(canonicalRoot: string, relPosix: string, verifiedDirs?: Set<string>): boolean {
	try {
		const { finalStat } = inspectSafeRepoTarget(canonicalRoot, relPosix, "read", { mustExist: true, verifiedDirs });
		return finalStat !== null && !finalStat.isSymbolicLink() && finalStat.isFile();
	} catch {
		return false;
	}
}

/**
 * Discover tracked AND untracked non-ignored regular files via
 * `git ls-files --cached --others --exclude-standard` when inside a git repo (so post-`--apply`
 * renamed directories like `native/momo/` are scanned before `git add`), or fall back to recursive
 * fs walk outside git. Explicitly skips symlinks and anything resolving outside the canonical repo root.
 */
export function discoverFiles(root: string): { method: "git" | "fs"; files: string[] } {
	const absRoot = path.resolve(root);
	const canonicalRoot = fs.realpathSync(absRoot);
	const verifiedDirs = new Set<string>();
	if (fs.existsSync(path.join(canonicalRoot, ".git"))) {
		try {
			const out = execFileSync("git", ["ls-files", "--cached", "--others", "--exclude-standard", "-z"], {
				cwd: canonicalRoot,
				encoding: "utf8",
				maxBuffer: 64 * 1024 * 1024,
				stdio: ["ignore", "pipe", "ignore"],
			});
			const seen = new Set<string>();
			for (const entry of out.split("\0")) {
				if (!entry) continue;
				const rel = toPosixPath(entry);
				if (seen.has(rel)) continue;
				if (isSafeRegularFile(canonicalRoot, rel, verifiedDirs)) {
					seen.add(rel);
				}
			}
			const files = [...seen].sort();
			return { method: "git", files };
		} catch {
			// Fall back to filesystem walk if git is unavailable or not a valid worktree.
		}
	}

	const files: string[] = [];
	const walk = (dir: string): void => {
		for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
			if (IGNORED_WALK_DIRS.has(entry.name)) continue;
			if (entry.isSymbolicLink()) continue;
			const full = path.join(dir, entry.name);
			const stat = lstatIfExists(full);
			if (!stat || stat.isSymbolicLink()) continue;
			if (stat.isDirectory()) {
				try {
					const realDir = fs.realpathSync(full);
					if (isWithinCanonicalRoot(canonicalRoot, realDir, false)) {
						verifiedDirs.add(full);
						walk(full);
					}
				} catch {
					// Skip unreadable or broken directory entries.
				}
			} else if (stat.isFile()) {
				const rel = toPosixPath(path.relative(canonicalRoot, full));
				if (isSafeRegularFile(canonicalRoot, rel, verifiedDirs)) {
					files.push(rel);
				}
			}
		}
	};
	walk(canonicalRoot);
	files.sort();
	return { method: "fs", files };
}

/** Check whether a POSIX path equals `target` or sits inside directory `target/`. */
function pathMatchesTarget(posixPath: string, target: string): boolean {
	return posixPath === target || posixPath.startsWith(`${target}/`);
}

/** Compute the virtual post-move path of a file given the planned moves. */
function resolvePostMovePath(posixPath: string, moves: readonly PlannedMove[]): string {
	let current = posixPath;
	for (const move of moves) {
		if (current === move.from) {
			current = move.to;
		} else if (current.startsWith(`${move.from}/`)) {
			current = `${move.to}${current.slice(move.from.length)}`;
		}
	}
	return current;
}

/** Count how many lines differ between two strings (positional + length delta). */
function countChangedLines(before: string, after: string): number {
	if (before === after) return 0;
	const a = before.split(/\r?\n/);
	const b = after.split(/\r?\n/);
	const maxLen = Math.max(a.length, b.length);
	let changed = 0;
	for (let i = 0; i < maxLen; i++) {
		if (a[i] !== b[i]) changed++;
	}
	return changed;
}

/**
 * Transform one file's text using protected-literal mask/restore, optional structured reset,
 * and all matching ordered ContentRules.
 */
export function transformContent(
	targetPath: string,
	originalContent: string,
): {
	readonly nextContent: string;
	readonly structuredReset: boolean;
	readonly postDeletionTransform: boolean;
	readonly replacements: number;
	readonly rulesApplied: string[];
	readonly protectedHits: string[];
	readonly ruleCounts: Map<string, number>;
	readonly protectedCounts: Map<string, number>;
} {
	const ruleCounts = new Map<string, number>();
	const protectedCounts = new Map<string, number>();
	const rulesApplied: string[] = [];
	const protectedHits: string[] = [];
	let structuredReset = false;
	let postDeletionTransform = false;
	let replacements = 0;

	let working = originalContent;

	// Step A: Structured file resets (package.json, release-keep.json, .ai-memory.toml, CHANGELOG.md).
	const reset = STRUCTURED_FILE_RESETS.find(item => item.path === targetPath);
	if (reset) {
		const transformed = reset.transform(working);
		if (transformed !== working) {
			working = transformed;
			structuredReset = true;
			replacements += 1;
			rulesApplied.push(`structured:${reset.path}`);
			ruleCounts.set(`structured:${reset.path}`, 1);
		}
	}

	// Step A2: Deterministic post-deletion code/config transforms (retiring legacy & omp-compat callers).
	for (const transform of POST_DELETION_TRANSFORMS) {
		if (transform.path !== targetPath) continue;
		const transformed = transform.transform(working);
		if (transformed !== working) {
			working = transformed;
			postDeletionTransform = true;
			replacements += 1;
			const key = `retire:${transform.id}`;
			rulesApplied.push(key);
			ruleCounts.set(key, (ruleCounts.get(key) ?? 0) + 1);
		}
	}

	// Step B: Mask protected literals so no rule can accidentally rewrite external omp adapters or KEEP anchors.
	const masks: { token: string; original: string }[] = [];
	for (const literal of PROTECTED_LITERALS) {
		const re = new RegExp(literal.pattern.source, literal.pattern.flags);
		let literalMatchCount = 0;
		working = working.replace(re, match => {
			literalMatchCount++;
			const token = `\uE000MOMO_KEEP_${masks.length}\uE001`;
			masks.push({ token, original: match });
			return token;
		});
		if (literalMatchCount > 0) {
			protectedHits.push(literal.id);
			protectedCounts.set(literal.id, (protectedCounts.get(literal.id) ?? 0) + literalMatchCount);
		}
	}

	// Step C: Apply ordered content rules.
	const appliesToPath = (rule: ContentRule): boolean => {
		if (rule.includePaths && !matchesPathFilter(targetPath, rule.includePaths)) return false;
		if (rule.excludePaths && matchesPathFilter(targetPath, rule.excludePaths)) return false;
		return true;
	};

	for (const rule of CONTENT_RULES) {
		if (!appliesToPath(rule)) continue;
		const re = new RegExp(rule.pattern.source, rule.pattern.flags);
		let ruleHits = 0;
		const next = working.replace(re, (...args) => {
			const match = args[0] as string;
			// Resolve $1, $2... capture references deterministically.
			const replaced = rule.replacement.replace(/\$(\d+|\$)/g, (_m, group: string) => {
				if (group === "$") return "$";
				const index = Number.parseInt(group, 10);
				const capture = args[index];
				return typeof capture === "string" ? capture : "";
			});
			if (replaced !== match) {
				ruleHits++;
			}
			return replaced;
		});
		if (ruleHits > 0) {
			working = next;
			replacements += ruleHits;
			rulesApplied.push(rule.id);
			ruleCounts.set(rule.id, (ruleCounts.get(rule.id) ?? 0) + ruleHits);
		}
	}

	// Step D: Restore protected literals in reverse order (handles nested masks safely).
	for (let i = masks.length - 1; i >= 0; i--) {
		const { token, original } = masks[i]!;
		working = working.replaceAll(token, original);
	}

	return {
		nextContent: working,
		structuredReset,
		postDeletionTransform,
		replacements,
		rulesApplied,
		protectedHits,
		ruleCounts,
		protectedCounts,
	};
}

/** Plan (and optionally apply) the deterministic OMPdesk -> Momo rebrand on `options.root`. */
function executeRebrand(options: RebrandOptions): { report: RebrandReport; editPlans: InternalEditPlan[] } {
	const absRoot = path.resolve(options.root);
	const canonicalRoot = fs.realpathSync(absRoot);
	const mode = options.apply ? "apply" : "dry-run";
	const { method: discoveryMethod, files } = discoverFiles(canonicalRoot);

	// 1. Plan deletions (only existing non-symlink files/directories strictly inside canonicalRoot).
	const deletions: PlannedDeletion[] = [];
	const deletedFileSet = new Set<string>();
	for (const entry of PATH_DELETIONS) {
		const candidate = path.resolve(canonicalRoot, entry.path);
		const stat = lstatIfExists(candidate);
		if (!stat) continue;
		assertSafeRepoTarget(canonicalRoot, entry.path, "delete", { mustExist: true });
		const kind = stat.isDirectory() ? "directory" : "file";
		const matchingFiles = files.filter(f => pathMatchesTarget(f, entry.path));
		for (const mf of matchingFiles) deletedFileSet.add(mf);
		deletions.push({
			path: entry.path,
			kind,
			fileCount: matchingFiles.length > 0 ? matchingFiles.length : kind === "file" ? 1 : 0,
			step: entry.step,
			category: entry.category,
			reason: entry.reason,
		});
	}

	// 2. Plan moves (only existing non-symlink sources strictly inside canonicalRoot).
	const moves: PlannedMove[] = [];
	const survivingFiles = files.filter(f => !deletedFileSet.has(f));
	for (const entry of PATH_RENAMES) {
		const srcCandidate = path.resolve(canonicalRoot, entry.from);
		const stat = lstatIfExists(srcCandidate);
		if (!stat) continue;
		assertSafeRepoTarget(canonicalRoot, entry.from, "move source", { mustExist: true });
		assertSafeRepoTarget(canonicalRoot, entry.to, "move destination", { mustExist: false });
		const kind = stat.isDirectory() ? "directory" : "file";
		const matchingFiles = survivingFiles.filter(f => pathMatchesTarget(f, entry.from));
		moves.push({
			from: entry.from,
			to: entry.to,
			kind,
			fileCount: matchingFiles.length > 0 ? matchingFiles.length : kind === "file" ? 1 : 0,
			step: entry.step,
			category: entry.category,
			reason: entry.reason,
		});
	}

	// 3. Plan content edits across all surviving non-binary, non-skipped files.
	let binaryFilesSkipped = 0;
	let skippedContentPaths = 0;
	let externalOmpAdapterFiles = 0;
	let protectedLiteralPreservations = 0;
	let structuredResets = 0;
	let postDeletionTransforms = 0;
	let totalReplacements = 0;
	let totalLinesChanged = 0;

	const ruleHitCounts: Record<string, number> = {};
	const protectedLiteralCounts: Record<string, number> = {};
	const editPlans: InternalEditPlan[] = [];
	const verifiedReadDirs = new Set<string>();

	for (const sourcePath of survivingFiles) {
		const targetPath = resolvePostMovePath(sourcePath, moves);
		const isExternalAdapter = isExternalOmpAdapterPath(sourcePath) || isExternalOmpAdapterPath(targetPath);
		if (isExternalAdapter) {
			externalOmpAdapterFiles++;
		}
		if (isSkippedContentPath(sourcePath) || isSkippedContentPath(targetPath)) {
			skippedContentPaths++;
			continue;
		}

		const absFile = assertSafeRepoTarget(canonicalRoot, sourcePath, "read", {
			mustExist: true,
			verifiedDirs: verifiedReadDirs,
		});
		const buffer = fs.readFileSync(absFile);
		if (isBinaryBuffer(sourcePath, buffer)) {
			binaryFilesSkipped++;
			continue;
		}

		const original = buffer.toString("utf8");
		const result = transformContent(targetPath, original);

		for (const [id, count] of result.protectedCounts) {
			protectedLiteralPreservations += count;
			protectedLiteralCounts[id] = (protectedLiteralCounts[id] ?? 0) + count;
		}

		if (result.nextContent === original) continue;

		const linesChanged = countChangedLines(original, result.nextContent);
		if (result.structuredReset) structuredResets++;
		if (result.postDeletionTransform) postDeletionTransforms++;
		totalReplacements += result.replacements;
		totalLinesChanged += linesChanged;

		for (const [ruleId, count] of result.ruleCounts) {
			ruleHitCounts[ruleId] = (ruleHitCounts[ruleId] ?? 0) + count;
		}

		editPlans.push({
			edit: {
				sourcePath,
				targetPath,
				structuredReset: result.structuredReset,
				postDeletionTransform: result.postDeletionTransform,
				externalOmpAdapter: isExternalAdapter,
				replacements: result.replacements,
				linesChanged,
				rulesApplied: result.rulesApplied,
				protectedHits: result.protectedHits,
			},
			nextContent: result.nextContent,
		});
	}

	// 4. Execute mutations strictly when --apply is set, verifying canonical repo boundaries before every write/move/delete.
	if (options.apply) {
		for (const del of deletions) {
			const candidate = path.resolve(canonicalRoot, del.path);
			if (!lstatIfExists(candidate)) continue;
			const full = assertSafeRepoTarget(canonicalRoot, del.path, "delete", { mustExist: true });
			fs.rmSync(full, { recursive: true, force: true });
		}

		for (const move of moves) {
			const srcCandidate = path.resolve(canonicalRoot, move.from);
			if (!lstatIfExists(srcCandidate)) continue;
			const srcFull = assertSafeRepoTarget(canonicalRoot, move.from, "move source", { mustExist: true });
			const dstFull = assertSafeRepoTarget(canonicalRoot, move.to, "move destination", { mustExist: false });
			if (lstatIfExists(dstFull) !== null) {
				throw new Error(`Refusing to overwrite existing destination during move: ${move.from} -> ${move.to}`);
			}
			fs.mkdirSync(path.dirname(dstFull), { recursive: true });
			assertSafeRepoTarget(canonicalRoot, move.to, "move destination", { mustExist: false });
			fs.renameSync(srcFull, dstFull);
		}

		for (const plan of editPlans) {
			const dstFull = assertSafeRepoTarget(canonicalRoot, plan.edit.targetPath, "write", { mustExist: false });
			fs.mkdirSync(path.dirname(dstFull), { recursive: true });
			assertSafeRepoTarget(canonicalRoot, plan.edit.targetPath, "write", { mustExist: false });
			fs.writeFileSync(dstFull, plan.nextContent, "utf8");
		}
	}

	const report: RebrandReport = {
		mode,
		root: absRoot,
		discoveryMethod,
		summary: {
			totalFilesScanned: files.length,
			binaryFilesSkipped,
			skippedContentPaths,
			externalOmpAdapterFiles,
			protectedLiteralPreservations,
			deletionEntries: deletions.length,
			deletedFilesTotal: deletions.reduce((sum, item) => sum + item.fileCount, 0),
			moveEntries: moves.length,
			movedFilesTotal: moves.reduce((sum, item) => sum + item.fileCount, 0),
			structuredResets,
			postDeletionTransforms,
			filesToEdit: editPlans.length,
			totalReplacements,
			totalLinesChanged,
		},
		deletions,
		moves,
		edits: editPlans.map(p => p.edit),
		ruleHitCounts,
		protectedLiteralCounts,
		stepCoverage: BLUEPRINT_STEPS.map(({ step, id, title, automated }) => ({ step, id, title, automated })),
		manualFollowUps: MANUAL_FOLLOW_UPS,
	};

	return { report, editPlans };
}

/** Read-only dry-run planner: computes exact deletions, moves, and edits without modifying disk. */
export function planRebrand(root: string): RebrandReport {
	return executeRebrand({ root, apply: false }).report;
}

/** Executes the full deterministic rebrand on `root` (idempotent). */
export function applyRebrand(root: string): RebrandReport {
	return executeRebrand({ root, apply: true }).report;
}

/** Format a concise human-readable report plus compact JSON summary block. */
export function formatHumanReport(report: RebrandReport): string {
	const s = report.summary;
	const lines: string[] = [
		`=== Momo Rebrand Report (${report.mode.toUpperCase()}) ===`,
		`Root: ${report.root} (discovery: ${report.discoveryMethod})`,
		"",
		"Summary:",
		`  Files scanned:                  ${s.totalFilesScanned}`,
		`  Binary files skipped:           ${s.binaryFilesSkipped}`,
		`  Protected skip-content files:   ${s.skippedContentPaths}`,
		`  External omp-adapter files:     ${s.externalOmpAdapterFiles}`,
		`  Protected literal matches kept: ${s.protectedLiteralPreservations}`,
		`  Deletions planned:              ${s.deletionEntries} entries (${s.deletedFilesTotal} files)`,
		`  Moves planned:                  ${s.moveEntries} entries (${s.movedFilesTotal} files)`,
		`  Structured resets:              ${s.structuredResets}`,
		`  Post-deletion transforms:       ${s.postDeletionTransforms}`,
		`  Files to edit:                  ${s.filesToEdit} (${s.totalReplacements} replacements, ${s.totalLinesChanged} lines)`,
	];

	if (report.deletions.length > 0) {
		lines.push("", "Planned Deletions:");
		for (const d of report.deletions) {
			lines.push(`  [Step ${d.step} / ${d.category}] ${d.path} (${d.kind}, ${d.fileCount} files)`);
		}
	}

	if (report.moves.length > 0) {
		lines.push("", "Planned Moves:");
		for (const m of report.moves) {
			lines.push(`  [Step ${m.step} / ${m.category}] ${m.from} -> ${m.to} (${m.kind}, ${m.fileCount} files)`);
		}
	}

	const topRules = Object.entries(report.ruleHitCounts)
		.sort((a, b) => b[1] - a[1])
		.slice(0, 15);
	if (topRules.length > 0) {
		lines.push("", "Top Content Rules:");
		for (const [ruleId, count] of topRules) {
			lines.push(`  ${ruleId.padEnd(36)} ${count}`);
		}
	}

	const keptLiterals = Object.entries(report.protectedLiteralCounts).sort((a, b) => b[1] - a[1]);
	if (keptLiterals.length > 0) {
		lines.push("", "Protected Literal Preservations:");
		for (const [id, count] of keptLiterals) {
			lines.push(`  ${id.padEnd(36)} ${count}`);
		}
	}

	lines.push("", "Summary JSON:", JSON.stringify(report.summary, null, 2));
	return lines.join("\n");
}

function parseCliArgs(argv: readonly string[]): { apply: boolean; json: boolean; root: string } {
	let apply = false;
	let sawDryRun = false;
	let json = false;
	let root = process.cwd();

	for (let i = 0; i < argv.length; i++) {
		const arg = argv[i]!;
		if (arg === "--apply") {
			apply = true;
		} else if (arg === "--dry-run") {
			sawDryRun = true;
		} else if (arg === "--json") {
			json = true;
		} else if (arg === "--root") {
			const value = argv[++i];
			if (!value) throw new Error("--root requires a directory argument");
			root = path.resolve(value);
		} else {
			throw new Error(`Unknown option: ${arg}`);
		}
	}

	if (apply && sawDryRun) {
		throw new Error("Cannot pass both --dry-run and --apply");
	}
	return { apply, json, root };
}

const isMain = typeof process.argv[1] === "string" && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);

if (isMain) {
	try {
		const opts = parseCliArgs(process.argv.slice(2));
		const report = opts.apply ? applyRebrand(opts.root) : planRebrand(opts.root);
		if (opts.json) {
			console.log(JSON.stringify(report, null, 2));
		} else {
			console.log(formatHumanReport(report));
		}
	} catch (error) {
		const message = error instanceof Error ? error.message : String(error);
		console.error(`rebrand-momo apply error: ${message}`);
		process.exit(1);
	}
}
