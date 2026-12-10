/**
 * The provider CLIs' install line in an account's sign-in (`AddAccountModal`) and the download bar it shares with
 * Settings › Updates & about › CLI tools (`../CliToolsSection.tsx`, where every computer's CLIs are listed).
 */
import { useEffect } from "react";
import { CLI_TOOL_LABELS, type CliToolKind, type CliToolStatus } from "../../../../shared/cli-tools";
import { formatBytes } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { useCliToolsStore } from "../../../stores/cli-tools";
import { ProgressBar } from "../../common";

/** The download's bytes so far, as a bar under the row while they arrive. */
export function DownloadProgress({ tool }: { tool: CliToolStatus }) {
	const t = useT();
	if (!(tool.phase === "installing" || tool.phase === "updating") || tool.received === null) return null;
	const total = tool.total ?? 0;
	const text =
		total > 0
			? t("cliTools.progress", { received: formatBytes(tool.received), total: formatBytes(total) })
			: formatBytes(tool.received);
	return (
		<ProgressBar
			ariaLabel={t("cliTools.progressLabel", { name: CLI_TOOL_LABELS[tool.cli] })}
			className="mt-1"
			tone="progress"
			{...(total > 0 ? { value: tool.received / total } : {})}
			valueText={text}
		/>
	);
}

/** The inline line a CLI sign-in shows while its CLI installs (`AddAccountModal`): nothing once it is in place. */
export function CliInstallInline({ cli }: { cli: CliToolKind }) {
	const t = useT();
	const tool = useCliToolsStore(store => store.state?.tools.find(entry => entry.cli === cli));
	useEffect(() => {
		void useCliToolsStore.getState().load();
	}, []);
	if (!tool || !(tool.phase === "installing" || tool.phase === "updating")) return null;
	const name = CLI_TOOL_LABELS[cli];
	return (
		<div
			className="flex flex-col gap-1 text-sc-sm text-(--sc-text-secondary)"
			data-testid={`cli-install-inline-${cli}`}
		>
			<span>
				{t(tool.phase === "installing" ? "cliTools.inline.installing" : "cliTools.inline.updating", { name })}
			</span>
			<DownloadProgress tool={tool} />
		</div>
	);
}
