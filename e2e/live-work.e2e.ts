import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { expect, type Locator, type Page, test } from "@playwright/test";
import { dragTabToPane, exitApp, launchApp } from "./harness";

async function expectLiveRows(group: Locator) {
	await expect(group.locator(".omp-work-head, .omp-execution-group-header")).toHaveCount(0);
	await expect(group.locator('[data-step-state="running"], .omp-work-sub').first()).toBeVisible();
	const list = group.locator(".omp-process-group");
	await expect(list).toBeVisible();
	expect(await list.evaluate(element => element.clientHeight)).toBeGreaterThan(0);
	expect(
		await group.locator(".omp-process-group > [data-flip-key], .omp-live-step > .omp-work-sub").count(),
	).toBeLessThanOrEqual(3);
}

async function withLiveWorkApp(
	history: number,
	body: (page: Page) => Promise<void>,
	env: Record<string, string> = {},
): Promise<void> {
	const profile = await fs.mkdtemp(path.join(os.tmpdir(), "momo-steps-"));
	const project = path.join(profile, "project");
	const desktop = path.join(profile, "desktop");
	const agent = path.join(profile, "agent");
	await Promise.all([fs.mkdir(project), fs.mkdir(desktop), fs.mkdir(agent)]);
	await fs.writeFile(path.join(desktop, "prefs.json"), JSON.stringify({ language: "en", firstRunComplete: true }));
	const app = await launchApp({
		project,
		desktop,
		agent,
		profile,
		env: {
			MOMO_TEST_HISTORY: String(history),
			...env,
		},
	});
	try {
		const page = await app.firstWindow();
		await page.setViewportSize({ width: 1440, height: 900 });
		await page.waitForFunction(() => window.omp?.rpc != null);
		await expect
			.poll(async () => (await page.evaluate(() => window.omp.sidecar.getStatus())).status, { timeout: 60_000 })
			.toBe("ready");
		await body(page);
	} finally {
		await exitApp(app);
		await fs.rm(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
	}
}

// A multi-step turn must keep one running work group and one work card: the
// pending head, then the run's card, which its streaming row hands to its history row intact.
test("a multi-step turn keeps one live work group and work surface", async () => {
	await withLiveWorkApp(0, async page => {
		await page.evaluate(() => {
			const w = window as unknown as { __probe: string[]; __panels: number };
			w.__probe = [];
			w.__panels = 0;
			let last = "";
			const seen = new WeakSet<Element>();
			setInterval(() => {
				const groups = document.querySelectorAll(".omp-execution-group").length;
				const running = document.querySelectorAll('.omp-execution-group[data-state="running"]').length;
				const panels = [...document.querySelectorAll(".omp-live-step")];
				for (const panel of panels)
					if (!seen.has(panel)) {
						seen.add(panel);
						w.__panels++;
					}
				const tag = `groups=${groups} running=${running} panels=${panels.length}`;
				if (tag !== last) {
					w.__probe.push(tag);
					last = tag;
				}
			}, 10);
		});
		const input = page.locator("textarea").first();
		await input.fill("fixture steps");
		await input.press("Enter");
		await expect(page.locator("[data-transcript-kind]").filter({ hasText: "Steps finished" })).toHaveCount(1, {
			timeout: 30_000,
		});
		const result = await page.evaluate(() => {
			const w = window as unknown as { __probe: string[]; __panels: number };
			return { probe: w.__probe, panelMounts: w.__panels };
		});
		// Never two work groups; the pending head and one card, never a remount.
		expect(result.probe.filter(state => !state.startsWith("groups=0") && !state.startsWith("groups=1"))).toEqual([]);
		expect(result.panelMounts).toBeLessThanOrEqual(2);
	});
});

test("opening the thinking header still leads to three rows and a focused tool", async () => {
	await withLiveWorkApp(
		0,
		async page => {
			const input = page.locator("textarea").first();
			await input.fill("fixture work view");
			await input.press("Enter");
			const group = page.locator(".omp-execution-group").last();
			const header = group.locator(".omp-execution-group-header");
			await header.press("Enter");
			await expect(header).toHaveAttribute("aria-expanded", "true");
			const next = () => page.evaluate(() => window.omp.rpc.command({ type: "bash", command: "fixture:work-next" }));
			for (const [index, kind] of [
				"bash",
				"write",
				"read",
				"task",
				"wait",
				"wait",
				"browser",
				"computer",
				"edit",
			].entries()) {
				await next();
				await expect(group.locator(":scope > .omp-live-step")).toHaveAttribute("data-surface", kind);
				const current = group.locator(`[data-tool-call-id="work-view-${index}"] .omp-tool-header`);
				await expect(current.locator('[data-step-state="running"]')).toBeVisible();
				await expectLiveRows(group);
				if (index === 0) {
					await expect(current).toBeFocused();
					// Change the list's page position before appending the next tool. An existing
					// row that stays at the same list offset must never glide by this distance.
					await group.evaluate(element => {
						const list = element.querySelector<HTMLElement>(".omp-process-group");
						const above = element.querySelector<HTMLElement>(".omp-live-step");
						const row = list?.firstElementChild;
						if (!row || !above) throw new Error("Missing live row");
						Reflect.set(element, "firstRow", row);
						const animate = row.animate.bind(row);
						row.animate = (...args) => {
							Reflect.set(element, "firstRowMoved", true);
							return animate(...args);
						};
						above.style.paddingTop = "48px";
					});
				}
				if (index === 1) {
					expect(
						await group.evaluate(element => {
							const above = element.querySelector<HTMLElement>(".omp-live-step");
							above?.style.removeProperty("padding-top");
							const first = element.querySelector(".omp-process-group > [data-flip-key]");
							return first === Reflect.get(element, "firstRow") && !Reflect.get(element, "firstRowMoved");
						}),
					).toBe(true);
				}
			}
		},
		{ MOMO_TEST_WORK_RICH: "1" },
	);
});

// The bounded work surface must not create overflow beneath transcript rows.
test("the live work surface never stretches the transcript below its rows", async () => {
	await withLiveWorkApp(40, async page => {
		const input = page.locator("textarea").first();
		await input.fill("fixture edits");
		await input.press("Enter");
		const group = page.locator(".omp-execution-group[data-live-steps]");
		const last = group.locator('[data-tool-call-id$="-6"]');
		await expect(last.locator('[data-step-state="running"]')).toBeVisible({ timeout: 30_000 });
		await expectLiveRows(group);
		await expect(group.locator(".omp-process-group > [data-flip-key]")).toHaveCount(3);
		await last.locator(".omp-tool-header").press("Enter");
		await expect(last).toContainText("step 7 output 8", { timeout: 30_000 });

		const layout = () =>
			page.evaluate(() => {
				const scroll = document.querySelector<HTMLElement>(".omp-transcript-scroll");
				const canvas = document.querySelector<HTMLElement>(".omp-transcript-canvas");
				const rows = [
					...(canvas?.querySelectorAll<HTMLElement>(":scope > .omp-transcript-rows > [data-index]") ?? []),
				];
				if (!scroll || !canvas || rows.length === 0) return null;
				const contentBottom = Math.max(...rows.map(row => row.getBoundingClientRect().bottom));
				return {
					// Scrollable height the rows do not account for.
					overflow: scroll.scrollHeight - canvas.offsetHeight,
					// Empty band between the last row and the bottom of the viewport.
					emptyBelow: scroll.getBoundingClientRect().bottom - contentBottom,
				};
			});
		// Let the tail follower settle on the finished log, then the transcript must
		// end at its last row and the view must sit on it.
		await expect.poll(async () => (await layout())?.emptyBelow, { timeout: 5_000 }).toBeLessThan(40);
		const settled = await layout();
		expect(settled?.overflow).toBe(0);
		expect(settled?.emptyBelow).toBeLessThan(40);
	});
});

test("live work follows tool kinds and streams output", async () => {
	test.setTimeout(process.env.MOMO_WORK_SCREENSHOTS ? 300_000 : 120_000);
	await withLiveWorkApp(0, async page => {
		const directory = process.env.MOMO_WORK_SCREENSHOTS;
		// Every painted frame records progress, the number of rows, the head's
		// height and how much of the head's narrative shows (the opaque incoming layer over the
		// outgoing one: in + out × (1 − in)).
		await page.evaluate(() => {
			const samples: {
				at: number;
				card: number;
				head: number;
				progress: boolean;
				rows: number;
				narrative: number;
				pending: boolean;
				step: string;
			}[] = [];
			const sampler = { samples, running: true };
			Reflect.set(window, "__ompCardFrames", sampler);
			// Which card element a frame saw: a remount shows up as a new number.
			const cards = new WeakMap<Element, number>();
			const tick = () => {
				const card = document.querySelector<HTMLElement>(
					'.omp-execution-group[data-state="running"] > .omp-live-step',
				);
				if (card) {
					if (!cards.has(card)) cards.set(card, samples.length);
					const group = card.parentElement!;
					const marks = [
						...group.querySelectorAll(
							'.omp-work-status[data-state="running"], .omp-work-card-button [data-state="pending"], [data-step-state="running"], .omp-live-step > .omp-work-sub',
						),
					];
					const reply = group
						.closest(".omp-transcript-scroll")
						?.querySelector(".omp-streaming-turn .omp-streaming");
					if (reply?.textContent?.trim()) marks.push(reply);
					const progress = marks.some(
						mark => mark.checkVisibility({ checkVisibilityCSS: true }) && mark.getBoundingClientRect().height > 0,
					);
					const opacity = (selector: string) => {
						const layer = card.querySelector<HTMLElement>(`.omp-work-head .omp-work-frame${selector}`);
						return layer ? Number(getComputedStyle(layer).opacity) : 0;
					};
					const incoming = opacity("[data-incoming]");
					const narrative = card.hasAttribute("data-pending")
						? Number(!!card.querySelector(".omp-work-narrative")?.checkVisibility({ checkOpacity: true }))
						: incoming + opacity("[data-outgoing]") * (1 - incoming);
					samples.push({
						at: performance.now(),
						card: cards.get(card) ?? -1,
						head: card.querySelector<HTMLElement>(":scope > .omp-work-head")?.offsetHeight ?? 0,
						progress,
						rows: group.querySelectorAll(".omp-process-group > [data-flip-key], .omp-live-step > .omp-work-sub")
							.length,
						narrative,
						pending: card.hasAttribute("data-pending"),
						step: card.dataset.surface ?? "",
					});
				}
				if (sampler.running) requestAnimationFrame(tick);
			};
			requestAnimationFrame(tick);
		});
		const input = page.locator("textarea").first();
		await input.fill("fixture work view");
		await input.press("Enter");
		const surface = page.locator(".omp-execution-group > .omp-live-step");
		const group = page.locator(".omp-execution-group");
		const control = (command: string) =>
			page.evaluate(command => window.omp.rpc.command({ type: "bash", command }), command);
		const capture = async (kind: string) => {
			if (!directory) return;
			await fs.mkdir(directory, { recursive: true });
			for (const [theme, label] of [
				["light", "Momo Light"],
				["dark", "Momo Dark"],
			]) {
				await input.fill("/theme");
				await page.getByRole("button", { name: "Send", exact: true }).first().click();
				const picker = page.getByRole("dialog");
				await picker.getByPlaceholder("Search themes…").fill(label);
				await picker
					.locator("[data-theme-entry]")
					.filter({ hasText: new RegExp(label, "i") })
					.click();
				await expect(picker).toHaveCount(0);
				const noticeClose = page.getByRole("button", { name: "Close", exact: true });
				if (await noticeClose.count()) await noticeClose.click();
				await expect(noticeClose).toHaveCount(0);
				await page.screenshot({
					path: path.join(directory, `${kind}-${theme}.png`),
					scale: "css",
					animations: "disabled",
				});
			}
		};
		await expect(surface).toHaveAttribute("data-surface", "thinking");
		await expect(surface.locator(".omp-work-sub")).toContainText("Preparing the workspace");
		await expect(surface.locator(".omp-work-stage")).toHaveCount(0);
		await capture("thinking");
		const kinds = [
			"bash",
			"write",
			"read",
			"task",
			"wait",
			"wait",
			"browser",
			"computer",
			"edit",
			"eval",
			"grep",
			"glob",
			"web_search",
		];
		let left = 0;
		for (const [index, kind] of kinds.entries()) {
			await control("fixture:work-next");
			await expect(surface).toHaveAttribute("data-surface", kind);
			const content = group.locator(`[data-tool-call-id="work-view-${index}"]`);
			const button = content.locator(".omp-tool-header");
			await expect(button.locator('[data-step-state="running"]')).toBeVisible();
			await expectLiveRows(group);
			if (index === 0) left = await button.evaluate(row => row.getBoundingClientRect().left);
			const inspect = kind !== "task" && kind !== "wait";
			if (inspect) {
				await button.press("Enter");
				await expect(button).toHaveAttribute("aria-expanded", "true");
			}
			if (kind === "bash") {
				await expect(content).toContainText("Checking renderer components");
				await expect(surface.locator(".omp-work-notes-line")).toHaveCount(2);
				await expect(surface.locator(".omp-work-notes")).toContainText("Workspace coordination is ready.");
				await expect(surface.locator(".omp-work-notes")).toContainText(
					"Check keyboard reachability before finishing.",
				);
				await expect(page.locator(".omp-custom-turn")).toHaveCount(0);
				await capture("notes");
				await surface.locator(".omp-work-notes-line").first().click();
				await expect(surface.locator(".omp-work-notes-body")).toBeVisible();
				await capture("notes-expanded");
				await surface.locator(".omp-work-notes-line").first().click();
				await control("fixture:work-output");
				await expect(content.locator(".omp-bash-output")).toContainText("Checking workspace state");
				await expect(content.locator(".omp-bash-output")).toContainText("All types are valid");
			} else if (kind === "write" || kind === "read") {
				if (kind === "write") {
					const file = content.getByRole("button", { name: "File content", exact: true });
					await expect(file).toHaveAttribute("aria-expanded", "false");
					await file.press("Enter");
					await expect(file).toHaveAttribute("aria-expanded", "true");
				}
				await expect(content).toContainText("title: 'Live work'");
			} else if (kind === "task") {
				// The agent lanes remain available above the tool rows.
				const lanes = surface.locator(".omp-work-card-button");
				await expect(lanes.filter({ hasText: "WorkspaceScout" })).toContainText("Reading source files");
				await expect(lanes.filter({ hasText: "WorkspaceReview" })).toContainText("Reviewing keyboard navigation");
				await expect(surface.locator(".omp-work-stage")).toHaveCount(0);
			} else if (kind === "wait") {
				await expect(surface.locator(".omp-work-sub")).toContainText("Waiting for");
				await expect(surface.locator(".omp-work-stage")).toHaveCount(0);
				// The card draws no strip of steps of its own, and an auto-followed agent none either.
				await expect(surface.locator(".omp-live-work-strip")).toHaveCount(0);
			} else if (kind === "browser" || kind === "computer") {
				await expect(content.locator("img")).toBeVisible();
				await expect
					.poll(() =>
						content
							.locator("img")
							.first()
							.evaluate(image => image.getBoundingClientRect().height),
					)
					.toBeGreaterThan(40);
			} else if (kind === "edit") {
				await expect(content.locator(".omp-tool-diff-well")).toBeVisible();
			} else if (kind === "web_search") {
				await expect(content).toContainText("Keyboard accessibility");
				await expect(content).toContainText("Make every control reachable with the keyboard.");
			}
			if (index !== 5) await capture(kind);
			if (inspect) {
				await button.press("Space");
				await expect(button).toHaveAttribute("aria-expanded", "false");
			}
		}
		const frames = await page.evaluate(() => {
			const sampler = Reflect.get(window, "__ompCardFrames") as {
				running: boolean;
				samples: {
					at: number;
					card: number;
					head: number;
					progress: boolean;
					rows: number;
					narrative: number;
					pending: boolean;
					step: string;
				}[];
			};
			sampler.running = false;
			return sampler.samples;
		});
		if (directory) await fs.writeFile(path.join(directory, "live-card-frames.json"), JSON.stringify(frames));
		// Every run's own numbers, so a nightly's log shows the rate against the floor below, not only a failure's.
		const spanMs = frames.length > 1 ? (frames.at(-1)?.at ?? 0) - (frames[0]?.at ?? 0) : 0;
		console.log(
			`[live-work] frames=${frames.length} span=${Math.round(spanMs)}ms fps=${spanMs > 0 ? ((frames.length - 1) / (spanMs / 1000)).toFixed(1) : "n/a"}`,
		);
		// One sample per animation frame: enough of them to judge the heights below, not a frame rate. A hosted
		// runner's virtual GPU paints 40 to 75 in this run; a busy Mac 67 to 83 (21 Oct 2026, it once read over 100).
		expect(frames.length).toBeGreaterThan(40);
		// The thinking head gives way to the tool rows with no gap in progress.
		const firstTool = frames.findIndex(frame => frame.head === 0);
		expect(firstTool).toBeGreaterThan(0);
		const thinking = frames.slice(0, firstTool);
		expect(new Set(thinking.map(frame => frame.head)).size, "thinking head heights").toBe(1);
		expect(
			frames.filter(frame => !frame.progress),
			"frames missing progress",
		).toEqual([]);
		expect(frames.slice(firstTool).every(frame => frame.head === 0 && frame.rows >= 1 && frame.rows <= 3)).toBe(true);
		// One card for the whole run: the streaming row finalizes into its history row under the
		// same element (the pending head before it is a separate placeholder in the same frame).
		expect(new Set(frames.filter(frame => !frame.pending).map(frame => frame.card)).size, "card mounts").toBe(1);
		// The pending and thinking heads keep the whole narrative visible.
		expect(Math.min(...thinking.map(frame => frame.narrative)), "narrative visibility").toBeGreaterThanOrEqual(0.999);
		// Exercise the exact drag-to-split path, including a 2×2 pane layout.
		if (directory) {
			const tabs = await page.evaluate(() => window.omp.tabs.list());
			const first = tabs.find(tab => tab.active)?.tabId;
			if (!first) throw new Error("No active tab");
			const spawned = await page.evaluate(() => window.omp.tabs.spawn({ kind: "agent" }));
			if (!spawned?.tabId) throw new Error("No spawned tab");
			await dragTabToPane(page, spawned.tabId, 0, 0.92, 0.5);
			await expect(page.locator(".omp-session-pane")).toHaveCount(2);
			for (const targetIndex of [0, 2]) {
				const tab = await page.evaluate(() => window.omp.tabs.spawn({ kind: "agent" }));
				if (!tab?.tabId) throw new Error("No spawned split tab");
				await dragTabToPane(page, tab.tabId, targetIndex, 0.5, 0.92);
			}
			await expect(page.locator(".omp-session-pane")).toHaveCount(4);
			const pane = page.locator(`[data-tab-id="${first}"]`);
			await capture("two-by-two-split");
			const box = await pane.boundingBox();
			const work = await pane.locator(".omp-execution-group").boundingBox();
			if (!box || !work) throw new Error("Missing live split surface");
			expect(work.height).toBeLessThan(box.height * 0.5);
			await expectLiveRows(pane.locator(".omp-execution-group"));
			await page.screenshot({
				path: path.join(directory, "split-2x2-dark.png"),
				scale: "css",
				animations: "disabled",
			});
			// Finish the held turn in its original pane, not the focused sibling.
			await page.evaluate(
				id => window.omp.rpc.commandForTab(id, { type: "bash", command: "fixture:work-next" }),
				first,
			);
		} else {
			await control("fixture:work-next");
		}
		await expect(page.locator('.omp-live-step[data-following="true"]')).toHaveCount(0);
		await expect(page.locator(".omp-execution-group-header").first()).toHaveAttribute("aria-expanded", "false");
		await page.locator(".omp-execution-group-header").first().click();
		await expect(page.locator(".omp-execution-group-body").first()).toBeVisible();
		const firstRow = page.locator('[data-tool-call-id="work-view-0"] .omp-tool-header');
		await expect(firstRow).toBeVisible();
		if (!directory) expect(await firstRow.evaluate(row => row.getBoundingClientRect().left)).toBe(left);
	});
});
