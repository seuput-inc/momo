import { describe, expect, it } from "vitest";
import {
	addCell,
	applyFrame,
	editCell,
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
