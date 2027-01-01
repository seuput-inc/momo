import {
	dropPaste,
	editPaste,
	expandPasteMarkerAsText,
	getPaste,
	pasteMarkerText,
	storePaste,
} from "../../src/renderer/lib/paste-blobs";
import type { Compare } from "./verify";

interface Target {
	id: number;
	known: boolean;
	draft: string;
	content: string;
}

function withTargets(initial: (content: string) => string, check: (targets: Target[]) => void) {
	const contents = ["", "🍑한글", "$& $1 $$", "[Paste #0]", "\n".repeat(9), "a\r\n".repeat(10)];
	const short = (id: number) => `[Paste #${id}]`;
	const forms = [
		short,
		(id: number) => pasteMarkerText(id, "old"),
		(id: number) => `[Paste #00${id}, +11 lines]`,
		(id: number) => short(id).slice(0, -1),
		() => "",
	];
	const contexts = ["", "🍑\n", "[Paste #0]"].flatMap(prefix => [false, true].map(repeat => ({ prefix, repeat })));
	const targets: Target[] = [];
	try {
		// Allocate a separate id per case because the TypeScript helpers mutate the store.
		for (const content of contents) {
			for (const form of forms) {
				for (const { prefix, repeat } of contexts) {
					for (const known of [false, true]) {
						const { id } = storePaste(initial(content));
						if (!known) dropPaste(id);
						const draft = prefix + form(id) + (repeat ? " · " + short(id) : "") + "!";
						targets.push({ id, known, draft, content });
					}
				}
			}
		}
		check(targets);
	} finally {
		for (const { id } of targets) dropPaste(id);
	}
}

export function verifyPasteEdits(compare: Compare) {
	withTargets(
		() => "old",
		targets =>
			compare("paste_edit", targets, ({ id, draft, content }) => ({
				draft: editPaste(draft, id, content),
				blob: getPaste(id) ?? null,
			})),
	);
	withTargets(
		content => content,
		targets =>
			compare("paste_inline", targets, ({ id, draft }) => ({
				result: expandPasteMarkerAsText(draft, id),
				retained: !!getPaste(id),
			})),
	);
}
