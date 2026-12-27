/** One document's three-way conflict: what merged by itself folds away, each clash is decided in place. */
import { useMemo, useState } from "react";
import { fill, useHomeWords } from "../../locales/home-repo";
import { Button, SegmentedChoice } from "../common";
import { type MergeChoice, type MergePart, mergedText } from "./merge3";

export function MergeEditor({
	path,
	parts,
	busy,
	onResolve,
}: {
	path: string;
	parts: readonly MergePart[];
	busy: boolean;
	onResolve: (text: string) => void;
}) {
	const words = useHomeWords();
	const [choices, setChoices] = useState<(MergeChoice | undefined)[]>([]);
	// Other versions make other parts: a choice made for the old ones says nothing about them.
	const [chosenFor, setChosenFor] = useState(parts);
	if (chosenFor !== parts) {
		setChosenFor(parts);
		setChoices([]);
	}
	const text = useMemo(() => mergedText(parts, choices), [parts, choices]);
	const conflicts = parts.filter(part => part.kind === "conflict");
	const version = (label: string, value: string, chosen: boolean) => (
		<div className="min-w-0 flex-1 basis-56" data-chosen={chosen || undefined}>
			<div className="text-sc-xs text-(--sc-text-muted)">{label}</div>
			<pre className="omp-home-version">{value || words.deleted}</pre>
		</div>
	);
	return (
		<div className="flex flex-col gap-2" data-home-merge={path}>
			{conflicts.map((part, at) => (
				<fieldset className="rounded-(--sc-radius-md) border border-(--sc-line) p-2" key={`${at}:${part.local}`}>
					<legend className="sr-only">{fill(words.conflictPart, { n: at + 1 })}</legend>
					<div className="mb-1.5 flex items-center gap-2">
						<span className="text-sc-xs tabular-nums text-(--sc-text-muted)">
							{at + 1}/{conflicts.length}
						</span>
						<SegmentedChoice<MergeChoice>
							aria-label={fill(words.conflictPart, { n: at + 1 })}
							fit="content"
							onChange={choice =>
								setChoices(last => conflicts.map((_, index) => (index === at ? choice : last[index])))
							}
							optionAttr="data-merge-choice"
							options={[
								{ value: "local", label: words.useLocal },
								{ value: "remote", label: words.useRemote },
								{ value: "both", label: words.useBoth },
							]}
							value={choices[at] ?? null}
						/>
					</div>
					<div className="flex flex-wrap gap-2">
						{part.base && version(words.base, part.base, false)}
						{version(words.local, part.local, choices[at] === "local" || choices[at] === "both")}
						{version(words.remote, part.remote, choices[at] === "remote" || choices[at] === "both")}
					</div>
				</fieldset>
			))}
			<div>
				<Button
					disabled={text === null}
					loading={busy}
					onClick={() => text !== null && onResolve(text)}
					size="sm"
					variant="primary"
				>
					{words.resolve}
				</Button>
			</div>
		</div>
	);
}
