/**
 * A2UI (docs/design/a2ui.md): the `momo_ui` tool. The main agent sends A2UI v1.0 messages; they are checked here
 * (a2ui-core.ts) and drawn by the renderer from the tool call itself. A surface with an event button waits for the
 * person through stock's blocking form channel (`ctx.ui.formDialog` with the marker form of a2ui-contracts.ts), so the
 * question's attention, first-answer rule, paired relay and phone are the ask form's.
 *
 * Registered by index.ts's factory on the main bind only, before stock builds the session (as the waste guards'
 * `wait`): a tool added later moves in omp's tool order and rebuilds the prompt, and a turn stock's restore continues
 * runs no `before_agent_start`, so an activation there left a relaunched turn without the tool and with another prompt.
 * Subagents never get it: nobody looks at their transcript.
 */
import type { ExtensionAPI, ExtensionContext } from "@oh-my-pi/pi-coding-agent";
import { guard } from "../health";
import { validateJsonSchemaValue } from "../omp/pi-ai";
import {
	A2UI_ANSWER_FIELD,
	A2UI_LEGACY_TOOL,
	A2UI_TOOL,
	type A2uiError,
	type A2uiToolDetails,
	a2uiMarkerForm,
} from "./a2ui-contracts";
import {
	a2uiAnswer,
	a2uiErrorText,
	a2uiPriorCalls,
	a2uiToolDescription,
	a2uiUnanswerable,
	checkA2uiCall,
} from "./a2ui-core";
import { requestImageSnapshots, resolveImageSnapshots } from "./a2ui-images";
import { emit, record } from "./shared";

function result(text: string, details: A2uiToolDetails, isError = false) {
	return { content: [{ type: "text" as const, text }], details, ...(isError ? { isError: true } : {}) };
}

function refused(errors: A2uiError[]) {
	return result(a2uiErrorText(errors), { errors }, true);
}

export function registerA2ui(pi: ExtensionAPI): void {
	const z = pi.pi.z;
	pi.registerTool({
		name: A2UI_TOOL,
		// Stock carries deny and prompt policies over from the old key without advertising a second tool.
		legacyName: A2UI_LEGACY_TOOL,
		label: A2UI_TOOL,
		description: a2uiToolDescription(),
		parameters: z.object({
			messages: z.array(z.record(z.string(), z.unknown())).describe("v1.0 messages in order"),
		}),
		loadMode: "essential",
		approval: "read",
		async execute(
			toolCallId: string,
			params: { messages?: unknown },
			signal: AbortSignal | undefined,
			_onUpdate: unknown,
			ctx: ExtensionContext,
		) {
			if (ctx.agent.kind !== "main") throw new Error("Only the main agent shows surfaces to the person.");
			const check = checkA2uiCall(
				params.messages,
				a2uiPriorCalls(ctx.sessionManager.getBranch(), toolCallId),
				validateJsonSchemaValue,
			);
			if (check.errors.length > 0) return refused(check.errors);
			if (check.interactive) {
				const unanswerable = a2uiUnanswerable(
					pi.getActiveTools(),
					ctx.hasUI && typeof ctx.ui.formDialog === "function",
				);
				if (unanswerable) return refused([unanswerable]);
			}
			const saved = await requestImageSnapshots(params.messages, signal, event =>
				emit({
					...event,
					session: ctx.sessionManager.getSessionFile(),
					sessionId: ctx.sessionManager.getSessionId(),
				}),
			);
			if (saved && "errors" in saved) return refused(saved.errors);
			if (!check.interactive) {
				return result(`Shown to the person: ${check.touched.join(", ") || "nothing left"}. It needs no answer.`, {
					shown: check.touched,
					...saved,
				});
			}
			const answer = await ctx.ui.formDialog(a2uiMarkerForm(toolCallId), { signal });
			if (signal?.aborted) throw new Error("Stopped before the person answered.");
			if (!answer) return result("The person dismissed the surface without acting.", { dismissed: true, ...saved });
			const { text, details } = a2uiAnswer(answer.data[A2UI_ANSWER_FIELD]);
			return result(text, { ...details, ...saved });
		},
	});
}

export const methods = guard("a2ui", {
	"momo_ui.images": async params => resolveImageSnapshots(record(params)),
});
