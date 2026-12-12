import { HostError } from "../client";
import type { HostClient } from "./host";
import { frameSource } from "./native-image";

export type PreviewInspection =
	| { run: "eval"; code: string }
	| { run: "text"; text: string }
	| { run: "focus" }
	| { run: "frame" };

/** Only for the Node test inspector. Preview pages belong to the shell and never enter main's webContents list. */
export async function inspectPreview(client: HostClient, owner: number, action: PreviewInspection) {
	// Use the same active desktop page lookup as Save PDF. Only the lookup runs here.
	const { page: wcId } = await client.call<{ page: number }>("previewTabs.pageTarget", { owner, purpose: "savePdf" });
	switch (action.run) {
		case "eval": {
			const answer = await client.call<{ result: unknown }>("wc.op", {
				wcId,
				op: "executeJavaScript",
				args: { code: action.code, userGesture: true },
			});
			return answer.result;
		}
		case "text":
			return client.call("wc.cdp.send", { wcId, method: "Input.insertText", params: { text: action.text } });
		case "focus":
			return client.call("wc.op", { wcId, op: "focus", args: {} });
		case "frame":
			try {
				return (await frameSource(client, wcId).read({ format: "png" })).data.toString("base64");
			} catch (error) {
				// set_painting(false) drops the held frame. A missing page or a broken connection must still fail.
				if (error instanceof HostError && error.code === "empty") return null;
				throw error;
			}
	}
}
