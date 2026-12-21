/** Attached files appear immediately. Only typed mentions wait for a pause to avoid checking every prefix. */
import { useEffect, useMemo, useState } from "react";
import { extractFileMentions } from "../../../../shared/file-mentions";
import { useT } from "../../../lib/i18n";
import { useComposerStore } from "../../../stores/composer";
import { Button, Chip } from "../../common";
import { FileCard } from "../../tools/media/FileCard";
import { useRovingStrip } from "./strip-roving";

const SETTLE_MS = 300;

export function DraftFileCards({
	text,
	onRemove,
	onRemoveAll,
	focusField,
}: {
	text: string;
	onRemove: (path: string) => void;
	/** Take every mention that has a chip out of the draft (offered from two chips on). */
	onRemoveAll: (paths: readonly string[]) => void;
	/** Focus goes back to the field once a chip is gone. */
	focusField: () => void;
}) {
	const t = useT();
	const [settled, setSettled] = useState(text);
	useEffect(() => {
		// An emptied draft (sent, cleared) drops its chips at once.
		if (!text.includes("@")) {
			setSettled(text);
			return;
		}
		const timer = setTimeout(() => setSettled(text), SETTLE_MS);
		return () => clearTimeout(timer);
	}, [text]);
	const files = useComposerStore(s => s.files);
	const setFiles = useComposerStore(s => s.setFiles);
	const attached = useMemo(() => new Set(files.filter(file => typeof file === "string")), [files]);
	const paths = useMemo(() => [...new Set([...attached, ...extractFileMentions(settled)])], [attached, settled]);
	const inline = files.filter(file => typeof file !== "string");
	// Which mentions name a file: only those have a chip (a mention of nothing is prose).
	const [present, setPresent] = useState<Readonly<Record<string, boolean>>>({});
	const shown = paths.filter(path => attached.has(path) || present[path]);
	const roving = useRovingStrip<HTMLDivElement>(focusField);
	if (!paths.length && !inline.length) return null;
	return (
		<div
			aria-label={t("input.fileCards")}
			className="omp-attach-row flex flex-wrap gap-1.5 px-3 pt-3 empty:hidden"
			data-draft-file-cards
			onFocus={roving.onFocus}
			onKeyDown={roving.onKeyDown}
			ref={roving.ref}
			role="group"
		>
			{inline.map((file, index) => (
				<Chip
					className="max-w-64"
					data-inline-file=""
					data-strip-item=""
					key={`inline:${index}`}
					onRemove={() => {
						setFiles(current => current.filter(item => item !== file));
						focusField();
					}}
					removeAttrs={{ "data-strip-remove": "", "data-strip-stop": "" }}
					removeLabel={t("fileCard.remove", { name: file.name })}
				>
					{file.name}
				</Chip>
			))}
			{paths.map(path => (
				<FileCard
					compact
					hideMissing={!attached.has(path)}
					key={path}
					onRemove={() => {
						if (attached.has(path)) setFiles(current => current.filter(file => file !== path));
						onRemove(path);
						focusField();
					}}
					onResolved={exists =>
						setPresent(previous => (previous[path] === exists ? previous : { ...previous, [path]: exists }))
					}
					path={path}
				/>
			))}
			{shown.length + inline.length > 1 && (
				<Button
					data-strip-stop=""
					onClick={() => {
						setFiles([]);
						onRemoveAll(shown);
						focusField();
					}}
					size="sm"
					variant="ghost"
				>
					{t("input.attachments.removeAll")}
				</Button>
			)}
		</div>
	);
}
