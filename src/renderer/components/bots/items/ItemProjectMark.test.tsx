/**
 * An item's project mark is the sidebar's picture for that project, read on the computer that has the folder: this one,
 * the bot's paired host or the paired computer its worker runs on; and never a broken picture or an ask nobody answers.
 */
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { SessionTargetQuery } from "../../../../shared/session-target";
import { resetLastReadForTest } from "../../../lib/last-read";
import { useRemoteStore } from "../../../stores/remote";
import { resetSessionTargetsForTest } from "../../../stores/session-targets";
import { useSidebarPrefs } from "../../../stores/sidebar-prefs";
import { useSidebarProjects } from "../../../stores/sidebar-projects";
import { ItemProjectMark } from "./ItemProjectMark";

const PNG = "data:image/png;base64,AAAA";
const root = (cwd: string) => (cwd.startsWith("/code/shop") ? "/code/shop" : cwd);
const targets = vi.fn(async (rows: SessionTargetQuery[], _device?: string) =>
	Object.fromEntries(
		rows.map(({ sessionPath, cwd }) => [
			sessionPath,
			cwd === "/gone"
				? null
				: {
						path: cwd,
						repository: { root: root(cwd), name: root(cwd).split("/").pop() ?? "" },
						head: { kind: "branch" as const, name: "main" },
					},
		]),
	),
);
const artwork = vi.fn(async (roots: string[], _device?: string) =>
	Object.fromEntries(
		roots.map(path => [path, path === "/code/shop" ? { src: PNG, source: "repository" as const } : null]),
	),
);
const hosts = (online: boolean) =>
	useRemoteStore.setState({
		state: { hosts: [{ deviceId: "desk", name: "Desk", state: online ? "online" : "offline" }] } as never,
	});

let view: Root;
beforeEach(() => {
	const { window, document, HTMLElement, Event, Node } = parseHTML("<html><body></body></html>");
	for (const [key, value] of Object.entries({
		window,
		document,
		HTMLElement,
		Event,
		Node,
		IS_REACT_ACT_ENVIRONMENT: true,
	}))
		vi.stubGlobal(key, value);
	Reflect.set(window, "omp", { sessions: { targets, artwork } });
	view = createRoot(globalThis.document.body);
	hosts(true);
});
afterEach(async () => {
	await act(async () => view.unmount());
	resetSessionTargetsForTest();
	resetLastReadForTest();
	useSidebarPrefs.setState({ projectEmoji: {}, projectColors: {} });
	useSidebarProjects.setState({ lists: {} });
	useRemoteStore.getState().reset();
	targets.mockClear();
	artwork.mockClear();
	vi.unstubAllGlobals();
});

const draw = (...items: Parameters<typeof ItemProjectMark>[0]["item"][]) =>
	act(async () =>
		view.render(items.map((item, index) => <ItemProjectMark item={item} key={index} name="Shop front" />)),
	);
const marks = () => [...document.querySelectorAll("[data-item-project-mark]")];
const kind = (mark = marks()[0]) =>
	mark?.querySelector("[data-project-artwork]")?.getAttribute("data-project-artwork") ?? null;
const letter = () => document.querySelector('[data-project-artwork="letter"]');

it("draws the repository's picture for a project here, once asked for every row of it", async () => {
	await draw({ projectFolder: "/code/shop" }, { projectFolder: "/code/shop" }, { projectFolder: "/code/shop/api" });
	expect(marks().map(kind)).toEqual(["image", "image", "image"]);
	expect(document.querySelector("img")?.getAttribute("src")).toBe(PNG);
	// Two folders, one of them twice; one repository.
	expect(targets.mock.calls.flatMap(([rows]) => rows.map(row => row.cwd))).toEqual(["/code/shop", "/code/shop/api"]);
	expect(artwork).toHaveBeenCalledTimes(1);
	expect(targets.mock.calls[0]?.[1]).toBeUndefined();
});

it("asks the bot's paired computer, or the one its worker runs on", async () => {
	await draw({ device: "desk", projectFolder: "/code/shop" });
	expect(kind()).toBe("image");
	expect(targets.mock.calls[0]?.[1]).toBe("desk");
	expect(artwork.mock.calls[0]).toEqual([["/code/shop"], "desk"]);
	await draw({ projectDevice: "desk", projectFolder: "/code/api" });
	expect(targets.mock.calls.at(-1)).toEqual([[{ sessionPath: "/code/api", cwd: "/code/api" }], "desk"]);
});

it("waits for a computer that is away and never asks one this computer is not paired with", async () => {
	hosts(false);
	await draw(
		{ device: "desk", projectFolder: "/code/shop" },
		{ device: "desk", projectDevice: "far", projectFolder: "/x" },
	);
	expect(targets).not.toHaveBeenCalled();
	expect(marks().map(kind)).toEqual(["letter", "letter"]);
	await act(async () => hosts(true));
	expect(marks().map(kind)).toEqual(["image", "letter"]);
	expect(targets.mock.calls.map(call => call[1])).toEqual(["desk"]);
});

it("draws the emoji the person chose for the project, on its own computer", async () => {
	useSidebarPrefs.setState({ projectEmoji: { "/code/shop": "🛒" } });
	useSidebarProjects.setState({
		lists: { desk: { projects: [], removed: [], worktrees: {}, layout: { projectEmoji: { "/code/shop": "🍁" } } } },
	} as never);
	await draw({ projectFolder: "/code/shop" }, { device: "desk", projectFolder: "/code/shop" });
	expect(marks().map(mark => mark.textContent)).toEqual(["🛒", "🍁"]);
	expect(document.querySelector("[data-project-artwork]")).toBeNull();
});

it("falls back to the letter mark: no picture, a folder that is gone, an older host and a picture that fails", async () => {
	useSidebarPrefs.setState({ projectColors: { "/code/api": "pink" } });
	await draw({ projectFolder: "/code/api" });
	expect(letter()?.textContent).toBe("A");
	expect(letter()?.getAttribute("data-mark-hue")).toBe("pink");
	await draw({ projectFolder: "/gone" });
	expect(letter()?.textContent).toBe("S");
	targets.mockClear();
	await draw({ device: "desk" });
	expect(letter()?.textContent).toBe("S");
	expect(targets).not.toHaveBeenCalled();
	await draw({ projectFolder: "/code/shop" });
	const image = document.querySelector("img");
	await act(async () => image?.dispatchEvent(new Event("error")));
	expect(document.querySelector("img")).toBeNull();
	expect(letter()?.textContent).toBe("S");
});
