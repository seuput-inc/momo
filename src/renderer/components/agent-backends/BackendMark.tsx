/**
 * Visual mark for an agent backend — reuses vendored monochrome `ProviderMark` symbols
 * and Momo's `BrandMark` so every tier matches the active light/dark theme tokens.
 */

import { Plug, Terminal } from "lucide-react";
import { type BackendId, backendMeta } from "../../../shared/agent-backends";
import { cx } from "../../lib/format";
import { BrandMark } from "../common";
import { ProviderMark } from "../settings/providers/ProviderMark";

export interface BackendMarkProps {
	backend: BackendId;
	className?: string;
}

export function BackendMark({ backend, className }: BackendMarkProps) {
	const meta = backendMeta(backend);
	if (backend.kind === "omp") {
		return (
			<span
				aria-hidden
				className={cx("flex size-5 shrink-0 items-center justify-center text-(--sc-text-secondary)", className)}
				data-backend-mark="omp"
			>
				<BrandMark size={16} />
			</span>
		);
	}
	if (meta.providerMarkId) {
		return <ProviderMark className={className} provider={{ id: meta.providerMarkId, name: meta.displayName }} />;
	}
	const Icon = backend.kind === "provider_cli" ? Terminal : Plug;
	return (
		<span
			aria-hidden
			className={cx("flex size-5 shrink-0 items-center justify-center text-(--sc-text-muted)", className)}
			data-backend-mark={meta.canonicalName}
		>
			<Icon className="size-(--sc-icon-sm)" />
		</span>
	);
}
