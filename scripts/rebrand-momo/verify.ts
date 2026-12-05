#!/usr/bin/env bun
/**
 * Post-cutover brand verification scanner for Stage 2 (OMPdesk -> Momo).
 *
 * Usage:
 *   bun scripts/rebrand-momo/verify.ts [--root <dir>] [--json]
 *
 * Exits 0 when clean, 1 when any stray legacy/brand/omp-compat leak or damaged KEEP anchor is detected.
 */

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { discoverFiles } from "./apply";
import {
	isBinaryBuffer,
	isExternalOmpAdapterPath,
	isSkippedContentPath,
	PATH_DELETIONS,
	PROTECTED_LITERALS,
	toPosixPath,
} from "./manifest";

export type AuditSeverity = "error";

export type AuditCategory =
	| "forbidden-path"
	| "retired-path"
	| "stray-ompdesk"
	| "stray-seucode"
	| "stray-old-repo"
	| "stray-bundle-id"
	| "stray-omp-compat"
	| "stray-env-var"
	| "stray-scheme-or-protocol"
	| "damaged-keep-anchor";

export interface AuditFinding {
	readonly category: AuditCategory;
	readonly severity: AuditSeverity;
	readonly file: string;
	readonly line: number;
	readonly column: number;
	readonly match: string;
	readonly snippet: string;
	readonly message: string;
}

export interface VerifyOptions {
	readonly root: string;
}

export interface VerifyReport {
	readonly ok: boolean;
	readonly root: string;
	readonly discoveryMethod: "git" | "fs";
	readonly summary: {
		readonly filesScanned: number;
		readonly binaryFilesSkipped: number;
		readonly allowlistedFilesSkipped: number;
		readonly externalOmpAdapterFilesChecked: number;
		readonly totalFindings: number;
		readonly findingsByCategory: Readonly<Record<string, number>>;
	};
	readonly findings: readonly AuditFinding[];
}

interface ContentAuditCheck {
	readonly category: AuditCategory;
	readonly pattern: RegExp;
	readonly message: string;
}

const CONTENT_AUDIT_CHECKS: readonly ContentAuditCheck[] = [
	{
		category: "stray-old-repo",
		pattern: /(?:seuput-inc|SeuPut0705)\/ompdesk(?![-a-zA-Z0-9])/gi,
		message: "Legacy repository slug still points to ompdesk instead of seuput-inc/momo.",
	},
	{
		category: "stray-bundle-id",
		pattern: /com\.seuput\.ompdesk/gi,
		message: "Legacy bundle ID / AUMID com.seuput.ompdesk must be com.seuput.momo.",
	},
	{
		category: "stray-omp-compat",
		pattern: /\bomp-compat(?:\.json)?\b/gi,
		message: "Retired omp-compat workflow/branch/URL reference remains.",
	},
	{
		category: "stray-seucode",
		pattern: /\bseucode\b/gi,
		message: "Retired pre-rename seucode reference remains (Momo ships with zero legacy migration).",
	},
	{
		category: "stray-env-var",
		pattern: /\bOMP_GUI_OMPDESK_ROLES\b/g,
		message: "Legacy OMP_GUI_OMPDESK_ROLES env var must be OMP_GUI_MOMO_ROLES.",
	},
	{
		category: "stray-scheme-or-protocol",
		pattern:
			/\b(?:app:\/\/ompdesk|omp-media|X-Ompdesk-Import|application\/x-ompdesk-file|__Host-ompdesk|ompdesk\.v1)\b/gi,
		message: "Legacy origin, media scheme/host/registration, header, cookie, or WebSocket subprotocol remains.",
	},
	{
		category: "stray-scheme-or-protocol",
		pattern:
			/parsed\.protocol\s*[!=]==?\s*["']omp:["']|const LINK_SCHEME:\s*&str\s*=\s*"omp"|parsed\.scheme\(\)\s*[!=]=\s*"omp"|CFBundleURLSchemes:\s*\["omp"\]|<key>CFBundleURLSchemes<\/key><array><string>omp<\/string><\/array>|schemes\.includes\("omp"\)|CFBundleURLSchemes\.0 raw[^\n]*grep -Fxq? omp\b|HKCU\\\\?Software\\\\?Classes\\\\?omp\b/g,
		message: "Legacy omp: URL protocol registration or deep-link parser remains (must be momo).",
	},
	{
		category: "stray-scheme-or-protocol",
		pattern: /\bomp:\/\/(?![a-zA-Z0-9._/-]+\.md(?:#[a-zA-Z0-9._-]+)?\b)[a-zA-Z0-9._/?#=-]*/g,
		message: "OS deep-link omp:// URI must be migrated to momo:// (only stock omp://*.md doc links are allowed).",
	},
	{
		category: "stray-ompdesk",
		pattern: /ompdesk/gi,
		message: "Stray ompdesk / OMPdesk / OMPDESK brand reference remains.",
	},
];

const RETIRED_PATH_SET = new Set(PATH_DELETIONS.map(d => toPosixPath(d.path)));

/** Mask allowed literal spans with equal-length spaces so line/column numbers remain exact. */
function maskAllowlistedSpans(line: string): string {
	let masked = line;
	for (const literal of PROTECTED_LITERALS) {
		const re = new RegExp(literal.pattern.source, literal.pattern.flags);
		masked = masked.replace(re, match => " ".repeat(match.length));
	}
	return masked;
}

/** Check KEEP anchors that must NOT be damaged by a rebrand. */
function checkKeepAnchors(absRoot: string, files: readonly string[], findings: AuditFinding[]): void {
	const fileSet = new Set(files);

	// 1. Third-party momobot MIT notice must stay intact if present.
	if (fileSet.has("LICENSES/MIT-momobot.txt")) {
		const text = fs.readFileSync(path.join(absRoot, "LICENSES/MIT-momobot.txt"), "utf8");
		if (!/MIT License/i.test(text) || !/CopilotKit/i.test(text)) {
			findings.push({
				category: "damaged-keep-anchor",
				severity: "error",
				file: "LICENSES/MIT-momobot.txt",
				line: 1,
				column: 1,
				match: "CopilotKit",
				snippet: text.slice(0, 120).trim(),
				message: "Third-party MIT-momobot.txt license attribution was altered or stripped.",
			});
		}
	}

	// 2. Formal toolchain.json must keep pointing to external companion repo seuput-inc/ompdesk-formal-tools.
	const toolchainPath = "resources/momo-builtin/formal/skills/momo-formal-verify/assets/toolchain.json";
	if (fileSet.has(toolchainPath)) {
		const text = fs.readFileSync(path.join(absRoot, toolchainPath), "utf8");
		if (!text.includes("seuput-inc/ompdesk-formal-tools")) {
			findings.push({
				category: "damaged-keep-anchor",
				severity: "error",
				file: toolchainPath,
				line: 1,
				column: 1,
				match: "seuput-inc/ompdesk-formal-tools",
				snippet: text.slice(0, 120).trim(),
				message: "Formal verification toolchain.json lost external companion repo seuput-inc/ompdesk-formal-tools.",
			});
		}
	}

	// 3. External omp adapter files must not have corrupted stock omp identifiers into momo.
	const corruptionPatterns: readonly { pattern: RegExp; message: string }[] = [
		{
			pattern: /@oh-my-momo\//g,
			message: "Stock @oh-my-pi/* package scope was accidentally rewritten to @oh-my-momo/.",
		},
		{
			pattern: /\bwindow\.momo\b/g,
			message: "External IPC surface window.omp was accidentally rewritten to window.momo.",
		},
		{
			pattern: /\bMOMO_GUI_/g,
			message: "Internal OMP_GUI_* env var was accidentally rewritten to MOMO_GUI_*.",
		},
		{
			pattern: /\bmomo:\/\/[a-zA-Z0-9._/-]+\.md\b/g,
			message: "Stock omp://*.md documentation URI was accidentally rewritten to momo://*.md.",
		},
	];

	for (const rel of files) {
		if (isSkippedContentPath(rel)) continue;
		const abs = path.join(absRoot, rel);
		const buf = fs.readFileSync(abs);
		if (isBinaryBuffer(rel, buf)) continue;
		const lines = buf.toString("utf8").split(/\r?\n/);
		for (let i = 0; i < lines.length; i++) {
			const rawLine = lines[i]!;
			for (const check of corruptionPatterns) {
				const re = new RegExp(check.pattern.source, check.pattern.flags);
				for (const match of rawLine.matchAll(re)) {
					findings.push({
						category: "damaged-keep-anchor",
						severity: "error",
						file: rel,
						line: i + 1,
						column: (match.index ?? 0) + 1,
						match: match[0],
						snippet: rawLine.trim().slice(0, 160),
						message: check.message,
					});
				}
			}
		}
	}
}

/** Run the post-cutover brand verification audit on `options.root`. */
export function verifyRebrand(options: VerifyOptions): VerifyReport {
	const absRoot = path.resolve(options.root);
	const { method: discoveryMethod, files } = discoverFiles(absRoot);
	const findings: AuditFinding[] = [];

	let binaryFilesSkipped = 0;
	let allowlistedFilesSkipped = 0;
	let externalOmpAdapterFilesChecked = 0;

	for (const rel of files) {
		const isAllowlisted = isSkippedContentPath(rel);
		if (isExternalOmpAdapterPath(rel)) {
			externalOmpAdapterFilesChecked++;
		}

		// Check 1: Path-level forbidden or retired names (unless allowlisted).
		if (!isAllowlisted) {
			if (RETIRED_PATH_SET.has(rel) || [...RETIRED_PATH_SET].some(retired => rel.startsWith(`${retired}/`))) {
				findings.push({
					category: "retired-path",
					severity: "error",
					file: rel,
					line: 0,
					column: 0,
					match: rel,
					snippet: rel,
					message: "Retired legacy migration or omp-compat path still exists.",
				});
			} else if (/ompdesk|seucode|omp-compat/i.test(rel)) {
				findings.push({
					category: "forbidden-path",
					severity: "error",
					file: rel,
					line: 0,
					column: 0,
					match: rel,
					snippet: rel,
					message: "File or directory path still contains ompdesk, seucode, or omp-compat.",
				});
			}
		}

		if (isAllowlisted) {
			allowlistedFilesSkipped++;
			continue;
		}

		const abs = path.join(absRoot, rel);
		const buffer = fs.readFileSync(abs);
		if (isBinaryBuffer(rel, buffer)) {
			binaryFilesSkipped++;
			continue;
		}

		const lines = buffer.toString("utf8").split(/\r?\n/);
		for (let i = 0; i < lines.length; i++) {
			const rawLine = lines[i]!;
			const maskedLine = maskAllowlistedSpans(rawLine);

			// Track character offsets already reported by more-specific rules so one token isn't double-counted.
			const claimedRanges: { start: number; end: number }[] = [];
			const isClaimed = (start: number, end: number): boolean =>
				claimedRanges.some(range => start >= range.start && end <= range.end);

			for (const check of CONTENT_AUDIT_CHECKS) {
				const re = new RegExp(check.pattern.source, check.pattern.flags);
				for (const match of maskedLine.matchAll(re)) {
					const start = match.index ?? 0;
					const end = start + match[0].length;
					if (isClaimed(start, end)) continue;
					claimedRanges.push({ start, end });
					findings.push({
						category: check.category,
						severity: "error",
						file: rel,
						line: i + 1,
						column: start + 1,
						match: rawLine.slice(start, end),
						snippet: rawLine.trim().slice(0, 160),
						message: check.message,
					});
				}
			}
		}
	}

	// Check 3: Verify KEEP anchors were not corrupted.
	checkKeepAnchors(absRoot, files, findings);

	const findingsByCategory: Record<string, number> = {};
	for (const finding of findings) {
		findingsByCategory[finding.category] = (findingsByCategory[finding.category] ?? 0) + 1;
	}

	return {
		ok: findings.length === 0,
		root: absRoot,
		discoveryMethod,
		summary: {
			filesScanned: files.length,
			binaryFilesSkipped,
			allowlistedFilesSkipped,
			externalOmpAdapterFilesChecked,
			totalFindings: findings.length,
			findingsByCategory,
		},
		findings,
	};
}

/** Format human-readable audit summary. */
export function formatVerifyReport(report: VerifyReport): string {
	const s = report.summary;
	const lines: string[] = [
		`=== Momo Brand Verification Audit (${report.ok ? "PASS" : "FAIL"}) ===`,
		`Root: ${report.root} (discovery: ${report.discoveryMethod})`,
		`Files scanned: ${s.filesScanned} (binary skipped: ${s.binaryFilesSkipped}, allowlisted: ${s.allowlistedFilesSkipped}, external omp-adapter: ${s.externalOmpAdapterFilesChecked})`,
		`Total findings: ${s.totalFindings}`,
	];

	if (!report.ok) {
		lines.push("", "Findings by category:");
		for (const [cat, count] of Object.entries(s.findingsByCategory).sort((a, b) => b[1] - a[1])) {
			lines.push(`  ${cat.padEnd(28)} ${count}`);
		}
		lines.push("", "Sample findings (up to 50):");
		for (const f of report.findings.slice(0, 50)) {
			const loc = f.line > 0 ? `${f.file}:${f.line}:${f.column}` : f.file;
			lines.push(`  [${f.category}] ${loc} — "${f.match}" (${f.message})`);
		}
	}

	return lines.join("\n");
}

function parseCliArgs(argv: readonly string[]): { json: boolean; root: string } {
	let json = false;
	let root = process.cwd();
	for (let i = 0; i < argv.length; i++) {
		const arg = argv[i]!;
		if (arg === "--json") {
			json = true;
		} else if (arg === "--root") {
			const value = argv[++i];
			if (!value) throw new Error("--root requires a directory argument");
			root = path.resolve(value);
		} else {
			throw new Error(`Unknown option: ${arg}`);
		}
	}
	return { json, root };
}

const isMain = typeof process.argv[1] === "string" && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);

if (isMain) {
	try {
		const opts = parseCliArgs(process.argv.slice(2));
		const report = verifyRebrand({ root: opts.root });
		if (opts.json) {
			console.log(JSON.stringify(report, null, 2));
		} else {
			console.log(formatVerifyReport(report));
		}
		process.exit(report.ok ? 0 : 1);
	} catch (error) {
		const message = error instanceof Error ? error.message : String(error);
		console.error(`rebrand-momo verify error: ${message}`);
		process.exit(1);
	}
}
