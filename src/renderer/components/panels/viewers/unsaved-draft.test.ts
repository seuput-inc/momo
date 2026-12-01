/**
 * Defect 02 (the re-review of 1 Dec 2026): the drafts the Files editor could not write are each offered on their own
 * toast. The parent offered every one with the same title, message and no action key, which the toast store merges
 * into the first toast, so the second file's draft had no button of its own.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { useToastStore } from "../../../stores/toast";
import { offerUnsavedDraft } from "./unsaved-draft";

const t = (key: string, params?: Record<string, string | number>) => `${key}${params?.name ? `:${params.name}` : ""}`;

afterEach(() => {
	useToastStore.setState({ toasts: [] });
	vi.unstubAllGlobals();
});

describe("an unsaved draft", () => {
	it("gets a toast of its own even when another file of the same name closed unsaved too", async () => {
		const copied: string[] = [];
		vi.stubGlobal("navigator", { clipboard: { writeText: async (text: string) => void copied.push(text) } });
		offerUnsavedDraft("notes.md", "first draft", t);
		offerUnsavedDraft("notes.md", "second draft", t);
		const toasts = useToastStore.getState().toasts;
		expect(toasts).toHaveLength(2);
		toasts[1]?.action?.run();
		toasts[0]?.action?.run();
		await vi.waitFor(() => expect(copied).toEqual(["second draft", "first draft"]));
	});

	it("is offered again when the clipboard refuses it", async () => {
		vi.stubGlobal("navigator", {
			clipboard: {
				writeText: async () => {
					throw new Error("denied");
				},
			},
		});
		offerUnsavedDraft("notes.md", "keep me", t);
		useToastStore.getState().toasts[0]?.action?.run();
		await vi.waitFor(() => expect(useToastStore.getState().toasts.length).toBe(2));
	});
});
