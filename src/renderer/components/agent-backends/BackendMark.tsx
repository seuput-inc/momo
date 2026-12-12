/**
 * Visual mark for an agent backend — reuses vendored monochrome `ProviderMark` symbols
 * and omp's own symbol (`OmpMark`) so every tier matches the active light/dark theme tokens.
 */

import { Plug, Terminal } from "lucide-react";
import { type BackendId, backendMeta } from "../../../shared/agent-backends";
import { cx } from "../../lib/format";
import { defaultMarkSize, ProviderMark } from "../settings/providers/ProviderMark";
import { OmpMark } from "./OmpMark";

export interface BackendMarkProps {
	backend: BackendId;
	className?: string;
}

export function BackendMark({ backend, className }: BackendMarkProps) {
	const meta = backendMeta(backend);
	// omp is its own product with its own symbol: never Momo's mark, never a generic chip glyph.
	if (backend.kind === "omp") return <OmpMark className={className} />;
	if (meta.providerMarkId) {
		return <ProviderMark className={className} provider={{ id: meta.providerMarkId, name: meta.displayName }} />;
	}
	const defaultSize = defaultMarkSize(className);
	const Icon = backend.kind === "provider_cli" ? Terminal : Plug;
	return (
		<span
			aria-hidden
			className={cx("flex shrink-0 items-center justify-center text-(--sc-text-muted)", defaultSize, className)}
			data-backend-mark={meta.canonicalName}
		>
			<Icon className="size-(--sc-icon-sm)" />
		</span>
	);
}
