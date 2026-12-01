/**
 * The short SHA-256 of a file that crossed between paired computers (a result artifact fetched from a worker's
 * computer): the first 12 hex digits, the whole hash in its tooltip and copy button, so the person can compare it
 * with what the other computer shows. The hash is the core's (`agentctl/service/paired_artifacts.rs`); this only
 * shows it.
 */
import { useT } from "../../lib/i18n";
import { Badge, CopyButton } from "../common";

export function ArtifactHashBadge({ sha256 }: { sha256: string }) {
	const t = useT();
	const label = t("remote.artifact.sha", { sha: sha256 });
	return (
		<span className="inline-flex min-w-0 shrink-0 items-center gap-0.5" data-artifact-sha={sha256}>
			<Badge className="font-mono" size="xs" title={label} variant="muted">
				{sha256.slice(0, 12)}
			</Badge>
			<CopyButton label={label} text={sha256} />
		</span>
	);
}
