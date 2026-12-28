/**
 * The pictures a bot's question shows: those it attached (`ItemImage`), then those its words only name by a path. The
 * words keep each file's name in the path's place, so nothing a bot wrote is lost where a guess was wrong. Pure:
 * `QuestionImages.tsx` reads the files, on the bot's own computer and by the rules of any picture in its chat.
 *
 * In the words an absolute path may hold spaces and any letters. A bare file name counts only after a path, as a file
 * of that path's folder, and is drawn only if it is there (`sure` false).
 */
import type { ItemDecision, ItemQuestion } from "../../../../shared/bots";
import { basename } from "../../../lib/format";
import { chatReferenceKind, localFilePath } from "../../tools/media/chat-media";

export interface QuestionPicture {
	/** A path on the bot's computer, or the address of the copy it keeps. */
	path: string;
	name: string;
	/** The question names this very file: one that cannot be read says so. */
	sure: boolean;
}

/** Pictures drawn from one question's words, at most. */
const FROM_WORDS_MAX = 12;

const IMAGE_END = "\\.(?:png|jpe?g|gif|webp|avif|bmp|svg)(?![A-Za-z0-9_\\\\/-]|\\.[A-Za-z0-9])";
const NAMED = new RegExp(
	// `![words](destination)` and `[words](destination)`
	"!?\\[(?<words>[^\\]\\n]*)\\]\\(\\s*(?:<(?<angled>[^>\\n]+)>|(?<plain>[^)\\n]+?))\\s*\\)" +
		// `C:\…`, `/…`, `~/…`; never over a second path, a list's comma or a sign no path has
		"|(?<path>(?<![\\p{L}\\p{N}_.~\\\\/-])(?:[A-Za-z]:[\\\\/]|~?/)(?![\\s\\\\/])" +
		`(?:(?!\\s[\\\\/~]|[,;]\\s)[^\\n"<>|*?\`:])*?${IMAGE_END})` +
		// a file name alone
		`|(?<![^\\s,;()"'\`<>|*?:[\\]])(?<bare>[^\\s,;()"'\`<>|*?:\\\\/[\\]]+?${IMAGE_END})`,
	"giu",
);
/** What stands between two names of one list, and the start of a name with spaces. */
const LISTED = /^["'`)]*\s*[,;&]\s*["'`(]*([^\n,;"'`]*)$/;

const folderOf = (path: string) => path.slice(0, Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\")) + 1);

/** `text` with each picture's path cut to its name, the pictures, and the folder of the last path (else `folder`). */
export function namedPictures(
	text: string,
	folder = "",
): { text: string; pictures: QuestionPicture[]; folder: string } {
	const pictures: QuestionPicture[] = [];
	let dir = folder;
	let last = 0;
	const add = (path: string, sure: boolean) => {
		const same = pictures.find(picture => picture.path === path);
		if (same) same.sure ||= sure;
		else if (pictures.length < FROM_WORDS_MAX) pictures.push({ path, name: basename(path), sure });
	};
	const cut = text.replace(NAMED, (whole: string, ...rest: unknown[]) => {
		const groups = rest.at(-1) as Record<string, string | undefined>;
		const at = rest.at(-3) as number;
		const between = text.slice(last, at);
		if (groups.bare) {
			if (!dir) return whole;
			const start = last > 0 ? LISTED.exec(between)?.[1] : undefined;
			if (start) add(`${dir}${start}${groups.bare}`, false);
			add(`${dir}${groups.bare}`, false);
			last = at + whole.length;
			return whole;
		}
		const path = groups.path ?? localFilePath(groups.angled ?? groups.plain ?? "");
		if (!path || chatReferenceKind(path) !== "image") return whole;
		add(path, true);
		dir = folderOf(path);
		last = at + whole.length;
		return groups.words?.trim() || basename(path);
	});
	return { text: cut, pictures, folder: dir };
}

/**
 * What the ask shows at `step`: the words around the questions and their pictures with the first, and the question
 * itself (`decision`, unless it is those same words) with its own. A file attached is not drawn again for its path.
 */
export function shownQuestion(
	question: ItemQuestion,
	step: number,
	decision: ItemDecision | undefined,
): { text: string; prompt: string; pictures: QuestionPicture[] } {
	const around = namedPictures(question.text);
	const own = decision && namedPictures(decision.question, around.folder);
	const attached = [...(step === 0 ? (question.images ?? []) : []), ...(decision?.images ?? [])];
	const names = new Set(attached.map(image => image.name));
	const named = [...(step === 0 ? around.pictures : []), ...(own?.pictures ?? [])];
	const pictures: QuestionPicture[] = [];
	// Two attached files of the same bytes are one kept copy.
	for (const picture of [
		...attached.map(image => ({ path: image.url, name: image.name, sure: true })),
		...named.filter(picture => !names.has(picture.name)),
	])
		if (!pictures.some(shown => shown.path === picture.path)) pictures.push(picture);
	return { text: around.text, prompt: own?.text ?? "", pictures };
}
