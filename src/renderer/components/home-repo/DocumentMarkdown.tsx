import { type MarkdownMarks, MarkdownRenderer } from "../../lib/markdown";
import { type SessionRuntime, SessionRuntimeProvider } from "../../stores/session-runtime-context";

/** Home documents and skill previews have no access to the tab behind them. */
const DOCUMENT_RUNTIME: SessionRuntime = {
	readOnly: true,
	tabId: "",
	command: async request => ({
		type: "response",
		command: request.type,
		success: false,
		error: "A document has no session.",
	}),
	stores: new Map(),
};

export function DocumentMarkdown({ content, marks }: { content: string; marks?: MarkdownMarks }) {
	return (
		<SessionRuntimeProvider runtime={DOCUMENT_RUNTIME}>
			<MarkdownRenderer content={content} marks={marks} />
		</SessionRuntimeProvider>
	);
}
