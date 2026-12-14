import ts from "@typescript/typescript6";

/** The renderer rules share one read-only parse per file. Standalone callers can pass source text.
 * @param {string | ts.SourceFile} source
 * @param {string} [fileName]
 */
export function rendererTree(source, fileName = "file.tsx") {
	return typeof source === "string"
		? ts.createSourceFile(fileName, source, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX)
		: source;
}
