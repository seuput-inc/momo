import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { I18nProvider } from "../../lib/i18n";
import { TranscriptHistoryStatus } from "./ChatStream";

const html = (props: { loading: boolean; error: string | null; updating?: boolean }) =>
	renderToStaticMarkup(
		<I18nProvider>
			<TranscriptHistoryStatus {...props} onRetry={() => {}} />
		</I18nProvider>,
	);

describe("the note over the transcript's top (round 4 P2-9)", () => {
	it("waits its 0.7 s for an older page as for an update, so a fast page never flashes it", () => {
		expect(html({ loading: true, error: null })).toContain("omp-updating-hint");
		expect(html({ loading: false, error: null, updating: true })).toContain("omp-updating-hint");
	});

	it("shows a failed page at once, with Retry", () => {
		const failed = html({ loading: false, error: "offline" });
		expect(failed).not.toContain("omp-updating-hint");
		expect(failed).toContain("Retry");
	});
});
