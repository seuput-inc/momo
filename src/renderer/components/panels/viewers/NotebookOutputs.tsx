/**
 * A notebook cell's outputs, in the viewer and in the notebook editor: text (with its ANSI colors), an image, or
 * HTML. HTML is the notebook's or its kernel's, untrusted, so it renders only in a frame sandboxed with nothing
 * allowed (`sandbox=""`): no script, no same origin, no form, no popup, no navigation of this page (unit 5, F03).
 */
import { AnsiText } from "../../../lib/ansi";
import { useT } from "../../../lib/i18n";
import { ZoomableImage } from "../../common";
import type { NotebookOutput } from "./parse";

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
				className="h-60 w-full resize-y rounded-(--sc-radius-md) border border-(--sc-divider) bg-white"
				data-cell-output="html"
				key={k}
				sandbox=""
				srcDoc={output.html}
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
