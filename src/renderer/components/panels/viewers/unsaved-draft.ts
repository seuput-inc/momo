/**
 * A draft the Files editor closed with and could not write (a conflict, a failed save): offered to the person on a
 * toast that waits for them, its text one click from the clipboard (F01). Each offer is its own toast (the re-review
 * of 1 Dec 2026, defect 02): two files of the same name never merge into one toast whose button copies the first
 * draft only, and a copy that fails offers the draft again instead of letting it go with the toast.
 */
import { copyText } from "../../../lib/format";
import { toast } from "../../../stores/toast";

type Translate = (key: string, params?: Record<string, string | number>) => string;

let offers = 0;

export function offerUnsavedDraft(name: string, draft: string, t: Translate, kept = false): void {
	toast({
		variant: "warning",
		title: t("fileViewer.unsavedTitle", { name }),
		// Kept in the page's storage too (`kept-drafts.ts`): the file's editor brings it back.
		message: t(kept ? "fileViewer.unsavedKeptBody" : "fileViewer.unsavedBody"),
		durationMs: Number.POSITIVE_INFINITY,
		action: {
			key: `file-unsaved-${++offers}`,
			label: t("fileViewer.copyUnsaved"),
			run: () =>
				void copyText(draft).then(
					copied => {
						if (!copied) offerUnsavedDraft(name, draft, t, kept);
					},
					() => offerUnsavedDraft(name, draft, t, kept),
				),
		},
	});
}
