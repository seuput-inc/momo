/**
 * A notebook cell's outputs, in the viewer and editor: text (ANSI colors), image, or
 * sandboxed HTML (`sandbox=""` + strict CSP so nothing loads or runs).
 */
import { AnsiText } from "../../../lib/ansi";
import { useT } from "../../../lib/i18n";
import { ZoomableImage } from "../../common";
import type { NotebookOutput } from "./parse";

const OUTPUT_POLICY = `<meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src data:; style-src 'unsafe-inline'; font-src data:; base-uri 'none'; form-action 'none'">`;

export function NotebookOutputs({ outputs, cell }: { outputs: readonly NotebookOutput[]; cell: number }) {
	const t = useT();
	return outputs.map((output, k) =>
		output.kind === "image" ? (
			<div data-cell-output="image" key={k}>
				<ZoomableImage
					alt={t("fileViewer.notebookOutputImage", { cell })}
					className="max-w-full"
					src={`data:${output.mime};base64,${output.base64}`}
				/>
			</div>
		) : output.kind === "html" ? (
			<iframe
				className="h-60 w-full resize-y rounded-(--sc-radius-md) border border-(--sc-line) bg-white"
				data-cell-output="html"
				key={k}
				sandbox=""
				srcDoc={OUTPUT_POLICY + output.html}
				title={t("fileViewer.notebookOutputHtml", { cell })}
			/>
		) : (
			<pre
				className="overflow-x-auto px-1 font-mono text-sc-sm leading-(--sc-leading-normal) whitespace-pre-wrap break-words text-(--sc-text)"
				data-cell-output="text"
				key={k}
			>
				<AnsiText text={output.text} />
			</pre>
		),
	);
}
