/**
 * An item's results from a paired computer: nothing for an item without a paired worker or artifact; the worker's
 * generation, a fetch by path, each artifact's short SHA-256 and provenance, Revoke behind a confirmation, and the
 * core's coded refusal in the person's language.
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { ItemArtifact, ItemArtifactsCall } from "../../../../shared/bots";
import type { ListedItem } from "../../../../shared/items-v2";
import { I18nProvider, translate } from "../../../lib/i18n";
import ItemArtifacts from "./ItemArtifacts";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Element,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
});
(globalThis as Record<string, unknown>).requestAnimationFrame = (callback: () => void) => setTimeout(callback, 0);

const SHA = "0123456789abcdef".repeat(4);
const ARTIFACT: ItemArtifact = {
	id: `art-${"a".repeat(32)}`,
	name: "out/report.md",
	sha256: SHA,
	size: 2048,
	device: "host-b",
	dispatch: "b".repeat(32),
	item: "item-1",
	generation: 2,
	scope: [],
	revoked: null,
	at: 1,
	dispatchState: "active",
};

let listing: { artifacts: ItemArtifact[]; holder: { device: string; generation: number; dispatch: string } | null };
let refuse: string | null = null;
const artifacts = vi.fn(async (request: ItemArtifactsCall): Promise<unknown> => {
	if (request.action === "artifacts") return listing;
	if (refuse) throw new Error(refuse);
	if (request.action === "artifactRevoke") {
		listing.artifacts = listing.artifacts.map(a => (a.id === request.artifact ? { ...a, revoked: 9 } : a));
		return { artifact: listing.artifacts[0] };
	}
	if (request.action === "artifactRecall") return { artifact: ARTIFACT };
	return { artifact: ARTIFACT, text: "# report", truncated: false };
});
Object.assign(window as unknown as Record<string, unknown>, { omp: { bots: { artifacts } } });

const roots: Root[] = [];
const item = { id: "item-1" } as ListedItem;

async function settle(): Promise<void> {
	for (let i = 0; i < 3; i++)
		await act(async () => {
			await Promise.resolve();
		});
}

async function mount(): Promise<void> {
	const host = document.createElement("div");
	document.body.appendChild(host);
	const root = createRoot(host as unknown as globalThis.Element);
	await act(async () => {
		root.render(
			<I18nProvider>
				<ItemArtifacts item={item} />
			</I18nProvider>,
		);
	});
	await settle();
	roots.push(root);
}

function buttonNamed(name: string): HTMLButtonElement {
	const found = [...document.body.querySelectorAll("button")].find(b => b.textContent?.trim() === name);
	if (!found) throw new Error(`no button ${name}`);
	return found as unknown as HTMLButtonElement;
}

function reactProps(element: object): Record<string, (event: object) => void> {
	const key = Object.keys(element).find(name => name.startsWith("__reactProps$"));
	return key ? (element as Record<string, Record<string, (event: object) => void>>)[key] : {};
}

async function click(button: HTMLButtonElement): Promise<void> {
	await act(async () => button.click());
	await settle();
}

afterEach(() => {
	for (const root of roots.splice(0)) act(() => root.unmount());
	document.body.innerHTML = "";
	artifacts.mockClear();
	refuse = null;
});

describe("ItemArtifacts", () => {
	it("shows nothing for an item whose worker runs here and that has no artifact", async () => {
		listing = { artifacts: [], holder: null };
		await mount();
		expect(document.body.querySelector("[data-item-artifacts]")).toBeNull();
		expect(artifacts).toHaveBeenCalledWith({ action: "artifacts", id: "item-1" });
	});

	it("shows provenance and the short hash, and revokes only after the confirmation", async () => {
		listing = { artifacts: [{ ...ARTIFACT }], holder: { device: "host-b", generation: 2, dispatch: "b".repeat(32) } };
		await mount();
		expect(document.body.querySelector("[data-item-artifacts-holder='host-b']")).not.toBeNull();
		const row = document.body.querySelector(`[data-item-artifact='${ARTIFACT.id}']`);
		expect(row?.textContent).toContain("out/report.md");
		expect(row?.textContent).toContain(SHA.slice(0, 12));
		expect(row?.querySelector(`[data-artifact-sha='${SHA}']`)).not.toBeNull();
		expect(row?.querySelector("[data-device-chip='host-b']")).not.toBeNull();
		await click(buttonNamed(translate("bots.items.artifacts.revoke")));
		expect(artifacts).not.toHaveBeenCalledWith(expect.objectContaining({ action: "artifactRevoke" }));
		const confirm = [...document.body.querySelectorAll("button")].filter(
			b => b.textContent?.trim() === translate("bots.items.artifacts.revoke"),
		);
		await click(confirm[confirm.length - 1] as unknown as HTMLButtonElement);
		expect(artifacts).toHaveBeenCalledWith({ action: "artifactRevoke", artifact: ARTIFACT.id });
		expect(document.body.textContent).toContain(translate("bots.items.artifacts.revoked"));
	});

	it("fetches by path and words the core's refusal in the person's language", async () => {
		listing = { artifacts: [], holder: { device: "host-b", generation: 3, dispatch: "c".repeat(32) } };
		await mount();
		const input = document.body.querySelector("input");
		if (!input) throw new Error("no path field");
		await act(async () => reactProps(input).onChange?.({ target: { value: "../secret" } }));
		refuse = "[artifact_denied] access denied: not a path inside the worktree";
		await click(buttonNamed(translate("bots.items.artifacts.fetch")));
		expect(artifacts).toHaveBeenCalledWith({ action: "artifactRecall", id: "item-1", path: "../secret" });
		expect(document.body.textContent).toContain(translate("ipcError.artifact_denied"));
	});
});
