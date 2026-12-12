import { writeFileSync } from "node:fs";
import { serializeAgentMarkdown } from "../src/shared/agent-definition";
import { AGENT_TEMPLATES, templateDraft } from "../src/shared/agent-templates";

// The host only installs bundled definitions, never Markdown supplied as a template by a page.
export const nativeAgentTemplates = AGENT_TEMPLATES.map(template => ({
	name: template.name,
	content: serializeAgentMarkdown(templateDraft(template)),
}));
if (import.meta.main) {
	writeFileSync(
		new URL("../src/shared/native-agent-templates.json", import.meta.url),
		`${JSON.stringify(nativeAgentTemplates, null, "\t")}\n`,
	);
}
