import { describe, expect, it, vi } from "vitest";
import corpus from "../../native/momo/crates/autopilot/src/autopilot/approval/captured-cards.json";
import { findBanViolation } from "../../resources/gui-bridge/modes/autopilot-guard-core";
import type { ExtensionUIRequest, ExtensionUIResponse } from "../shared/rpc-types";
import { type ApproverRun, AutopilotApprover, decideApproval, decideQuestion } from "./autopilot-approver";
import { type CoreAnswer, core } from "./core/process";

const approval = (text: string, id = "r1"): Extract<ExtensionUIRequest, { method: "select" }> => ({
	type: "extension_ui_request",
	id,
	method: "select",
	title: `Allow tool: ${text}`,
	options: ["Approve", "Deny"],
});

const run = (over: Partial<ApproverRun> = {}): ApproverRun => ({
	role: "parent",
	root: "/wt/autopilot-1",
	ship: { autoPush: false, autoRelease: { on: false, cadence: { kind: "every", n: 5 } }, remote: "origin" },
	oneShotRelease: false,
	defaultBranch: "main",
	...over,
});

describe("decideApproval", () => {
	it("approves an ordinary card", async () => {
		expect(await decideApproval(approval("bash\nbun run check:changed"), run())).toEqual({ answer: "Approve" });
		expect((await decideApproval(approval("edit\nsrc/a.ts"), run())).answer).toBe("Approve");
	});

	it("approves an Ask and remember card for this call only, never remembering a folder or file", async () => {
		const remembering: ExtensionUIRequest = {
			type: "extension_ui_request",
			id: "r2",
			method: "select",
			title: "Allow tool: read\n/wt/autopilot-1/src/a.ts",
			options: [
				"Approve Directory: /wt/autopilot-1/src",
				"Approve File",
				"Always Approve Directory: /wt/autopilot-1/src",
				"Always Approve File",
				"Approve Once",
				"Deny",
			],
		};
		expect(await decideApproval(remembering, run())).toEqual({ answer: "Approve Once" });
	});

	it("denies a card whose command breaks a hard limit, with the reason", async () => {
		for (const command of [
			"git push --force origin main",
			"git reset --hard HEAD~3",
			"git branch -D main",
			"rm -rf /",
		]) {
			const decision = await decideApproval(approval(`bash\n${command}`), run());
			expect(decision.answer, command).toBe("Deny");
			expect(decision.reason, command).toBeTruthy();
		}
	});

	it("denies a push in a local-only run and allows the same text only inside the release scope", async () => {
		expect((await decideApproval(approval("bash\ngit push origin HEAD:main"), run())).answer).toBe("Deny");
		expect(
			(await decideApproval(approval("bash\ngit push origin HEAD:main"), run({ oneShotRelease: true }))).answer,
		).toBe("Approve");
	});

	it("never opens the release scope for a child", async () => {
		const child = run({ role: "child", oneShotRelease: true });
		expect((await decideApproval(approval("bash\ngit push origin HEAD:main"), child)).answer).toBe("Deny");
	});
});

describe("the native approval decision and the bridge guard", () => {
	it("matches the captured card corpus including the first refusal reason in each scope", async () => {
		const root = "/work/repo-autopilot";
		const scopes = [
			run({ root }),
			run({ root, oneShotRelease: true }),
			run({ root, role: "child", oneShotRelease: true }),
		];
		for (const [text, ...reasons] of corpus) {
			if (typeof text !== "string") throw new Error("invalid corpus row");
			for (const [i, scope] of scopes.entries()) {
				const reason = findBanViolation(text, {
					root,
					role: scope.role,
					shipLevel: "local",
					oneShotRelease: scope.oneShotRelease,
				});
				expect(reason ?? null, text).toBe(reasons[i]);
				expect(await decideApproval(approval(text), scope), text).toEqual(
					reason ? { answer: "Deny", reason } : { answer: "Approve" },
				);
			}
		}
	});

	it("keeps the bridge's phrase boundaries and precedence in prose and inline code", async () => {
		const examples = [
			"git push\n--force",
			"git reset",
			"git clean\n-x",
			"git rebase",
			"git commit --amend",
			"git filter-repo",
			"git update-ref",
			"git stash\u00a0drop",
			"git branch -M",
			"git tag -d",
			"git remote rename",
			"git reflog expire",
			"git gc --prune",
			"gh repo delete",
			"rm -fr ~/",
			'fs.rmSync("/path")',
			"gitpush",
			"git pushy",
			"git resetter",
			"git status; reset",
			"gh repo delete and git reset then git push --force",
			"git push",
			"αgit push +ref",
			"git stash\u0085drop",
		];
		for (const example of examples) {
			const text = `note: ${example} here`;
			const reason = findBanViolation(text, { root: run().root });
			expect(await decideApproval(approval(text), run()), text).toEqual(
				reason ? { answer: "Deny", reason } : { answer: "Approve" },
			);
		}
	});

	it("checks option details and the configured release remote and default branch", async () => {
		const scope = run({ defaultBranch: "dev", ship: { ...run().ship, remote: "upstream" }, oneShotRelease: true });
		const card = { ...approval("bash"), optionDetails: [{}, { description: "git push upstream HEAD:dev" }] };
		expect(await decideApproval(card, scope)).toEqual({ answer: "Approve" });
		expect(
			(await decideApproval({ ...card, optionDetails: [{ description: "git push origin HEAD:main" }] }, scope))
				.answer,
		).toBe("Deny");
		expect(await decideApproval({ ...approval("ls"), options: ["Approve Once", "Deny"] }, scope)).toEqual({
			answer: "Deny",
			reason: "not an approval card",
		});
	});

	it("denies a card and cancels a question if the core cannot answer", async () => {
		const failed = vi.spyOn(core(), "call").mockRejectedValue(new Error("connection lost"));
		try {
			expect(await decideApproval(approval("ls"), run())).toMatchObject({
				answer: "Deny",
				reason: expect.stringContaining("connection lost"),
			});
			expect(await decideQuestion({ type: "extension_ui_request", id: "q", method: "ask", questions: [] })).toEqual({
				type: "extension_ui_response",
				id: "q",
				cancelled: true,
			});
		} finally {
			failed.mockRestore();
		}
	});
});

describe("decideQuestion", () => {
	it("answers an ask with each question's recommended option and declines one without", async () => {
		const request: ExtensionUIRequest = {
			type: "extension_ui_request",
			id: "q1",
			method: "ask",
			questions: [
				{ id: "a", question: "Which?", options: [{ label: "One" }, { label: "Two" }], recommended: 1 },
				{ id: "b", question: "Sure?", options: [{ label: "Yes" }] },
			],
		};
		expect(await decideQuestion(request)).toEqual({
			type: "extension_ui_response",
			id: "q1",
			cancelled: true,
		});
		const first = { ...request, questions: request.questions.slice(0, 1) } as ExtensionUIRequest;
		expect(await decideQuestion(first)).toEqual({
			type: "extension_ui_response",
			id: "q1",
			answers: [{ id: "a", selectedOptions: ["Two"] }],
		});
	});

	it("declines selects, confirms, inputs and editors", async () => {
		for (const request of [
			{ type: "extension_ui_request", id: "s", method: "select", title: "Pick", options: ["a", "b"] },
			{ type: "extension_ui_request", id: "c", method: "confirm", title: "Sure?", message: "m" },
			{ type: "extension_ui_request", id: "e", method: "editor", title: "Edit" },
		] as ExtensionUIRequest[]) {
			expect(await decideQuestion(request)).toEqual({
				type: "extension_ui_response",
				id: request.id,
				cancelled: true,
			});
		}
	});
});

describe("AutopilotApprover", () => {
	function harness(runs: Record<string, ApproverRun>) {
		const answers: Array<{ tabId: string; response: ExtensionUIResponse }> = [];
		const approver = new AutopilotApprover({
			runOf: tabId => runs[tabId],
			answer: async (tabId, response) => {
				answers.push({ tabId, response });
			},
		});
		return { approver, answers };
	}

	it("answers the approval cards of an autopilot tab and leaves other tabs alone", async () => {
		const { approver, answers } = harness({ ap: run() });
		expect(approver.handle("ap", approval("bash\nls"))).toBe(true);
		expect(approver.handle("other", approval("bash\nls", "r2"))).toBe(false);
		await approver.idle();
		expect(answers).toEqual([
			{ tabId: "ap", response: { type: "extension_ui_response", id: "r1", value: "Approve" } },
		]);
	});

	it("answers stock's card with the session option for this call only, so every later call is checked again", async () => {
		const { approver, answers } = harness({ ap: run() });
		const card = { ...approval("bash\nls"), options: ["Approve", "Approve bash for this session", "Deny"] };
		expect(approver.handle("ap", card as ExtensionUIRequest)).toBe(true);
		await approver.idle();
		expect(answers[0]?.response).toEqual({ type: "extension_ui_response", id: "r1", value: "Approve" });
	});

	it("starts answers in card order when core decisions arrive in reverse order", async () => {
		const first = Promise.withResolvers<CoreAnswer<{ answer: string }>>();
		const decision = { result: { answer: "Approve" }, bin: null, generation: 1 };
		const calls = vi.spyOn(core(), "call").mockReturnValueOnce(first.promise).mockResolvedValueOnce(decision);
		try {
			const { approver, answers } = harness({ ap: run() });
			approver.handle("ap", approval("ls", "first"));
			approver.handle("ap", approval("ls", "second"));
			await new Promise(resolve => setImmediate(resolve));
			expect(answers).toEqual([]);
			first.resolve(decision);
			await approver.idle();
			expect(answers.map(({ response }) => response.id)).toEqual(["first", "second"]);
		} finally {
			calls.mockRestore();
		}
	});

	it("denies a violating card", async () => {
		const { approver, answers } = harness({ ap: run() });
		approver.handle("ap", approval("bash\ngit push --force origin x"));
		await approver.idle();
		expect(answers[0]?.response).toEqual({ type: "extension_ui_response", id: "r1", value: "Deny" });
	});

	it("answers a parent's remaining questions but leaves a child's to its parent", async () => {
		const request: ExtensionUIRequest = {
			type: "extension_ui_request",
			id: "q",
			method: "confirm",
			title: "Continue?",
			message: "m",
		};
		const { approver, answers } = harness({ parent: run(), child: run({ role: "child" }) });
		expect(approver.handle("parent", request)).toBe(true);
		expect(approver.handle("child", request)).toBe(false);
		await approver.idle();
		expect(answers.map(entry => entry.tabId)).toEqual(["parent"]);
	});

	it("leaves the control tools' own confirmation cards and sign-in traffic to the person", () => {
		const { approver, answers } = harness({ ap: run() });
		const card: ExtensionUIRequest = {
			type: "extension_ui_request",
			id: "k",
			method: "confirm",
			title: "[Momo] Stop session?",
			message: "m",
		};
		expect(approver.handle("ap", card)).toBe(false);
		expect(
			approver.handle("ap", { type: "extension_ui_request", id: "u", method: "open_url", url: "https://x" }),
		).toBe(false);
		expect(approver.handle("ap", { type: "extension_ui_request", id: "n", method: "notify", message: "hi" })).toBe(
			false,
		);
		expect(answers).toEqual([]);
	});

	it("keeps going when an answer fails to send", async () => {
		const approver = new AutopilotApprover({
			runOf: () => run(),
			answer: async () => {
				throw new Error("gone");
			},
		});
		approver.handle("ap", approval("bash\nls"));
		await expect(approver.idle()).resolves.toBeUndefined();
	});
});
