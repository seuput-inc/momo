import { afterEach, describe, expect, it, vi } from "vitest";

const call = vi.fn(async (_method: string, _params: Record<string, unknown>): Promise<unknown> => ({}));
const core = vi.fn(() => ({ call }));
vi.mock("./core/process", () => ({ core: () => core() }));

const { feedUsageBook, readUsageIntoBook } = await import("./usage-book");

afterEach(() => {
	vi.clearAllMocks();
	core.mockImplementation(() => ({ call }));
});

describe("the tab's usage read and the core's usage book", () => {
	it("hands the answer's reports to the core for the tab's account, then answers the page unchanged", async () => {
		const answer = { reports: [{ provider: "anthropic", limits: [] }] };
		await expect(readUsageIntoBook("acc_1", async () => answer)).resolves.toBe(answer);
		expect(call).toHaveBeenCalledWith("usage.ingestStock", { accountId: "acc_1", reports: answer.reports });
	});

	it("feeds nothing for a tab with no registered account, or an answer without reports", async () => {
		await readUsageIntoBook(undefined, async () => ({ reports: [] }));
		await feedUsageBook("acc_1", { error: "no" });
		expect(call).not.toHaveBeenCalled();
	});

	it("marks a failed read on the account and still fails the page's read", async () => {
		await expect(
			readUsageIntoBook("acc_1", async () => {
				throw new Error("bridge closed");
			}),
		).rejects.toThrow("bridge closed");
		expect(call).toHaveBeenCalledWith("usage.recordFailure", {
			accountId: "acc_1",
			message: "bridge closed",
			auth: false,
		});
	});

	it("answers the page even when the core is down", async () => {
		core.mockImplementation(() => {
			throw new Error("core not started");
		});
		const answer = { reports: [] };
		await expect(readUsageIntoBook("acc_1", async () => answer)).resolves.toBe(answer);
		call.mockRejectedValueOnce(new Error("lost"));
		core.mockImplementation(() => ({ call }));
		await expect(readUsageIntoBook("acc_1", async () => answer)).resolves.toBe(answer);
	});
});
