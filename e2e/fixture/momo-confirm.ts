/** Same host confirmation in the responsive harness and the fake session on a paired host. */
export const momoConfirm = {
	"card-install": {
		title: "[Momo] Install skill",
		message: JSON.stringify({
			message: "Install this skill for all agents in this project?",
			momoInstall: {
				kind: "skill",
				name: "weekly-summary",
				scope: "project",
				source: "./weekly-summary/SKILL.md",
				review: {
					risk: "warning",
					findings: [{ line: 8, risk: "warning", rule: "network", text: "Downloads a remote file" }],
				},
			},
		}),
	},
	"card-routine-reply": {
		title: "[Momo] Send external reply",
		message: JSON.stringify({
			kind: "routineReply",
			routine: "Weekly project update",
			recipient: "Telegram · Project team · 12345",
			body: "The weekly summary is ready.\nAll checks passed.",
			scope: "once",
		}),
	},
};
