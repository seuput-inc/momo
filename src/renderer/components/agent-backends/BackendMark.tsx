/**
 * Visual mark for an agent backend — reuses vendored monochrome `ProviderMark` symbols
 * and omp's own symbol (`OmpMark`) so every tier matches the active light/dark theme tokens.
 */

import { Plug, Terminal } from "lucide-react";
import { ipcBackendDisplayName, ipcBackendProviderMarkId } from "../../../shared/account-channels";
import type { IpcAgentBackendId } from "../../../shared/ipc-types";
import { cx } from "../../lib/format";
import { ProviderMark } from "../settings/providers/ProviderMark";
import { defaultMarkSize } from "./mark-size";
import { OmpMark } from "./OmpMark";

export interface BackendMarkProps {
	backend: IpcAgentBackendId;
	subProvider?: string | null;
	className?: string;
}

export function BackendMark({ backend, subProvider, className }: BackendMarkProps) {
	const markId = backend.kind === "omp" ? subProvider : ipcBackendProviderMarkId(backend);
	if (markId) {
		return (
			<ProviderMark
				className={className}
				provider={{ id: markId, name: subProvider || ipcBackendDisplayName(backend) }}
			/>
		);
	}
	if (backend.kind === "omp") return <OmpMark className={className} />;
	const defaultSize = defaultMarkSize(className);
	const Icon = backend.kind === "provider_cli" ? Terminal : Plug;
	return (
		<span
			aria-hidden
			className={cx("flex shrink-0 items-center justify-center text-(--sc-text-muted)", defaultSize, className)}
			data-backend-mark={backend.kind === "provider_cli" ? backend.provider : "openai_compatible"}
		>
			<Icon className="size-(--sc-icon-sm)" />
		</span>
	);
}
