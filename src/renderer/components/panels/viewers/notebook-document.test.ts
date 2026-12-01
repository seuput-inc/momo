import { describe, expect, it } from "vitest";
import {
	addCell,
	applyFrame,
	editCell,
	fitOutputs,
	lines,
	notebookText,
	type RunOutputs,
	readNotebookDoc,
	startRun,
} from "./notebook-document";

const NOTEBOOK = {
	cells: [
		{ cell_type: "markdown", id: "m1", metadata: { tags: ["intro"] }, source: ["# Title\n", "text"] },
		{
			cell_type: "code",
			id: "c1",
			metadata: {},
			execution_count: 3,
			source: "x = 1\nx",
			outputs: [{ output_type: "execute_result", execution_count: 3, data: { "text/plain": ["1"] }, metadata: {} }],
			attachments: {},
		},
	],
	metadata: { kernelspec: { name: "python3", language: "python" }, custom: { keep: true } },
	nbformat: 4,
	nbformat_minor: 5,
};

describe("notebook document", () => {
	it("writes back what it read, in Jupyter's shape, keeping fields it does not know", () => {
		const doc = readNotebookDoc(JSON.stringify(NOTEBOOK));
		if (!doc) throw new Error("not read");
		expect(doc.language).toBe("python");
		const written = JSON.parse(notebookText(doc));
		expect(written.metadata).toEqual(NOTEBOOK.metadata);
		expect(written.cells[0]).toEqual({ ...NOTEBOOK.cells[0], source: ["# Title\n", "text"] });
		expect(written.cells[1]).toEqual({ ...NOTEBOOK.cells[1], source: ["x = 1\n", "x"] });
		expect(notebookText(doc)).toMatch(/^\{\n "cells": \[/);
	});

	it("saves an edited source and a run's outputs and count", () => {
		const doc = readNotebookDoc(JSON.stringify(NOTEBOOK));
		if (!doc) throw new Error("not read");
		const code = doc.cells[1];
		if (!code) throw new Error("no code cell");
		const run = applyFrame(startRun(), {
			type: "stream",
			run: 1,
			content: { name: "stdout", text: "hello\nworld\n" },
		});
		const edited = editCell(doc, code.key, { source: "print('hello')", outputs: run.outputs, executionCount: 4 });
		const reopened = readNotebookDoc(notebookText(edited));
		expect(reopened?.cells[1]).toMatchObject({
			source: "print('hello')",
			executionCount: 4,
			outputs: [{ output_type: "stream", name: "stdout", text: ["hello\n", "world\n"] }],
		});
	});

	it("adds a code cell with an id after the one named", () => {
		const doc = readNotebookDoc(JSON.stringify(NOTEBOOK));
		if (!doc) throw new Error("not read");
		const { doc: added, key } = addCell(doc, doc.cells[0]?.key ?? null);
		expect(added.cells.map(cell => cell.key)[1]).toBe(key);
		expect(added.cells[1]?.raw.id).toMatch(/^[0-9a-f]{8}$/);
	});

	it("refuses what is not a notebook", () => {
		expect(readNotebookDoc("{")).toBeNull();
		expect(readNotebookDoc('{"cells": 1}')).toBeNull();
	});

	it("splits text into Jupyter's lines", () => {
		expect(lines("a\nb")).toEqual(["a\n", "b"]);
		expect(lines("a\n")).toEqual(["a\n"]);
		expect(lines("")).toEqual([]);
	});
});

describe("a run's frames as outputs", () => {
	const take = (...frames: Parameters<typeof applyFrame>[1][]) =>
		frames.reduce<RunOutputs>((run, frame) => applyFrame(run, frame), startRun()).outputs;

	it("continues a stream of the same name and starts another for a new name", () => {
		expect(
			take(
				{ type: "stream", run: 1, content: { name: "stdout", text: "a" } },
				{ type: "stream", run: 1, content: { name: "stdout", text: "b" } },
				{ type: "stream", run: 1, content: { name: "stderr", text: "!" } },
			),
		).toEqual([
			{ output_type: "stream", name: "stdout", text: "ab" },
			{ output_type: "stream", name: "stderr", text: "!" },
		]);
	});

	it("updates a display in place and clears when told, at once or before the next output", () => {
		const display = (text: string, type: "display_data" | "update_display_data" = "display_data") =>
			({
				type,
				run: 1,
				content: { data: { "text/plain": text }, metadata: {}, transient: { display_id: "p" } },
			}) as const;
		expect(take(display("10%"), display("90%", "update_display_data"))).toEqual([
			{ output_type: "display_data", data: { "text/plain": "90%" }, metadata: {} },
		]);
		expect(
			take(
				{ type: "stream", run: 1, content: { name: "stdout", text: "old" } },
				{ type: "clear_output", run: 1, content: { wait: true } },
				{ type: "stream", run: 1, content: { name: "stdout", text: "new" } },
			),
		).toEqual([{ output_type: "stream", name: "stdout", text: "new" }]);
		expect(
			take(
				{ type: "stream", run: 1, content: { name: "stdout", text: "old" } },
				{ type: "clear_output", run: 1, content: {} },
			),
		).toEqual([]);
	});

	it("keeps an error's name, value and traceback", () => {
		expect(
			take({
				type: "error",
				run: 1,
				content: { ename: "KeyboardInterrupt", evalue: "", traceback: ["\u001b[31mKeyboardInterrupt"] },
			}),
		).toEqual([
			{ output_type: "error", ename: "KeyboardInterrupt", evalue: "", traceback: ["\u001b[31mKeyboardInterrupt"] },
		]);
	});
});

describe("a notebook held to what one save can write", () => {
	const bytes = (text: string) => new TextEncoder().encode(text).byteLength;
	const doc = (outputs: Record<string, unknown>[]) => {
		const read = readNotebookDoc(
			JSON.stringify({
				cells: [
					{ cell_type: "code", metadata: {}, execution_count: 1, source: "kept = 'mine'", outputs: [] },
					{
						cell_type: "code",
						metadata: {},
						execution_count: null,
						source: "for i in range(10**9): print(i)",
						outputs,
					},
				],
				metadata: {},
				nbformat: 4,
				nbformat_minor: 4,
			}),
		);
		if (!read) throw new Error("not read");
		return read;
	};
	const NOTE = "Output cut here";

	it("leaves a notebook that fits as it is", () => {
		const small = doc([{ output_type: "stream", name: "stdout", text: "1\n2\n" }]);
		const running = small.cells[1]?.key ?? "";
		const fitted = fitOutputs(small, new Set([running]), 10_000, NOTE);
		expect(fitted.doc).toBe(small);
		expect(fitted.cut).toEqual([]);
	});

	it("cuts a running cell's stream from its end and says so, never a source or another cell", () => {
		const long = doc([{ output_type: "stream", name: "stdout", text: "é line of output\n".repeat(20_000) }]);
		const running = long.cells[1]?.key ?? "";
		const max = 100_000;
		expect(bytes(notebookText(long))).toBeGreaterThan(max);
		const fitted = fitOutputs(long, new Set([running]), max, NOTE);
		const text = notebookText(fitted.doc);
		expect(bytes(text)).toBeLessThanOrEqual(max);
		expect(bytes(text)).toBeGreaterThan(max - 2_000);
		expect(fitted.cut).toEqual([running]);
		expect(fitted.doc.cells.map(cell => cell.source)).toEqual(long.cells.map(cell => cell.source));
		const outputs = fitted.doc.cells[1]?.outputs ?? [];
		expect(String(outputs[0]?.text).startsWith("é line of output\n")).toBe(true);
		expect(outputs.at(-1)).toEqual({ output_type: "stream", name: "stderr", text: NOTE });
		expect(JSON.parse(text).cells[0]).toEqual(JSON.parse(notebookText(long)).cells[0]);
	});

	it("drops a running cell's last outputs whole when they are not text", () => {
		const image = { output_type: "display_data", data: { "image/png": "A".repeat(30_000) }, metadata: {} };
		const many = doc([{ output_type: "stream", name: "stdout", text: "start\n" }, image, image, image, image]);
		const running = many.cells[1]?.key ?? "";
		const fitted = fitOutputs(many, new Set([running]), 70_000, NOTE);
		expect(bytes(notebookText(fitted.doc))).toBeLessThanOrEqual(70_000);
		const outputs = fitted.doc.cells[1]?.outputs ?? [];
		expect(outputs[0]).toEqual({ output_type: "stream", name: "stdout", text: "start\n" });
		expect(outputs.filter(output => output.output_type === "display_data").length).toBe(2);
		expect(outputs.at(-1)?.text).toBe(NOTE);
	});

	const MAX = 2_000_000;
	/** A cut that lands within one character's written bytes of `max`: the cut found, not an estimate short of it. */
	const expectFitted = (fitted: { doc: ReturnType<typeof doc> }, max: number, slack = 16) => {
		const text = notebookText(fitted.doc);
		expect(bytes(text)).toBeLessThanOrEqual(max);
		expect(bytes(text)).toBeGreaterThan(max - slack);
		expect(text.isWellFormed()).toBe(true);
		return JSON.parse(text);
	};

	it.each([
		["Korean then ASCII", "한".repeat(500_000) + "a".repeat(1_000_000)],
		["line breaks then ASCII", "\n".repeat(180_000) + "a".repeat(800_000)],
		["ASCII then Korean", "a".repeat(1_000_000) + "한".repeat(500_000)],
		["quotes and backslashes then ASCII", '"\\'.repeat(400_000) + "a".repeat(900_000)],
		["control characters then ASCII", "\u0001".repeat(200_000) + "a".repeat(900_000)],
		["emoji, a surrogate pair each", "😀".repeat(600_000)],
		["ASCII then emoji", "a".repeat(1_000_001) + "😀".repeat(300_000)],
	])("cuts a stream of %s to exactly what fits, never splitting a character", (_name, text) => {
		const long = doc([{ output_type: "stream", name: "stdout", text }]);
		const running = long.cells[1]?.key ?? "";
		const fitted = fitOutputs(long, new Set([running]), MAX, NOTE);
		expect(fitted.cut).toEqual([running]);
		const saved = expectFitted(fitted, MAX);
		const kept = saved.cells[1].outputs[0].text.join("");
		expect(text.startsWith(kept)).toBe(true);
		expect(saved.cells[1].outputs.at(-1)).toEqual({ output_type: "stream", name: "stderr", text: [NOTE] });
	});

	it("cuts across a cell's several outputs, dropping the ones that are not text whole", () => {
		const many = doc([
			{ output_type: "display_data", data: { "text/plain": "x".repeat(300_000) }, metadata: {} },
			{ output_type: "error", ename: "E", evalue: "", traceback: ["t".repeat(300_000)] },
			{ output_type: "stream", name: "stdout", text: "한 줄\n".repeat(50_000) },
			{ output_type: "stream", name: "stderr", text: "\n".repeat(30_000) + "a".repeat(900_000) },
			{
				output_type: "execute_result",
				execution_count: 1,
				data: { "text/html": "<b>".repeat(500_000) },
				metadata: {},
			},
		]);
		const running = many.cells[1]?.key ?? "";
		const fitted = fitOutputs(many, new Set([running]), MAX, NOTE);
		const saved = expectFitted(fitted, MAX);
		expect(saved.cells[1].outputs.map((output: { output_type: string }) => output.output_type)).toEqual([
			"display_data",
			"error",
			"stream",
			"stream",
			"stream",
		]);
		expect(saved.cells[1].outputs[2].text.join("")).toBe("한 줄\n".repeat(50_000));
		expect(saved.cells[1].outputs[3].text.join("").length).toBeLessThan(930_000);
	});

	it("holds to the limit at every size between what the person wrote and the whole run", () => {
		const small = doc([
			{ output_type: "stream", name: "stdout", text: 'é"\\\n😀a\u0002\t한'.repeat(40) },
			{ output_type: "display_data", data: { "image/png": "A".repeat(200) }, metadata: {} },
			{ output_type: "stream", name: "stdout", text: "😀\n한a".repeat(40) },
		]);
		const running = small.cells[1]?.key ?? "";
		const floor = bytes(notebookText(editCell(small, running, { outputs: [] })));
		const full = bytes(notebookText(small));
		for (let max = floor; max < full; max++) {
			const text = notebookText(fitOutputs(small, new Set([running]), max, NOTE).doc);
			expect(bytes(text)).toBeLessThanOrEqual(max);
			expect(text.isWellFormed()).toBe(true);
		}
	});

	describe("a notebook that nearly fills a save without the run", () => {
		const nearly = (floor: number) => {
			const make = (pad: number) => {
				const read = readNotebookDoc(
					JSON.stringify({
						cells: [
							{ cell_type: "markdown", metadata: {}, source: "m".repeat(pad) },
							{ cell_type: "code", metadata: {}, execution_count: null, source: "print(1)", outputs: [] },
						],
						metadata: {},
						nbformat: 4,
						nbformat_minor: 4,
					}),
				);
				if (!read) throw new Error("not read");
				return read;
			};
			const base = make(1 + floor - bytes(notebookText(make(1))));
			expect(bytes(notebookText(base))).toBe(floor);
			const running = base.cells[1]?.key ?? "";
			const full = editCell(base, running, {
				outputs: [{ output_type: "stream", name: "stdout", text: "o".repeat(500) }],
			});
			return { base, full, running };
		};
		// About as long as the note in Korean.
		const LONG_NOTE = "출력이 저장 한도를 넘어 여기서 잘렸습니다. ".repeat(3);

		it("keeps the note within the limit", () => {
			const { base, full, running } = nearly(1_999_600);
			const fitted = fitOutputs(full, new Set([running]), MAX, LONG_NOTE);
			expect(fitted.cut).toEqual([running]);
			const saved = expectFitted(fitted, MAX);
			expect(saved.cells[1].outputs.at(-1)).toEqual({ output_type: "stream", name: "stderr", text: [LONG_NOTE] });
			expect(saved.cells[0]).toEqual(JSON.parse(notebookText(base)).cells[0]);
		});

		it("leaves the note out when there is no room for it", () => {
			const { base, full, running } = nearly(MAX - 100);
			const fitted = fitOutputs(full, new Set([running]), MAX, LONG_NOTE);
			expect(fitted.cut).toEqual([running]);
			const text = notebookText(fitted.doc);
			expect(bytes(text)).toBeLessThanOrEqual(MAX);
			const saved = JSON.parse(text);
			expect(saved.cells[1].outputs.some((output: { name?: string }) => output.name === "stderr")).toBe(false);
			expect(saved.cells[0]).toEqual(JSON.parse(notebookText(base)).cells[0]);
		});
	});

	it("never cuts what no run is writing: the person's own text stays even past the limit", () => {
		const long = doc([{ output_type: "stream", name: "stdout", text: "x\n".repeat(50_000) }]);
		const fitted = fitOutputs(long, new Set(), 10_000, NOTE);
		expect(fitted.doc).toBe(long);
		expect(fitted.cut).toEqual([]);
	});
});
