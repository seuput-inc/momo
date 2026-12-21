import { basename } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { FileCard } from "../tools/media/FileCard";

/** A file a prompt mentions: `inText` when its mention still reads in the prompt's text (a sentence names it). */
export interface PromptFile {
	path: string;
	inText: boolean;
}

/**
 * The files a prompt attached (its `@path` mentions, which omp reads as it sends), under the prompt as cards.
 * One whose line left the text shows even once it is gone ("Deleted"); one a sentence names shows only while
 * it is there (a `@word` that names no file is prose).
 */
export function PromptFiles({ files }: { files: readonly PromptFile[] }) {
	const t = useT();
	if (files.length === 0) return null;
	return (
		<div aria-label={t("chat.promptFiles")} className="omp-prompt-files" data-prompt-files="" role="group">
			{files.map(file => (
				<FileCard hideMissing={file.inText} key={file.path} label={basename(file.path)} path={file.path} />
			))}
		</div>
	);
}
