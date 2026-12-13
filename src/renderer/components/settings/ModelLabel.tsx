/**
 * A model drawn the way every model list draws it: its provider's mark, the compact name (`compactModelLabels`) and,
 * only where two models would read alike, the muted suffix. The caller sets the tooltip (full name, `provider/id`).
 */

import { cx } from "../../lib/format";
import { useModelStore } from "../../stores/model";
import { ProviderMark } from "./providers/ProviderMark";
import { type CompactModelLabel, chatModelLabel } from "./providers/provider-marks";

/** Live work and replies share a catalog lookup, falling back to the recorded id. */
export function ChatModelLabel({ provider, id }: { provider: string; id: string }) {
	const name = useModelStore(
		state =>
			state.availableModels.find(model => model.id === id && (provider === "" || model.provider === provider))?.name,
	);
	const label = chatModelLabel(provider, name?.trim() || id);
	return <ModelLabel provider={label.provider} label={label} title={label.title} />;
}

export function ModelLabel({
	provider,
	label,
	title,
	className,
}: {
	/** The provider id; empty draws no mark. */
	provider: string;
	label: CompactModelLabel;
	title?: string;
	className?: string;
}) {
	return (
		<span className={cx("flex min-w-0 items-center gap-1.5", className)} title={title}>
			{provider !== "" && <ProviderMark className="size-4" provider={{ id: provider, name: provider }} />}
			<span className="flex min-w-0 items-baseline gap-1.5">
				<span className="min-w-0 truncate" data-model-name>
					{label.name}
				</span>
				{label.suffix !== undefined && (
					<span className="shrink-0 text-sc-xs text-(--sc-text-muted) tabular-nums" data-model-suffix>
						{label.suffix}
					</span>
				)}
			</span>
		</span>
	);
}
