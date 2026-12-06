import type { State, Tokenizer } from "micromark-util-types";
import type { Processor } from "unified";
import { viewerKind } from "../components/panels/viewers/file-kind";

declare module "micromark-util-types" {
	interface TokenTypeMap {
		localImageWithSpaces: "localImageWithSpaces";
	}
}

// CommonMark requires angle brackets around a destination with spaces. Accept
// the unquoted form only for an absolute local image. The inline tokenizer
// leaves escapes, code, HTML and source offsets to the regular parser.
const LOCAL_START = /^(?:\/(?![/\\])|[a-z]:[\\/]|file:\/\/\/(?![/\\]))/i;

const tokenize: Tokenizer = (effects, ok, nok) => {
	let path = "";
	let depth = 0;
	return start;

	function start(code: number | null) {
		effects.enter("localImageWithSpaces");
		effects.consume(code);
		return bracket;
	}

	function bracket(code: number | null) {
		if (code !== 91) return nok(code);
		effects.consume(code);
		return label;
	}

	function label(code: number | null): State | undefined {
		if (code === null || code < 32 || code === 91 || code === 92) return nok(code);
		effects.consume(code);
		return code === 93 ? open : label;
	}

	function open(code: number | null) {
		if (code !== 40) return nok(code);
		effects.consume(code);
		return destination;
	}

	function destination(code: number | null): State | undefined {
		if (code === null || code < 32 || path.length >= 4096) return nok(code);
		const char = String.fromCharCode(code);
		if (char === ")" && depth === 0) {
			if (!LOCAL_START.test(path) || !path.includes(" ") || viewerKind(path) !== "image") return nok(code);
			effects.consume(code);
			effects.exit("localImageWithSpaces");
			return ok;
		}
		if (char === "<" || char === ">" || char === '"' || char === "[") return nok(code);
		if (char === "(") depth++;
		if (char === ")") depth--;
		path += char;
		effects.consume(code);
		return destination;
	}
};

export function remarkLocalImage(this: Processor): void {
	const data = this.data();
	data.micromarkExtensions ??= [];
	data.micromarkExtensions.push({ text: { 33: { tokenize } } });
	data.fromMarkdownExtensions ??= [];
	data.fromMarkdownExtensions.push({
		enter: {
			localImageWithSpaces(token) {
				const source = this.sliceSerialize(token);
				const end = source.indexOf("](");
				this.enter({ type: "image", alt: source.slice(2, end), url: source.slice(end + 2, -1) }, token);
			},
		},
		exit: {
			localImageWithSpaces(token) {
				this.exit(token);
			},
		},
	});
}
