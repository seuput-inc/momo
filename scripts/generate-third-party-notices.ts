/**
 * Writes THIRD_PARTY_NOTICES.txt: the license and copyright text of every third-party
 * component the packaged app ships. `--check` fails when the checked-in file is stale
 * (`bun run licenses:check`); `bun run gen:licenses` rewrites it.
 *
 * What ships: electron-builder packs `out/**` and no node_modules, so a package is in
 * the app when main, preload or the renderer bundle it. The shipped set is taken as the
 * production closure of package.json `dependencies` (plus `optionalDependencies` that
 * are installed), read from node_modules. The Rust crates of the binaries Momo builds are in sections 3 to 7, each
 * of their license texts once in section 8 (`crateSections`); the system WebView is the OS's, and no Electron or CEF
 * ships. This is a superset of
 * what Rollup tree-shook into `out/`, never a subset. The few devDependencies the
 * bundles import are type-only (unified, remark-parse, micromark-*), so none are added.
 * A package built for some platforms only (its package.json names `os` or `cpu`: a
 * prebuilt native addon such as `@napi-rs/canvas-win32-x64-msvc`) is left out: no bundle
 * can carry a `.node` file, and which one is installed depends on the machine, so the
 * file would differ between the computers that check it.
 *
 * Dependency-free and deterministic: sorted names, no dates, LF line endings.
 */
import { existsSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import aiMemorySource from "../native/memory/momo.json" with { type: "json" };
import interfacesPin from "../resources/momo-builtin/interfaces/interfaces-config.json" with { type: "json" };
import mattPin from "../resources/momo-builtin/matt/matt-config.json" with { type: "json" };
import ponytailPin from "../resources/momo-builtin/ponytail/ponytail-config.json" with { type: "json" };
import agentDesktopPin from "./agent-desktop-pin.json" with { type: "json" };
import { committedCrateList, unlicensedNote, type WorkspaceName } from "./gen-crate-notices";

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const OUTPUT = join(ROOT, "THIRD_PARTY_NOTICES.txt");

interface PackageJson {
	name: string;
	version: string;
	license?: string | { type?: string };
	licenses?: { type?: string }[];
	dependencies?: Record<string, string>;
	optionalDependencies?: Record<string, string>;
	os?: string[];
	cpu?: string[];
}

interface Component {
	name: string;
	version: string;
	spdx: string;
	text: string;
	dir: string;
}

/** SPDX ids (or `OR` alternatives containing one) that may be distributed inside an Apache-2.0 product. MPL-2.0 is weak copyleft: allowed, reported in the audit. */
const PERMISSIVE = new Set([
	"MIT",
	"MIT-0",
	"ISC",
	"BSD-2-Clause",
	"BSD-3-Clause",
	"0BSD",
	"Apache-2.0",
	"BlueOak-1.0.0",
	"MPL-2.0",
	"Unlicense",
	"CC0-1.0",
	"Python-2.0",
	"OFL-1.1",
	"Zlib",
	"CC-BY-4.0",
	"WTFPL",
]);

const LICENSE_FILE = /^(licen[sc]e|copying|notice)(\.|-|$)/i;

function readJson(file: string): PackageJson {
	return JSON.parse(readFileSync(file, "utf8")) as PackageJson;
}

/** Node resolution of a package directory: `from/node_modules/<name>`, then each parent's. */
function findPackageDir(name: string, from: string): string | undefined {
	let dir = from;
	for (;;) {
		const candidate = join(dir, "node_modules", name);
		if (existsSync(join(candidate, "package.json"))) return candidate;
		const parent = dirname(dir);
		if (parent === dir) return undefined;
		dir = parent;
	}
}

function declaredLicense(pkg: PackageJson): string {
	if (typeof pkg.license === "string") return pkg.license;
	if (pkg.license?.type) return pkg.license.type;
	const legacy = pkg.licenses?.map(entry => entry.type).filter(Boolean);
	if (legacy?.length) return legacy.join(" OR ");
	return "UNKNOWN";
}

/** The package's license and notice files, in name order, joined; empty when it has none. */
function licenseText(dir: string): string {
	const files = readdirSync(dir)
		.filter(name => LICENSE_FILE.test(name))
		.sort();
	const parts: string[] = [];
	for (const name of files) {
		const full = join(dir, name);
		try {
			parts.push(readFileSync(full, "utf8").replace(/\r\n?/g, "\n").trim());
		} catch {
			// A directory such as `licenses/`: not a file text.
		}
	}
	return parts.filter(Boolean).join("\n\n");
}

function collect(): { components: Component[]; missing: string[] } {
	const rootPkg = readJson(join(ROOT, "package.json"));
	const seen = new Map<string, Component>();
	const missing: string[] = [];

	const visit = (name: string, from: string, optional: boolean): void => {
		const dir = findPackageDir(name, from);
		if (!dir) {
			if (!optional) missing.push(name);
			return;
		}
		const pkg = readJson(join(dir, "package.json"));
		if (pkg.os || pkg.cpu) return;
		const key = `${pkg.name}@${pkg.version}`;
		if (seen.has(key)) return;
		seen.set(key, {
			name: pkg.name,
			version: pkg.version,
			spdx: declaredLicense(pkg),
			text: licenseText(dir),
			dir: dir.slice(ROOT.length + 1),
		});
		for (const dep of Object.keys(pkg.dependencies ?? {})) visit(dep, dir, false);
		for (const dep of Object.keys(pkg.optionalDependencies ?? {})) visit(dep, dir, true);
	};

	for (const dep of Object.keys(rootPkg.dependencies ?? {})) visit(dep, ROOT, false);
	for (const dep of Object.keys(rootPkg.optionalDependencies ?? {})) visit(dep, ROOT, true);
	const components = [...seen.values()].sort((a, b) =>
		a.name === b.name ? a.version.localeCompare(b.version) : a.name.localeCompare(b.name),
	);
	return { components, missing };
}

/** First line that states a copyright, to head a group with. */
function copyrightLines(text: string): string[] {
	return text
		.split("\n")
		.map(line => line.trim())
		.filter(line => /copyright|\(c\)|©/i.test(line) && line.length < 200);
}

function isPermissive(spdx: string): boolean {
	const ids = spdx
		.replace(/[()]/g, " ")
		.split(/\s+(?:OR|AND)\s+/)
		.map(id => id.trim());
	return ids.some(id => PERMISSIVE.has(id));
}

const RULE = "=".repeat(78);
const THIN = "-".repeat(78);

/** The MIT License's terms, shared by the palettes credited above their copyright lines. */
/** The Orca commit the chat port (docs/design/orca-chat-port-plan.md) reads, and the files each step adapted. */
const ORCA_CHAT_PORT_COMMIT = "d75eb51c0c1a4f66ce5be4c6287d2d9cc27b878f";
const ORCA_NC = "src/renderer/src/components/native-chat";
const ORCA_SC = "src/shared/native-chat";
const ORCA_CHAT_PORT_FILES: Array<[momo: string, orca: string[]]> = [
	[
		"src/renderer/components/chat/cards/CardFrame.tsx",
		[`${ORCA_NC}/NativeChatCardFrame.tsx`, "NativeChatOfferActions.tsx"],
	],
	["src/renderer/components/chat/cards/DividerRow.tsx", [`${ORCA_NC}/NativeChatDividerRow.tsx`]],
	[
		"src/renderer/components/chat/reasoning/ReasoningRow.tsx",
		[`${ORCA_NC}/messages/reasoning/NativeChatReasoningRow.tsx`, "NativeChatReasoningDisclosure.tsx"],
	],
	["src/shared/chat/reasoning-headline.ts", [`${ORCA_SC}/transcript/row-content/native-chat-reasoning-row.ts`]],
	["src/shared/chat/duration.ts", [`${ORCA_SC}/transcript/turns/native-chat-turn-status.ts`]],
	["src/renderer/components/tools/ToolCard.tsx (the step row)", [`${ORCA_NC}/tools/lines/NativeChatToolLine.tsx`]],
	[
		"src/renderer/components/tools/renderers/ReadGroupCard.tsx (its row)",
		[`${ORCA_NC}/tools/lines/NativeChatToolLine.tsx`],
	],
	["src/renderer/components/chat/work/StepGroups.tsx (its row)", [`${ORCA_NC}/tools/lines/NativeChatToolLine.tsx`]],
	["src/renderer/components/tools/renderers/ToolTextPreview.tsx", [`${ORCA_NC}/tools/lines/NativeChatToolOutput.tsx`]],
	[
		"src/renderer/lib/diff.tsx (the chat variant of DiffView)",
		[`${ORCA_NC}/tools/diffs/NativeChatDiffCard.tsx`, "NativeChatDiffView.tsx"],
	],
	[
		"src/renderer/components/chat/rows/MessageTimestamp.tsx",
		[`${ORCA_NC}/messages/rows/NativeChatMessageTimestamp.tsx`],
	],
	[
		"the yesterday form of formatClock and formatClockFull in src/renderer/lib/format.ts",
		[`${ORCA_SC}/transcript/messages/native-chat-message-time.ts`],
	],
	[
		"the user turn's layout in src/renderer/styles/components.css (.omp-user-turn, .omp-message-actions)",
		[`${ORCA_NC}/messages/rows/NativeChatUserMessageRow.tsx`],
	],
	[
		"src/renderer/components/chat/disclosure-store.ts and disclosure-store.test.tsx",
		[`${ORCA_NC}/messages/disclosure/native-chat-disclosure-store.ts`, "native-chat-expanded-keys.ts"],
	],
	["useToday in src/renderer/lib/now-tick.ts", [`${ORCA_NC}/messages/rows/NativeChatMessageTimestamp.tsx`]],
	[
		"src/renderer/components/chat/cards/EventRow.tsx",
		[`${ORCA_NC}/messages/events/NativeChatEventRow.tsx`, "native-chat-inline-chip.ts"],
	],
	[
		"src/renderer/components/chat/CiNote.tsx (its row)",
		[`${ORCA_NC}/messages/notices/NativeChatPullRequestEventLine.tsx`],
	],
	[
		"src/renderer/components/chat/ComputerUseNote.tsx (its row)",
		[`${ORCA_NC}/messages/events/NativeChatEventRow.tsx`],
	],
	[
		"src/shared/chat/tool-run-sentence.ts and tool-run-sentence.test.ts",
		[`${ORCA_SC}/tools/native-chat-tool-run-sentence.ts`, "native-chat-tool-icon.ts"],
	],
	["src/renderer/components/chat/work/run-sentence-words.ts", [`${ORCA_SC}/tools/native-chat-tool-run-sentence.ts`]],
	[
		"src/renderer/components/chat/ExecutionGroup.tsx (the head: turn status and run header)",
		[
			`${ORCA_NC}/conversation/turns/NativeChatWorkingStatus.tsx`,
			`${ORCA_NC}/tools/runs/NativeChatToolRun.tsx`,
			`${ORCA_SC}/transcript/turns/native-chat-turn-status.ts`,
		],
	],
	[
		"src/renderer/components/chat/LiveStepPeek.tsx (the run clock and the live line words)",
		[
			`${ORCA_NC}/conversation/turns/NativeChatWorkingStatus.tsx`,
			`${ORCA_NC}/messages/reasoning/NativeChatTurnActivityLine.tsx`,
		],
	],
	[
		"src/renderer/components/tools/ToolCard.tsx (the exit code and the MCP server / tool name on the row)",
		[`${ORCA_NC}/tools/lines/NativeChatToolAnnotations.tsx`],
	],
	[
		"src/renderer/components/chat/RestartNote.tsx (its line)",
		[
			`${ORCA_NC}/messages/notices/NativeChatNoticeRow.tsx`,
			`${ORCA_NC}/messages/notices/agent-session-restart-note-text.ts`,
		],
	],
	[
		"src/renderer/components/chat/cards/DetailsDisclosure.tsx, used by chat/TurnErrorNotice.tsx",
		[`${ORCA_NC}/messages/diagnostics/NativeChatProviderDetails.tsx`],
	],
	[
		"src/renderer/components/tools/renderers/WebSearchRenderer.tsx (the results list)",
		[`${ORCA_NC}/tools/lines/NativeChatToolAnnotations.tsx`],
	],
	[
		"src/renderer/components/chat/ChatStream.tsx (the empty transcript's head)",
		[`${ORCA_NC}/host-access/NativeChatEmptyState.tsx`, "native-chat-empty-state.css"],
	],
	[
		"src/renderer/components/chat/MessageBubble.tsx and ChatStream.tsx (the latest response's controls)",
		[`${ORCA_NC}/messages/rows/NativeChatAssistantMessageRow.tsx`],
	],
	[
		"src/renderer/components/chat/CodeBlock.tsx and FigureHeader.tsx (the code block's header and margins)",
		[`${ORCA_NC}/markdown/code/NativeChatCodeBlock.tsx`],
	],
	[
		"src/renderer/lib/remark-list-item-numbers.ts (typed list numbers)",
		[
			`${ORCA_NC}/markdown/native-chat-markdown-list-item-numbers.ts`,
			"src/shared/markdown/chat-list-item-numbers.ts",
		],
	],
	[
		"src/renderer/lib/markdown-word-fade.tsx and the StreamingText fade window (streaming word fade)",
		[
			"src/renderer/src/components/comment-markdown/comment-markdown-word-fade.ts",
			"src/renderer/src/components/comment-markdown/CommentMarkdownWords.tsx",
			`${ORCA_NC}/markdown/use-native-chat-paced-text.ts`,
			`${ORCA_NC}/markdown/native-chat-markdown.css`,
			"src/shared/native-chat/transcript/row-content/native-chat-text-reveal.ts",
		],
	],
	[
		"src/renderer/components/common/ZoomableImage.tsx and ImageViewer.tsx (the transcript image gallery: scope, ends, focus recovery, step announcement)",
		[
			`${ORCA_NC}/media/images/gallery/NativeChatImageGalleryDialog.tsx`,
			`${ORCA_NC}/media/images/gallery/NativeChatImageGallery.tsx`,
			`${ORCA_NC}/media/images/gallery/native-chat-image-gallery-capture.ts`,
		],
	],
	[
		"src/renderer/components/chat/kept-selection.ts (a selection made while a reply streams stays selected)",
		[`${ORCA_NC}/markdown/use-kept-math-selection.ts`],
	],
	[
		"src/renderer/components/common/gallery-rows.ts (an open gallery checks its pictures' rows)",
		[`${ORCA_NC}/media/images/gallery/NativeChatImageGallery.tsx`],
	],
	[
		"src/renderer/components/chat/viewport/row-measurements.ts (kept estimates and a restored layout)",
		[
			`${ORCA_NC}/viewport/virtualization/use-native-chat-retired-measurements.ts`,
			`${ORCA_NC}/viewport/navigation/use-native-chat-reading-position.ts`,
		],
	],
	[
		"src/renderer/components/chat/viewport/reader-scroll-input.ts (which reader input leaves the tail)",
		[
			`${ORCA_NC}/viewport/scroll/native-chat-reader-scroll-input.ts`,
			`${ORCA_NC}/viewport/scroll/native-chat-autoscroll.ts`,
		],
	],
	[
		"src/renderer/components/chat/ChatStream.tsx (a returning reader brought to the New line, its announcement, Jump to latest held back near the end)",
		[
			`${ORCA_NC}/viewport/new-rows/NativeChatNewRowsMarker.tsx`,
			`${ORCA_NC}/viewport/new-rows/native-chat-new-rows-marker.ts`,
			`${ORCA_NC}/viewport/scroll/native-chat-autoscroll.ts`,
		],
	],
	[
		"src/renderer/components/chat/viewport/find-query.ts, find-match.ts and find-reveal.ts (folded rows open on a match; nested boxes scroll to it)",
		[`${ORCA_NC}/viewport/find/native-chat-find-query.ts`, `${ORCA_NC}/viewport/find/native-chat-find-visibility.ts`],
	],
	[
		"src/renderer/components/dialogs/prompt/PromptCard.tsx and QuestionCard.tsx (a prompt card folds to a strip; a pick shows before the next question; each step opens at its top)",
		[
			`${ORCA_NC}/prompts/NativeChatPromptCollapse.tsx`,
			`${ORCA_NC}/prompts/use-native-chat-question-auto-advance.ts`,
			`${ORCA_NC}/prompts/use-native-chat-question-step-height.ts`,
			"src/shared/native-chat/input/questions/native-chat-question-auto-advance.ts",
		],
	],
	[
		"src/renderer/components/dialogs/prompt/ApprovalCard.tsx, PromptCard.tsx and common/ChoiceList.tsx (the approval card's default answer reached by the first Tab; its arguments three lines with Details)",
		[
			`${ORCA_NC}/prompts/NativeChatApprovalCard.tsx`,
			`${ORCA_NC}/prompts/NativeChatApprovalOption.tsx`,
			`${ORCA_NC}/prompts/use-native-chat-approval-quiet-detail.ts`,
		],
	],
	[
		"src/renderer/components/dialogs/prompt/QuestionCard.tsx (the question card's keys: up and down over the options and the answer field, left and right between questions)",
		[`${ORCA_NC}/prompts/use-native-chat-question-keys.ts`],
	],
	[
		'src/renderer/components/dialogs/prompt/QuestionCard.tsx (the question card\'s name and header say its step: "Question 2 of 3", "2 of 3" after an answered step\'s check)',
		[`${ORCA_NC}/prompts/NativeChatQuestionCardHeader.tsx`],
	],
	[
		"src/renderer/components/layout/composer/CompletionList.tsx (the / and @ menus: group headings, two-line rows, matches in bold text)",
		[
			`${ORCA_NC}/NativeChatPickerGroupHeading.tsx`,
			`${ORCA_NC}/NativeChatMentionOption.tsx`,
			`${ORCA_NC}/composer/pickers/NativeChatPickerParts.tsx`,
			`${ORCA_NC}/composer/pickers/NativeChatAutocompleteMenus.tsx`,
		],
	],
	[
		"src/renderer/components/layout/composer/ContextUsagePopover.tsx (the context ring: its track, its colour below a warning, the delayed hover open and close, focus kept on a press)",
		[`${ORCA_NC}/usage/NativeChatContextUsageRing.tsx`],
	],
	[
		"src/renderer/components/common/SelectionActions.tsx (the selection offer opens where the pointer was released, its left edge there, and follows the text)",
		[`${ORCA_NC}/selection-quotes/SelectionAddToChatPopover.tsx`],
	],
];

const MIT_TEXT = [
	"Permission is hereby granted, free of charge, to any person obtaining a copy of the palettes",
	'and associated documentation files (the "Software"), to deal in the Software without',
	"restriction, including without limitation the rights to use, copy, modify, merge, publish,",
	"distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the",
	"Software is furnished to do so, subject to the following conditions:",
	"",
	"The above copyright notice and this permission notice shall be included in all copies or",
	"substantial portions of the Software.",
	"",
	'THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING',
	"BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND",
	"NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM,",
	"DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,",
	"OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.",
].join("\n");

function vendoredSections(): string {
	const read = (rel: string): string => readFileSync(join(ROOT, rel), "utf8").replace(/\r\n?/g, "\n").trim();
	const { impeccable } = interfacesPin;
	const aiMemoryLicense = read("LICENSES/ai-memory-LICENSE");
	const pstackLicense = read("LICENSES/MIT-pstack.txt");
	const eccLicense = read("LICENSES/MIT-ecc.txt");
	const proofLicense = read("LICENSES/proof-skills-MIT.txt");
	const eccPin = JSON.parse(read("resources/momo-builtin/ecc/ecc-config.json")) as {
		commit: string;
		version: string;
	};
	const pstackPin = JSON.parse(read("resources/momo-builtin/pstack/pstack-config.json")) as {
		commit: string;
		version: string;
	};
	const lobeLicense = read("LICENSES/MIT-lobe-icons.txt");
	const orcaLicense = read("LICENSES/MIT-orca.txt");
	return [
		[
			"Mixdog (https://github.com/tribgames/mixdog)",
			"Copyright (c) 2026 tribgames. Licensed under the Apache License, Version 2.0 (full text:",
			"LICENSES/Apache-2.0.txt, shipped beside this file). The adapted parts were modified for",
			"Momo. Source revision read: c088221d889a9ca2d8a3366b878df97604de5f5e.",
			"",
			"Ported files (Momo file <- Mixdog file, both relative to their repo root):",
			"",
			"- src/renderer/lib/markdown-paths.ts",
			"  <- apps/desktop/src/renderer/markdown-plugins.ts (path mention grammar:",
			"     prose/inline-code path patterns, trailing line references, known file",
			"     names and extensions)",
			"- src/renderer/lib/remark-cjk.ts",
			"  <- apps/desktop/src/renderer/markdown-plugins.ts",
			"     (repairAdjacentStrongPunctuation, trimAutolinkCjkSuffix)",
		].join("\n"),
		[
			"A2UI (https://github.com/a2ui-project/a2ui)",
			"Copyright 2025 Google LLC. Licensed under the Apache License, Version 2.0 (full text:",
			"LICENSES/Apache-2.0.txt, shipped beside this file). The npm package @a2ui/web_core is listed in",
			"section 1; the files below are derived from the A2UI specification and are modified by SeuPut.",
			"",
			"- resources/gui-bridge/modes/a2ui-catalog.json",
			"  <- catalogs/basic/v1/catalog.json (no Video or AudioPlayer, Image.url a literal string,",
			"     TextField without the obscured variant, a Chart component added)",
			"- resources/gui-bridge/modes/a2ui-schema.json",
			"  <- specification/v1_0/json/agent_to_renderer.json and common_types.json, merged with the",
			"     catalog into one schema by scripts/gen-a2ui-schema.ts",
			"- src/shared/a2ui-spec-cases.json",
			"  <- specification/v1_0/test/cases/*.json (used as test fixtures only; not shipped)",
			"",
			'"A2UI" names the protocol only; its use implies no endorsement by Google LLC.',
		].join("\n"),
		[
			"meshoptimizer (https://github.com/zeux/meshoptimizer)",
			"Model3D uses the meshoptimizer decoder bundled with Three.js in",
			"three/examples/jsm/libs/meshopt_decoder.module.js, including its WebAssembly code.",
			"The MIT license is reproduced below and in LICENSES/MIT-meshoptimizer.txt.",
			"",
			read("LICENSES/MIT-meshoptimizer.txt"),
		].join("\n"),
		[
			"momobot",
			"A bot's drawn face, its spring rig and its acting are adapted from momobot, licensed under the MIT",
			"License (full text below and in LICENSES/MIT-momobot.txt). The adapted parts were modified for",
			"Momo. Source revision read: d4558504f6bcb5567db2204423f999c3b9550ea1.",
			"",
			"Ported files (Momo file <- momobot file, both relative to their repo root):",
			"",
			"- src/renderer/lib/bot-face.ts <- app/src/lib/agents/bot-face.ts",
			"- src/renderer/lib/bot-face-rig.ts <- app/src/lib/agents/avatar-rig.ts",
			"- src/renderer/lib/bot-face-acting.ts <- app/src/lib/agents/avatar-acting.ts",
			"- src/renderer/lib/bot-face-motion.ts <- app/src/lib/agents/avatar-motion.ts",
			"- src/renderer/components/common/BotFace.tsx",
			"  <- app/src/components/agents/bot-face.tsx, app/src/components/agents/abstract-avatar.tsx",
			"",
			read("LICENSES/MIT-momobot.txt"),
		].join("\n"),
		[
			`ai-memory ${aiMemorySource.version} (https://github.com/akitaonrails/ai-memory, tag ${aiMemorySource.upstreamTag})`,
			"The source (vendored in native/memory/, with Momo's changes) is built by Momo into the binary",
			"(ai-memory / ai-memory.exe) that ships inside the app under resources/ai-memory-bin/ as its memory.",
			"Licensed under the MIT License (full text below, in LICENSES/ai-memory-LICENSE and in",
			"native/memory/LICENSE). The binary statically links the Rust crates listed in section 3, each under",
			"its own license.",
			"",
			aiMemoryLicense,
		].join("\n"),
		[
			"Momo's own native binaries (native/momo)",
			"Momo's own Rust source is built into the binaries that ship inside the app under momo-bin/ (momo /",
			"momo.exe, the command-line tool). They are Momo's, under the Apache License, Version 2.0 (LICENSE), and",
			"statically link the Rust crates listed in section 4, each under its own license.",
		].join("\n"),
		[
			`agent-desktop ${agentDesktopPin.version} (https://github.com/${agentDesktopPin.repo}, tag v${agentDesktopPin.version})`,
			"The upstream release binaries (agent-desktop and agent-desktop-macos-helper on macOS, agent-desktop.exe",
			"on Windows) ship unmodified inside the app under agent-desktop-bin/, unpacked from the release archive",
			"scripts/agent-desktop-pin.json pins by scripts/build-agent-desktop.ts; on macOS they are re-signed with",
			"the app. Licensed under the Apache License, Version 2.0 (full text: LICENSES/agent-desktop-LICENSE,",
			"also shipped as agent-desktop-bin/LICENSE). Upstream publishes no NOTICE file.",
		].join("\n"),
		[
			"pstack engineering skills (https://github.com/cursor/plugins/tree/main/pstack)",
			`Copyright (c) 2026 Lauren Tan, licensed under the MIT License. Skills, playbooks and agent text copied from`,
			`pstack ${pstackPin.version} (cursor/plugins commit ${pstackPin.commit}) into resources/momo-builtin/pstack/ by`,
			"scripts/sync-pstack.ts. Changes: Cursor and Claude tool, agent and model names are replaced by omp and",
			"Momo ones, tdd and teach are renamed pstack-tdd and pstack-teach, and the Cursor-only parts (setup-pstack,",
			"poteto-help, make-bot-ui, Bugbot triage, the orchestrate playbook, the watch-pr and orch tools) are left out;",
			"the three formal-verification skills (create-/maintain-formal-verification-skill, statechart) are folded into",
			"the momo-formal-verify skill.",
			"Momo maintains the translated why and reflect skills and playbook descriptions from pstack 0.15.36",
			"(cursor/plugins commit c742dd61706fbacc1b95f1a20b7b988cf096ce6c) under the same MIT license.",
			"The license text is also in resources/momo-builtin/pstack/UPSTREAM-LICENSE.",
			"",
			pstackLicense,
		].join("\n"),
		[
			"proof-skills (https://github.com/opum-ai/proof-skills)",
			"Copyright (c) 2026 Opum AI, licensed under the MIT License. Its formal-verification skills (formal-verify,",
			"tlaplus-model, lean-model, proof-simplify: workflows, references, TLA+ patterns, Lean patterns and template,",
			"the findings schema, the correspondence template) are adapted into the built-in momo-formal-verify skill",
			"under resources/momo-builtin/formal/. Changes: Claude Code paths, the Artifact tool and the bash and python",
			"scripts are replaced by Momo and omp equivalents and by Bun TypeScript scripts written for Momo (the",
			"TLC runner and trace reducer, the Lean trust audit, the mutation runner, the report renderer and the",
			"verify-all runner are new code); the `src:` tags became `@code` tags; the Lean patterns build without",
			"plausible on the pinned Lean toolchain. The pstack create-/maintain-formal-verification-skill and statechart",
			"skills (MIT, Lauren Tan, license text above) are folded into the same skill; the statechart scripts under",
			"resources/momo-builtin/formal/skills/momo-formal-verify/scripts/statechart/ are copied from pstack with",
			"changes (bun, the shared TLC cache). The tools it downloads on first use (TLA+ tools, CommunityModules,",
			"Temurin JRE, elan, Lean) are fetched from their own releases at pinned versions and are not redistributed.",
			"",
			proofLicense,
		].join("\n"),
		[
			"ECC skills (https://github.com/affaan-m/ECC)",
			`Copyright (c) 2026 Affaan Mustafa, licensed under the MIT License. Skills and prompt commands copied from the ecc-pi-core ${eccPin.version} profile (pi/core, commit ${eccPin.commit}) into resources/momo-builtin/ecc/ by scripts/sync-ecc.ts. Changes: every skill is hidden from the model's skill list and reached through one generated index skill (ecc); the plan command is renamed ecc-plan; skills that duplicate the built-in pstack workflow are left out, references to them point at pstack's counterparts; Claude Code names and paths are replaced by omp ones. The license text is also in resources/momo-builtin/ecc/UPSTREAM-LICENSE.`,
			"",
			eccLicense,
		].join("\n"),
		[
			`Ponytail ${ponytailPin.version} (https://github.com/DietrichGebert/ponytail, commit ${ponytailPin.commit})`,
			"Six unmodified skill documents in resources/momo-builtin/ponytail/skills/. No plugin or hooks are bundled.",
			"Licensed under the MIT License (full text below and in LICENSES/MIT-ponytail.txt).",
			"",
			read("LICENSES/MIT-ponytail.txt"),
		].join("\n"),
		[
			`Interface skills ${interfacesPin.version} by Jakub Krehel (https://github.com/${interfacesPin.repo}, commit ${interfacesPin.commit})`,
			`${interfacesPin.curation.kept.length} skill folders (Markdown only) in resources/momo-builtin/interfaces/skills/, copied by scripts/sync-interfaces.ts.`,
			"Momo adds references to better-interface, better-ui and build-design. No plugin manifest or Codex metadata is bundled.",
			"Licensed under the MIT License (full text below and in LICENSES/MIT-interfaces.txt).",
			"",
			read("LICENSES/MIT-interfaces.txt"),
		].join("\n"),
		[
			`Impeccable ${impeccable.version} (https://github.com/${impeccable.repo}, commit ${impeccable.commit})`,
			"Copyright 2025 Paul Bakaus. Licensed under the Apache License, Version 2.0 (LICENSES/impeccable-LICENSE).",
			"Momo adapted the surface modes, project context, anti-slop checks and refinement guidance from",
			"skill/SKILL.src.md and skill/reference/ for the existing interface skills. The condensed guides live in",
			"resources/momo-builtin/interfaces/skills/better-interface/references/ and use Momo's native skill lookup.",
		].join("\n"),
		[
			`Matt Pocock's skills ${mattPin.version} (https://github.com/${mattPin.repo}, commit ${mattPin.commit})`,
			`${mattPin.curation.kept.length} engineering and productivity skills in resources/momo-builtin/matt/skills/. The Markdown and wizard template are copied unmodified. No plugin or installation scripts are loaded.`,
			"Licensed under the MIT License (full text below and in LICENSES/MIT-matt.txt).",
			"",
			read("LICENSES/MIT-matt.txt"),
		].join("\n"),
		[
			"dot-prop 10.2.0 (https://github.com/sindresorhus/dot-prop) and conf 16.0.0",
			"(https://github.com/sindresorhus/conf). dot-prop's parsePath and conf's own-property get, set and",
			"delete of a dotted key, which electron-store gave the preference files, are ported to Rust in",
			"native/momo/crates/agent/src/prefs/path.rs. Licensed under the MIT License (full text below and",
			"in LICENSES/MIT-sindresorhus.txt).",
			"",
			read("LICENSES/MIT-sindresorhus.txt"),
		].join("\n"),
		[
			"AI provider brand symbols of @lobehub/icons (@lobehub/icons-static-svg 1.95.1;",
			"Chutes: 1.102.0; https://github.com/lobehub/lobe-icons), Copyright (c) 2023 LobeHub,",
			"licensed under the MIT License (LICENSES/MIT-lobe-icons.txt). The monochrome SVG files",
			"are copied unmodified into",
			"src/renderer/assets/provider-marks/ and shown beside the provider they identify. The symbols",
			"are trademarks or logos of their owners (Anthropic, OpenAI, Google, xAI, DeepSeek, Meta,",
			"GitHub and the others) and identify those providers only; their use here implies no",
			"endorsement.",
			"",
			lobeLicense,
		].join("\n"),
		[
			"CLI account sign-in and verification in native/momo/crates/agent/src/accounts/ and the Add Account dialog.",
			"Adapted from the MIT-licensed sign-in and authenticated ACP probe in https://github.com/stablyai/orca",
			"at 89066b3a6a01b6f07f77336de4ce2f222dd5dc29: src/main/antigravity/antigravity-chat-sign-in.ts,",
			"antigravity-sign-in-url.ts, antigravity-host-acp.ts and native-credential-codec.ts in the same directory,",
			"and src/main/claude-accounts/sign-in/claude-login-session.ts and claude-pasted-code-login.ts.",
			"Account display metadata also references Orca commit 8d71246c6cf974cccb06cc73fea9b121cea8b4fe,",
			"src/main/codex-accounts/credentials/codex-auth-identity.ts and src/main/antigravity/native-credential-codec.ts.",
			"Antigravity ACP session discovery and Codex pagination in accounts/live.rs reference commit",
			"8d71246c6cf974cccb06cc73fea9b121cea8b4fe: src/main/antigravity/antigravity-acp-launch-spec.ts,",
			"src/main/codex/structured/catalog/codex-structured-model-catalog.ts.",
			"Paired sign-in adapts the prompt checks in commit 0f56430a6491cafaba0fb5b8683f25318506727b,",
			"src/main/codex-accounts/login/codex-device-auth-prompt.ts and",
			"src/main/claude-accounts/sign-in/claude-pasted-code-login.ts.",
			"Copyright (c) 2026 Lovecast Inc. The full license is in LICENSES/MIT-orca.txt and below.",
		].join("\n"),
		[
			"Account usage reads in native/momo/crates/agent/src/usage/active/ (claude.rs, codex.rs, antigravity.rs, mod.rs)",
			"and the usage popover's layout in src/renderer/components/usage/ (UsagePanel.tsx, UsageProviderDetail.tsx,",
			"UsageStrip.tsx). Adapted from the MIT-licensed usage readers and status bar usage popover in",
			"https://github.com/stablyai/orca at 4db0a2f44aebac539ffb4d351a8a7ae159f41ca4:",
			"src/main/rate-limits/providers/claude/ (claude-active-usage-fetch.ts, claude-oauth-usage-request.ts,",
			"claude-oauth-credentials.ts, claude-usage-window.ts), src/main/claude-accounts/runtime-auth/keychain.ts,",
			"src/main/rate-limits/providers/codex/ (codex-backend-auth.ts, codex-backend-usage-client.ts),",
			"src/main/rate-limits/providers/antigravity/ (antigravity-usage-fetcher.ts, antigravity-usage-command.ts,",
			"antigravity-usage-response.ts, antigravity-usage-error.ts), src/shared/agent-usage/display/",
			"grouped-usage-pool.ts and src/renderer/src/components/status-bar/usage/usage-roster-formatting.ts.",
			"Rewritten in Rust and React for Momo's usage book; no Orca name, mark or logo is used.",
			"Copyright (c) 2026 Lovecast Inc. The full license is in LICENSES/MIT-orca.txt and below.",
		].join("\n"),
		[
			"Theme palettes (src/renderer/lib/theme-palettes.ts)",
			"The Solarized, Gruvbox and GitHub themes (each a light and a dark one), and the near-monochrome",
			"Momo Light and Dark themes, start from the",
			"colors their authors publish; where a published color fails WCAG AA for text on its own",
			"background it is replaced by a shade of the same hue (see the header of that file). Each",
			"palette is credited below with its license; every one is MIT.",
			"",
			"- Solarized, https://github.com/altercation/solarized, Copyright (c) 2011 Ethan Schoonover",
			"- Gruvbox, https://github.com/morhetz/gruvbox, by Pavel Pertsev (morhetz), licensed MIT",
			"  (package.json; the repository ships no separate license file)",
			"- GitHub Primer primitives, https://github.com/primer/primitives, Copyright (c) 2018 GitHub Inc.",
			"- Orca (Momo Light and Dark, and the app's elevation shadows), https://github.com/stablyai/orca,",
			"  Copyright (c) 2026 Lovecast Inc.",
			"",
			MIT_TEXT,
		].join("\n"),
		[
			"Terminal panel code adapted from Orca (https://github.com/stablyai/orca, commit 02cecc98),",
			"Copyright (c) 2026 Lovecast Inc.: the OSC 52 clipboard parser (src/renderer/lib/terminal-osc52.ts),",
			"shell quoting of a dropped path (src/shared/shell-quote.ts), the scrollback find bar's decoration",
			"colours and its safe find (src/renderer/components/panels/TerminalFind.tsx) and Option's word",
			"motions (src/renderer/lib/terminal-keys.ts).",
			"",
			"Conversation code adapted from the same Orca commit, with changes:",
			"",
			"- src/renderer/components/layout/composer/pasted-links.ts, from",
			"  src/renderer/src/components/native-chat/paste/native-chat-pasted-links.ts and",
			"  src/shared/clipboard/clipboard-link-html.ts (links kept in a paste, a URL over a selection)",
			"- src/renderer/components/chat/viewport/transcript-find.ts (`findScrollDelta`), from",
			"  src/renderer/src/components/native-chat/viewport/find/native-chat-find-visibility.ts",
			"- English bot inspector copy in src/renderer/locales/en.ts, from BotItemsSection.tsx and BotUpcomingSection.tsx",
			"",
			"Dictation code adapted from the same Orca commit, with changes:",
			"",
			"- src/renderer/lib/dictation-text.ts (filler words, term spelling), from",
			"  src/shared/speech/dictation/dictation-filler-words.ts, dictation-term-spelling.ts,",
			"  dictation-dictionary.ts and dictation-text-pipeline.ts",
			"- the cleanup request in resources/gui-bridge/stt-language-core.ts, from",
			"  src/shared/speech/dictation/dictation-cleanup.ts",
			"",
			"New task and worktree code adapted from the same Orca commit, with changes:",
			"",
			"- resources/gui-bridge/stock-helper/setup-draft.ts, from src/shared/workspace-setup/setup-script-import*.ts and",
			"  setup-script-package-manager-suggestion.ts (a setup-hook draft from another tool's config)",
			"- native/momo/crates/base/src/git/sparse.rs and the sparse and parallel checkout of",
			"  native/momo/crates/base/src/git/worktree.rs, from src/main/git/worktrees/creation/",
			"  worktree-sparse-add.ts and checkout-workers-git-args.ts",
			"- src/renderer/stores/new-tasks.ts and src/renderer/components/layout/sidebar/NewTaskRows.tsx, from",
			"  src/renderer/src/components/worktree-creation/worktree-setup-steps.ts, worktree-creation-clock.ts and",
			"  sidebar/worktree-list/rows/PendingWorktreeRow.tsx (a new task's steps on its row)",
			"",
			"Side panel width code adapted from Orca (https://github.com/stablyai/orca, commit d75eb51c),",
			"Copyright (c) 2026 Lovecast Inc., with changes:",
			"",
			"- src/renderer/components/layout/side-widths.ts, from",
			"  src/renderer/src/components/right-sidebar/layout/right-sidebar-width.ts and use-window-width.ts",
			"  (one rule for the left list and the right panel together, Momo's 840 px panel ceiling and the",
			"  expanded viewer's share added; no activity bar width)",
			"",
			"Left rail code adapted from the same Orca commit (d75eb51c), with changes:",
			"",
			"- src/renderer/components/layout/sidebar/SidebarRail.tsx and sidebar-rail.ts, from",
			"  src/renderer/src/components/app-rail/AppRail.tsx, AppRailButton.tsx, ActivityRailButton.tsx,",
			"  app-rail-navigation.ts, app-rail-roving-focus.ts and app-rail-layout.ts (Momo's pages in place of",
			"  Orca's destinations, Settings and Help as two buttons in place of the account menu, counts in place",
			"  of the unread dot)",
			"- More placement, overflow and customization in SidebarRail.tsx adapted from Orca commit",
			"  0f56430a6491cafaba0fb5b8683f25318506727b, src/renderer/src/components/app-rail/",
			"  AppRail.tsx, AppRailMoreMenu.tsx, AppRailCustomizeMenu.tsx and app-rail-overflow.ts;",
			"  hidden pages also remain accessible and Customize opens Momo's existing sheet.",
			"",
			"Sidebar row menu items adapted from the same Orca commit (d75eb51c), with changes:",
			"",
			"- the open group of src/renderer/components/layout/sidebar/project-menu.ts (Open in Finder or",
			"  Explorer, Copy path) and Copy path / Copy session ID in session-menu.ts, from",
			"  src/renderer/src/components/sidebar/workspace-actions/context-menu/WorktreeContextMenuPopup.tsx,",
			"  use-worktree-context-menu-commands.ts and sidebar/workspace-actions/open/WorktreeRowOpenInSubMenu.tsx",
			"  (flat items in place of the Open in and Copy submenus; no list of external terminals or editors)",
			"",
			"Preview inspection and navigation adapted from the same Orca commit (d75eb51c), with changes:",
			"",
			"- the DevTools dock in src/main/preview/host.ts (openDevtools, closeDevtools, splitDevtoolsDock),",
			"  native/momo/crates/tauri-shell/src/preview/mod.rs (create_devtools) and",
			"  native/momo/crates/shell-preview/src/browser.rs (open_devtools), from",
			"  src/renderer/src/components/browser-pane/devtools-dock/BrowserDevToolsDock.tsx,",
			"  browser-devtools-docked-pages.ts and use-browser-devtools-dock-bounds.ts (Chromium's own DevTools",
			"  docked under the one page they inspect, opened in the headless Preview browser with",
			"  Target.openDevTools; no separate window, side dock or resize handle)",
			"- src/shared/preview-search.ts, src/renderer/components/settings/PreviewNavigationRows.tsx and",
			"  src/renderer/stores/preview-navigation.ts, from",
			"  src/renderer/src/components/settings/browser/BrowserHomePageSetting.tsx,",
			"  browser-home-page-draft-state.ts, BrowserSearchEngineSetting.tsx and",
			"  src/shared/browser/navigation/browser-url.ts (a home page for new tabs; the Google, DuckDuckGo and",
			"  Bing search addresses; a custom %s address added; no Kagi)",
			"- the refused schemes of previewAddress in src/shared/preview.ts, from",
			"  src/shared/browser/navigation/browser-url.ts (normalizeBrowserNavigationUrl)",
			"",
			"Dictation transcription target code adapted from the same Orca commit (d75eb51c), with changes:",
			"",
			"- src/shared/transcription-target.ts (the endpoint URL rules and the same-endpoint key rule), from",
			"  src/shared/speech/openai-compatible-endpoint.ts",
			"- native/momo/crates/services/src/transcription.rs (one saved",
			"  OpenAI-compatible service, its key in the OS keystore, the take sent by the core with a deadline",
			"  and a cancel), from src/main/speech/cloud-transcription-target.ts",
			"- src/renderer/components/settings/TranscriptionTargetRow.tsx (a settings row in place of a dialog),",
			"  from src/renderer/src/components/settings/voice/OpenAiCompatibleProviderDialog.tsx",
			"",
			"Orca's license (LICENSES/MIT-orca.txt, the LICENSE file at the commits named above):",
			"",
			orcaLicense,
		].join("\n"),
		[
			"Chat components adapted from Orca (https://github.com/stablyai/orca), Copyright (c) 2026 Lovecast Inc., with",
			"changes (Momo's tokens and components, Momo's stores and transport, English and Korean strings). The Orca commit",
			"they were first written from is not recorded; they were checked against commit",
			"d75eb51c0c1a4f66ce5be4c6287d2d9cc27b878f (paths below are Orca's at that commit):",
			"",
			"- src/renderer/components/chat/inline-visual-directive.ts, from",
			"  src/shared/native-chat/visuals/native-chat-visual-directive.ts (directive grammar and its limits) and",
			"  src/renderer/src/components/native-chat/media/visuals/native-chat-visual-markdown-syntax.ts",
			"- src/renderer/components/chat/inline-visual-shell.ts, from src/shared/native-chat/visuals/native-chat-visual-shell.ts",
			"  and native-chat-visual-height-governor.ts (sandbox document, CSP and CDN origins, height clamp and governor)",
			"- src/renderer/components/chat/InlineVisualCard.tsx, from",
			"  src/renderer/src/components/native-chat/media/visuals/NativeChatInlineVisual.tsx, NativeChatVisualFrame.tsx",
			"  and use-native-chat-visual-theme.ts, and markdown/code/NativeChatHtmlPreview.tsx (the inert HTML preview)",
			"- src/renderer/components/chat/SelectionQuotePopover.tsx, from",
			"  src/renderer/src/components/native-chat/selection-quotes/NativeChatSelectionQuote.tsx,",
			"  SelectionAddToChatPopover.tsx and native-chat-transcript-selection.ts",
			"- src/renderer/components/chat/work/SubagentRunCard.tsx, from",
			"  src/renderer/src/components/native-chat/subagents/NativeChatSubagentRun.tsx",
			"- src/renderer/components/chat/viewport/ConversationNavigatorRail.tsx, from",
			"  src/renderer/src/components/native-chat/viewport/rail/NativeChatMessageRail.tsx and NativeChatRailMessagePanel.tsx",
			"- src/renderer/components/chat/viewport/ChatJumpPill.tsx, from",
			"  src/renderer/src/components/native-chat/viewport/scroll/NativeChatJumpToLatest.tsx and",
			"  viewport/new-rows/NativeChatNewRowsMarker.tsx",
			"- src/renderer/components/chat/LinkPeekCard.tsx, from",
			"  src/renderer/src/components/native-chat/links/previews/NativeChatLinkPeek.tsx, NativeChatGitHubLinkPeek.tsx and",
			"  NativeChatWebLinkPeek.tsx (the card's layout)",
			"- src/renderer/components/chat/FileLineChip.tsx, from",
			"  src/renderer/src/components/native-chat/tools/lines/NativeChatToolFileTarget.tsx",
			"",
			"Orca's license (LICENSES/MIT-orca.txt, the LICENSE file at the commits named above):",
			"",
			orcaLicense,
		].join("\n"),
		[
			"Notebook code adapted from Orca (https://github.com/stablyai/orca,",
			"commit d75eb51c0c1a4f66ce5be4c6287d2d9cc27b878f), Copyright (c) 2026 Lovecast Inc., with changes",
			"(license text: LICENSES/MIT-orca.txt):",
			"",
			"- native/momo/crates/base/src/notebook/bridge.py, mod.rs and page.rs,",
			"  native/momo/crates/core/src/ipc/fs/notebook.rs and src/renderer/",
			"  components/panels/viewers/notebook-kernel.ts, notebook-document.ts and NotebookEditor.tsx, from",
			"  resources/notebook/kernel-bridge.py, src/main/notebook/notebook-kernel.ts and src/renderer/src/",
			"  components/editor/notebook/kernel/ (IpynbKernelToolbar.tsx, ipynb-kernel-session.ts,",
			"  ipynb-kernel-outputs.ts) (a notebook's cells run in a Jupyter kernel one at a time, interrupted,",
			"  stopped with the view)",
			"",
			orcaLicense,
		].join("\n"),
		[
			"Terminal code adapted from Orca (https://github.com/stablyai/orca,",
			"commit d75eb51c0c1a4f66ce5be4c6287d2d9cc27b878f), Copyright (c) 2026 Lovecast Inc., with changes",
			"(license text: LICENSES/MIT-orca.txt):",
			"",
			"- the split folder of resources/gui-bridge/stock-helper/terminal-service.ts (`splitFolder`) and",
			"  src/main/terminal/split-cwd.test.ts, from src/renderer/src/components/terminal-pane/layout/split/",
			"  resolve-split-cwd.ts and terminal-pane-split-with-inherited-cwd.ts (a split starts in the folder",
			"  the shell it came from is in, read where that shell runs, else the tab's folder)",
			"- src/renderer/lib/terminal-panes.ts and its test, from src/renderer/src/lib/pane-manager/",
			"  pane-manager-tree-mutations.ts and pane-layout/pane-split-close.ts (any pane splits again, right or",
			"  down; a closed pane gives its place to its sibling)",
			"- src/renderer/lib/terminal-import.ts and its test, from src/main/ghostty/parser.ts, parser.test.ts,",
			"  mapper.ts, src/main/kitty/parser.ts, mapper.ts and src/main/warp-themes/parser.ts (a Ghostty or",
			"  Kitty config's size and colors, a Warp theme's colors, everything else named as not imported)",
			"- src/renderer/components/settings/TerminalAppearanceSection.tsx and src/renderer/lib/",
			"  terminal-appearance.ts, from src/renderer/src/components/settings/terminal/appearance/",
			"  TerminalSettingsPreview.tsx and src/main/terminal-config-import/preview.ts (a sample screen, and an",
			"  import shown before it applies)",
			"- src/renderer/lib/keymap-file.ts, src/renderer/components/settings/KeymapFileActions.tsx and their",
			"  tests, from src/main/keybindings/keybinding-file-parser.ts and src/renderer/src/components/settings/",
			"  shortcuts/KeybindingFileDiagnostics.tsx and KeybindingsFileActions.tsx (the keymap as a file, its",
			"  problems listed before it applies)",
			"",
			orcaLicense,
		].join("\n"),
		[
			"Agent harness code and guides adapted from Orca (https://github.com/stablyai/orca,",
			"commit d75eb51c0c1a4f66ce5be4c6287d2d9cc27b878f), Copyright (c) 2026 Lovecast Inc., with changes",
			"(Momo's session tools, CLI and bot records in place of Orca's; license text: LICENSES/MIT-orca.txt).",
			"Momo file, from the Orca file:",
			"",
			"- resources/momo-builtin/skills/momo/references/coordinator.md, from skill-guides/orchestration.md and",
			"  skills/orchestration/SKILL.md (the coordinator's and the dispatched worker's rules)",
			"- resources/momo-builtin/skills/momo/references/cli.md (Start here, Hand off or supervise, retry rules),",
			"  from skill-guides/orca-cli.md",
			"- a bot's reach to the host MCP list, narrowed per server: native/momo/crates/agentctl/src/agentctl/journal/",
			"  bots.rs and native/momo/crates/agentctl/src/agentctl/service/work/bots.rs (`host_mcp`, `hostMcp`),",
			"  resources/gui-bridge/extensions/mcp-bot-scope.ts, resources/gui-bridge/extensions/mcp.ts and",
			"  resources/gui-bridge/modes/bots.ts, from src/main/mcp-servers/bot-host-mcp-access.ts and",
			"  src/main/bots/bot-launch-tools.ts (`botToolsOffInstruction`)",
			"",
			orcaLicense,
		].join("\n"),
		[
			"Git host and submodule code adapted from Orca (https://github.com/stablyai/orca,",
			"commit d75eb51c0c1a4f66ce5be4c6287d2d9cc27b878f), Copyright (c) 2026 Lovecast Inc., re-implemented in",
			"Rust and Momo's components with changes (license text: LICENSES/MIT-orca.txt):",
			"",
			"- native/momo/crates/base/src/forge/ (pull requests on GitLab, Gitea, Bitbucket and Azure DevOps), from",
			"  src/main/source-control/forge-provider.ts, forge-provider-detection.ts, forge-review-mappers.ts,",
			"  hosted-review-api-request.ts, src/main/gitea/client.ts, repository-ref.ts, pull-request-mappers.ts,",
			"  src/main/bitbucket/client.ts, repository-ref.ts, pull-request-mappers.ts, bitbucket-auth-config.ts,",
			"  src/main/azure-devops/client.ts, azure-devops-api-request.ts, repository-ref.ts and",
			"  pull-request-mappers.ts",
			"- native/momo/crates/base/src/git/submodule.rs, src/renderer/components/panels/scm/ChangeTree.tsx (its",
			"  submodule rows) and src/renderer/components/panels/scm/submodules.tsx, from",
			"  src/main/git/source-control/submodules/submodule-diff.ts, submodule-gitlink-oid.ts,",
			"  submodule-status.ts, submodule-paths.ts and src/renderer/src/components/right-sidebar/source-control/",
			"  listing/submodule-expansion.ts",
			"",
			orcaLicense,
		].join("\n"),
		[
			"Desktop workspace layout adapted from Orca (https://github.com/stablyai/orca,",
			"commit d75eb51c0c1a4f66ce5be4c6287d2d9cc27b878f), Copyright (c) 2026 Lovecast Inc., with changes",
			'(paths after "from" are Orca\'s at that commit; license text: LICENSES/MIT-orca.txt):',
			"",
			"- src/shared/split-layout.ts (the split tree with a tab's views as leaves, moving a leaf, the close",
			"  scopes) and its Rust copy native/momo/crates/core/src/pool/split.rs, from",
			"  src/renderer/src/components/tab-group/TabGroupSplitNodeTree.tsx and",
			"  src/renderer/src/components/tab-group/workspace-model/useTabGroupCloseScopeCommands.ts (Momo's session",
			"  tabs and their Files, terminal and Preview views in place of Orca's tab groups; no pane cap)",
			"- src/renderer/components/layout/split-panes.tsx and SplitWorkspace.tsx, from TabGroupSplitNodeTree.tsx and",
			"  src/renderer/src/components/tab-group/workspace-model/useTabGroupWorkspaceModel.ts (a pane's content kept",
			"  in a host that moves between slots; Momo's pane header, menu and side panel hand-back)",
			"- closeTabsInScope in src/renderer/lib/tab-close.ts and the session tab menu's close scopes in",
			"  src/renderer/components/layout/DesktopSessionTabs.tsx, from useTabGroupCloseScopeCommands.ts (a tab",
			"  that needs its own decision stays open)",
			"",
			"Read for behavior only, no code taken: src/renderer/src/components/terminal-pane/layout/detach/",
			"terminal-pane-tab-detach.ts and .../layout/persistence/use-terminal-pane-layout-persistence.ts (Momo's",
			"PTY keeps running in its worker while a pane moves; the layout is saved by Momo's core tab layout).",
			"",
			orcaLicense,
		].join("\n"),
		[
			`Chat port from Orca (https://github.com/stablyai/orca, commit ${ORCA_CHAT_PORT_COMMIT}),`,
			"Copyright (c) 2026 Lovecast Inc., with changes (Momo's tokens and components, Momo's stores in place of Orca's",
			"session client, English and Korean strings). Momo file, from the Orca file (a bare name is in the folder",
			"of the one before it):",
			"",
			...ORCA_CHAT_PORT_FILES.map(([momo, orca]) => `- ${momo}, from ${orca.join(", ")}`),
			"",
			"Orca's license (LICENSES/MIT-orca.txt, the LICENSE file at the commits named above):",
			"",
			orcaLicense,
		].join("\n"),
		[
			"Files code adapted from Orca (https://github.com/stablyai/orca,",
			"commit d75eb51c0c1a4f66ce5be4c6287d2d9cc27b878f), Copyright (c) 2026 Lovecast Inc., with changes",
			"(license text: LICENSES/MIT-orca.txt):",
			"",
			"- src/renderer/components/panels/viewers/file-editor-saves.ts and its test, from",
			"  src/renderer/src/components/editor/autosave/EditorAutosaveController.tsx, editor-autosave.ts,",
			"  editor-autosave-controller.ts and editor-autosave-conflict-flow.test.ts (autosave held at a",
			"  marked conflict, a draft typed during a save kept, the echo of the editor's own write ignored)",
			"- src/renderer/components/panels/files-selection.ts and its test, from",
			"  src/renderer/src/components/right-sidebar/file-explorer/selection/file-explorer-selection.ts,",
			"  useFileExplorerKeys.test.ts, mutations/fileExplorerUndoRedo.ts and useFileExplorerMoveDrop.ts",
			"  (picking rows by click, toggle and range; a bounded undo history of moves)",
			"",
			orcaLicense,
		].join("\n"),
		[
			"Worktree setup code adapted from Orca (https://github.com/stablyai/orca,",
			"commit d75eb51c0c1a4f66ce5be4c6287d2d9cc27b878f), Copyright (c) 2026 Lovecast Inc., with changes",
			"(license text: LICENSES/MIT-orca.txt):",
			"",
			"- the setup hook approval of native/momo/crates/base/src/git/seed.rs and",
			"  src/main/local/git/worktree-seed.ts, from src/main/workspace-hooks/created-worktree-setup-trust.ts and",
			"  src/renderer/src/components/sidebar/workspace-creation/hook-trust/OrcaYamlTrustDialog.tsx (a setup",
			"  script runs only while its SHA-256 matches an approved one; a differing one asks first)",
			"",
			orcaLicense,
		].join("\n"),
		[
			"Storage and resource code adapted from Orca (https://github.com/stablyai/orca), Copyright (c) 2026 Lovecast",
			"Inc., commit d75eb51c0c1a4f66ce5be4c6287d2d9cc27b878f, with changes (Momo's Rust core and session tags, Momo's",
			'kit and stores, English and Korean strings). Paths after "from" are Orca\'s at that commit:',
			"",
			"- native/momo/crates/base/src/disk/space.rs (scan budgets, top-level compaction, the per-worktree and per-repo",
			"  rows, WSL measured by du), from src/shared/workspace-disk-space/workspace-space-scan-budget.ts,",
			"  workspace-space-compaction.ts, workspace-space-types.ts and src/main/workspaces/space-analysis/",
			"  workspace-space-local-scan.ts, workspace-space-analysis.ts and workspace-space-worktree-row.ts",
			"- native/momo/crates/base/src/disk/history_usage.rs, from src/main/codex/history/disk-usage/",
			"  codex-history-disk-usage.ts and codex-history-disk-usage-worker-entry.ts",
			"- native/momo/crates/agent/src/procs/workspaces.rs and native/momo/crates/agent/src/memory/series.rs (memory",
			"  per workspace and chat, the app's own processes, the history ring), from src/main/memory/collector.ts,",
			"  memory-snapshot-buckets.ts and workspace-memory-series.ts",
			"- src/renderer/components/resources/space-treemap.ts, from src/renderer/src/components/status-bar/",
			"  workspace-storage/overview/workspace-space-layout.ts",
			"- src/renderer/components/resources/ResourcesPopover.tsx, MemoryPane.tsx, StoragePane.tsx and ResourceRow.tsx,",
			"  from src/renderer/src/components/status-bar/resources/popover/resource-usage-*.tsx and",
			"  status-bar/workspace-storage/overview/*.tsx, resources/popover/resource-owner-split.ts, resource-row-sort.ts,",
			"  and resources/pty/ResourcePtyRow.tsx and use-resource-pty-actions.ts (PTY identity and confirmation); the",
			"  summary's memory bar (this computer's RAM split by owner, from resource-usage-popover-summary.tsx), the name",
			"  sort and going to a chat's tab or a terminal (resource-usage-popover-body.tsx).",
			"- native/momo/crates/base/src/disk/cleanup.rs (the protections by Orca's names, the evaluation, the scan's",
			"  git evidence and its concurrency), from src/shared/workspace-cleanup/workspace-cleanup.ts,",
			"  workspace-cleanup-evaluation.ts and src/main/ipc/workspace-cleanup/workspace-cleanup-scan.ts and",
			"  workspace-cleanup-git-evidence.ts",
			"- native/momo/crates/base/src/git/prune_guard.rs, from src/main/git/worktrees/removal/worktree-prune-guard.ts",
			"- native/momo/crates/agent/src/procs/leftovers.rs and the pool's sleepWorkspace (native/momo/crates/core/src/",
			"  pool/later.rs), from src/renderer/src/components/status-bar/resources/popover/",
			"  resource-usage-kill-dialog.tsx, src/main/runtime/terminal/stop/project-terminal-stop.ts and",
			"  src/main/runtime/workspaces/sleep/*",
			"- src/renderer/components/resources/CleanupSection.tsx, from src/renderer/src/components/status-bar/",
			"  workspace-storage/{manager,decisions}/*",
			"- src/shared/cleanup-blocker-sets.ts (which protections block a manual delete and which need a second",
			"  confirm), from src/shared/workspace-cleanup/workspace-cleanup.ts and src/renderer/src/store/slices/",
			"  workspace-cleanup/workspace-cleanup-removal-targets.ts",
			"- native/momo/crates/base/src/disk/removal.rs (a workspace's real removal, a merged branch with it), from",
			"  src/main/runtime/workspaces/removal/* and src/main/workspaces/cleanup/workspace-cleanup-removal-step.ts",
			"- native/momo/crates/base/src/disk/rules.rs and src/shared/auto-cleanup.ts (the rules, a project's override,",
			"  the evaluation and the run history), from src/shared/workspace-cleanup/workspace-cleanup-policy.ts,",
			"  workspace-cleanup-evaluation.ts, workspace-cleanup-run.ts and src/main/workspaces/cleanup/",
			"  workspace-cleanup-run-history.ts",
			"- The former src/main/disk/cleanup-runner.ts, from src/main/workspaces/cleanup/workspace-cleanup-runner.ts",
			"- native/momo/crates/base/src/termhistory.rs (the sweep of a gone session's terminal history), from",
			"  src/main/pty/history/terminal-history-gc.ts and terminal-history-session-folder-gc.ts",
			"- native/momo/crates/base/src/disk/temp_sweep.rs, from src/main/ipc/runtime-transfers/",
			"  runtime-upload-temp-sweep.ts and src/main/plugins/installation/plugin-git-temp-sweep.ts",
			"- src/renderer/components/settings/AutoCleanupSection.tsx, from src/renderer/src/components/settings/",
			"  workspace-cleanup/workspace-cleanup-automatic-section.tsx, workspace-cleanup-rule-rows.tsx and",
			"  workspace-cleanup-protection-section.tsx",
			"- src/shared/idle-stop.ts and src/renderer/components/settings/IdleStopRow.tsx, from src/shared/native-chat/",
			"  settings/native-chat-idle-stop.ts and src/renderer/src/components/settings/chat/NativeChatIdleStopSetting.tsx",
			"- src/shared/preview-memory-saver.ts and src/renderer/components/settings/",
			"  PreviewMemorySaverRows.tsx, from src/shared/browser/guest-lifecycle/browser-memory-saver.ts,",
			"  src/main/browser/guest-lifecycle/browser-page-{idle-discard,idle-episode,urgent-discard,memory,",
			"  memory-state}.ts, browser-memory-saver-settings-sync.ts and src/renderer/src/components/settings/browser/",
			"  BrowserMemorySaverSetting.tsx",
			"",
			"Orca's license (LICENSES/MIT-orca.txt, the LICENSE file at the commit named above):",
			"",
			orcaLicense,
		].join("\n"),
		[
			"Bot harness code adapted from Orca (https://github.com/stablyai/orca, commit d75eb51c),",
			"Copyright (c) 2026 Lovecast Inc., with changes:",
			"",
			"- native/momo/crates/agentctl/src/sidecar/bot_rules.rs and the bot instructions of",
			"  native/momo/crates/agentctl/src/sidecar/agent_lane.rs, from src/main/bots/bot-session-instructions.ts",
			"  (a bot chat's instructions apart from the user's turn)",
			"- native/momo/crates/agentctl/src/agentctl/service/work/bot_memory.rs and",
			"  native/momo/crates/agentctl/src/agentctl/journal/items/memory.rs, from src/shared/bot-memory-lines.ts,",
			"  src/shared/bot-memory-line-kinds.ts, src/main/bots/bot-memory-line-words.ts, bot-memory-record.ts,",
			"  bot-memory-history.ts, bot-memory-ops.ts, bot-memory-tidy-up-apply.ts, bot-memory-tidy-up-draft.ts,",
			"  bot-memory-ops-pilot.ts and bot-memory-readd-guard.ts (a bot's memory journal, its tidy-up applied by",
			"  code and the guard against tidied lines coming back)",
			"- native/momo/crates/base/src/redact.rs, from src/shared/crash-reporting/crash-report-redaction.ts",
			"  (redactSecretLike, as a scanner)",
			"- lastTurn and typedWords in resources/gui-bridge/modes/bots-core.ts, from src/shared/bots/bot-memory-source.ts",
			"  and src/main/bots/bot-memory-ops-pilot.ts",
			"- src/renderer/components/bots/memory-lines.ts, from src/shared/bots/bot-memory-history.ts (Undo of a row)",
			"- the MEMORY.md index and turn update in native/momo/crates/agentctl/src/sidecar/bot_rules.rs",
			"  (quoted_memory), native/momo/crates/agentctl/src/agentctl/service/work/bot_memory/delta.rs",
			"  (memory_delta) and resources/gui-bridge/modes/bots-core.ts (botNote), from",
			"  src/main/bots/bot-preamble.ts, bot-turn-memory-update.ts and src/shared/quoted-text-fence.ts",
			"- the item predecessor (journal/items.rs `after`, service/work/items.rs `predecessor`, `waits_for`,",
			"  `successors_ready`), from src/main/runtime/orchestration/db/tasks/task-store.ts and task-start-claim.ts",
			"- the delegation depth on the work board (service/work/review.rs `delegation`), the computation of",
			"  src/shared/orchestration/workers/nested-worker-depth.ts only (no limit)",
			"",
			"Orca's license (LICENSES/MIT-orca.txt, the LICENSE file at the commit named above):",
			"",
			orcaLicense,
		].join("\n"),
		[
			"Visual effects code adapted from Orca (https://github.com/stablyai/orca,",
			"commit d75eb51c0c1a4f66ce5be4c6287d2d9cc27b878f), Copyright (c) 2026 Lovecast Inc., with changes",
			"(license text: LICENSES/MIT-orca.txt):",
			"",
			"- the reduced effects of src/renderer/styles/global.css and Settings › Appearance, from",
			"  src/renderer/src/components/settings/appearance/ReduceVisualEffectsSetting.tsx",
			"",
			orcaLicense,
		].join("\n"),
		[
			"Bot item question placement adapted from Orca (https://github.com/stablyai/orca,",
			"commit be8d95e38d48cff76cbb238c7e93a97205e57c36), Copyright (c) 2026 Lovecast Inc., with changes",
			"(Momo's components, item store and core items command, English and Korean strings; the layout and",
			"behavior re-implemented, no code copied; license text: LICENSES/MIT-orca.txt):",
			"",
			"- src/renderer/components/bots/BotInspectorHome.tsx and",
			"  src/renderer/components/bots/items/ItemInspector.tsx, from",
			"  src/renderer/src/components/bots/BotActivityPanel.tsx, bots/items/BotItemsSection.tsx and",
			"  bots/items/BotItemPane.tsx (Needs you above the items, an item opened in place in the side panel)",
			"- src/renderer/components/layout/PanelToggle.tsx, from",
			"  src/renderer/src/components/app-shell/chrome/RightSidebarToggle.tsx (the count on the closed panel's toggle)",
			"- ItemChip and ItemToolCard in src/renderer/components/chat/bots/BotCards.tsx, from",
			"  src/renderer/src/components/native-chat/bot-items/NativeChatBotItemNoteRow.tsx (one line naming the item,",
			"  which opens it in the side panel)",
			"",
			orcaLicense,
		].join("\n"),
		[
			"Momo application icon, tray icons, mark and wordmark (resources/icon.*, resources/brand/,",
			"src/renderer/public/icons/)",
			"Copyright 2026 SeuPut. Original work. The files are licensed under the Apache License 2.0",
			'(LICENSE). As its section 6 says, it grants no permission to use the name "Momo" or its mark,',
			"except as required for reasonable and customary use in describing the origin of the Work and",
			"reproducing the content of the NOTICE file (NOTICE).",
		].join("\n"),
	].join(`\n\n${THIN}\n\n`);
}

/** Sections 3 to 7: the crates each binary links (scripts/gen-crate-notices.ts), as their committed lists name them. */
const CRATE_SECTIONS: [WorkspaceName, string][] = [
	["ai-memory", `3. Rust crates linked into the bundled ai-memory ${aiMemorySource.version} binary`],
	["momo", "4. Rust crates linked into Momo's own native binaries (native/momo)"],
	["shell", "5. Rust crates linked into Momo's shell library and launcher (native/momo/crates/shell)"],
	["tauri", "6. Rust crates linked into Momo's Tauri shell (native/momo/crates/tauri-shell)"],
	["preview", "7. Rust crates linked into Momo's Preview driver (native/momo/crates/shell-preview)"],
];
export const CRATE_TEXTS_HEADING = "8. License and notice texts of the Rust crates in sections 3 to 7";

/**
 * Sections 3 to 8: each binary's section lists its crates with numbers into section 8, which holds every distinct text
 * of the five lists once (a crate's Apache-2.0 or MIT license that the crates of several binaries ship appears once).
 * The lists themselves stay out of the package.
 */
function crateSections(): string[] {
	const numbers = new Map<string, number>();
	const out: string[] = [];
	for (const [name, heading] of CRATE_SECTIONS) {
		const list = committedCrateList(name);
		const number = (local: number): number => {
			const text = list.texts[local - 1];
			if (text === undefined) throw new Error(`${name}: a crate names text [${local}], which the list lacks`);
			if (!numbers.has(text)) numbers.set(text, numbers.size + 1);
			return numbers.get(text) as number;
		};
		out.push(
			RULE,
			heading,
			RULE,
			"",
			...list.preamble,
			"",
			"Crates: name version (SPDX license expression) repository [license text numbers in section 8]",
			"",
			...list.crates.map(crate => `${crate.entry} [${crate.texts.map(number).join(",") || "none shipped"}]`),
			"",
		);
		if (list.unlicensed.length) out.push(...unlicensedNote(list.unlicensed));
	}
	out.push(
		RULE,
		CRATE_TEXTS_HEADING,
		RULE,
		"",
		"Every distinct license and notice text the crates in sections 3 to 7 ship, reproduced once each: the",
		"numbers after a crate in those sections are the numbers below.",
		"",
		`${numbers.size} distinct texts.`,
		"",
	);
	for (const [text, id] of numbers) out.push(`[${id}]`, "", text, "", THIN, "");
	return out;
}

function generate(): { text: string; flagged: string[] } {
	const { components, missing } = collect();
	if (missing.length) throw new Error(`dependencies not installed (run bun install): ${missing.join(", ")}`);
	const all = components;

	const groups = new Map<string, Component[]>();
	const flagged: string[] = [];
	const unlicensed: Component[] = [];
	for (const component of all) {
		if (!isPermissive(component.spdx)) flagged.push(`${component.name}@${component.version}: ${component.spdx}`);
		if (!component.text) {
			unlicensed.push(component);
			continue;
		}
		const list = groups.get(component.text) ?? [];
		list.push(component);
		groups.set(component.text, list);
	}

	const ordered = [...groups.entries()].sort(([, a], [, b]) => {
		const x = `${a[0].name}@${a[0].version}`;
		const y = `${b[0].name}@${b[0].version}`;
		return x.localeCompare(y);
	});

	const out: string[] = [];
	out.push(
		"Momo third-party notices",
		"",
		"Momo itself is Copyright 2026 SeuPut and licensed under the Apache License 2.0 (LICENSE,",
		"NOTICE); versions up to and including v0.41.0 were released under the MIT License.",
		"The app is built from the components below and the vendored code credited in section 2;",
		"each is used under the license shown. This file is generated by",
		"scripts/generate-third-party-notices.ts from node_modules (bun run gen:licenses); do not",
		"edit it by hand.",
		"",
		"The desktop shell uses Tauri 2 and the operating system's WebView. Sections 3 to 7 list the",
		"Rust crates linked into the binaries Momo builds; section 8 holds each of their license texts once.",
		"",
		`${all.length} npm components, in ${groups.size + unlicensed.length} license texts.`,
		"",
		RULE,
		"1. Components bundled with the app (npm)",
		RULE,
		"",
	);
	for (const [text, list] of ordered) {
		for (const component of list) {
			out.push(`${component.name} ${component.version} (${component.spdx})`);
			if (component.name === "elkjs") {
				out.push(`Source available under EPL-2.0: https://github.com/kieler/elkjs/tree/${component.version}`);
			}
		}
		const copyrights = [...new Set(list.flatMap(component => copyrightLines(component.text)))];
		if (copyrights.length > 1 && list.length > 1) out.push("", ...copyrights);
		out.push("", text, "", THIN, "");
	}
	for (const component of unlicensed) {
		out.push(
			`${component.name} ${component.version} (${component.spdx})`,
			"",
			`This package ships no license file; its package.json declares ${component.spdx}.`,
			"",
			THIN,
			"",
		);
	}
	out.push(RULE, "2. Vendored and bundled non-npm components", RULE, "", vendoredSections(), "");
	out.push(...crateSections());
	return { text: `${out.join("\n").replace(/\n{4,}/g, "\n\n\n")}`, flagged };
}

if (import.meta.main) {
	const { text, flagged } = generate();
	for (const entry of flagged) console.warn(`license needs review: ${entry}`);

	if (process.argv.includes("--check")) {
		const current = existsSync(OUTPUT) ? readFileSync(OUTPUT, "utf8") : "";
		if (current !== text) {
			console.error("THIRD_PARTY_NOTICES.txt is stale: run `bun run gen:licenses` and commit it.");
			process.exit(1);
		}
		console.log("THIRD_PARTY_NOTICES.txt is up to date.");
	} else {
		writeFileSync(OUTPUT, text);
		console.log(`Wrote THIRD_PARTY_NOTICES.txt (${text.length} bytes).`);
	}
}
