import { Shuffle } from "lucide-react";
import type { ReactNode } from "react";
import { AVATAR_COLORS, AVATAR_KEYS, AVATAR_SHAPES, type BotAppearance } from "../../../shared/bot-avatar";
import { faceDrawing, faceTraits, REST_FACE_POSE } from "../../lib/bot-face";
import { useT } from "../../lib/i18n";
import { useBotsStore } from "../../stores/bots";
import { ChoiceCards, IconButton } from "../common";
import { BotAvatar } from "./BotAvatar";
import { chooseAppearance } from "./bot-appearance";

// Use the same contours as the live preview, without a motion rig per option.
const silhouettes = AVATAR_SHAPES.map(value => ({
	value,
	path: faceDrawing(faceTraits("", value), REST_FACE_POSE).body,
}));

export function BotAppearancePicker({
	value,
	seed,
	children,
	onChange,
	disabled,
}: {
	value: Partial<BotAppearance>;
	seed: string;
	children: ReactNode;
	onChange: (patch: Partial<BotAppearance>) => void;
	disabled?: boolean;
}) {
	const t = useT();
	const bots = useBotsStore(s => s.state.bots);
	const shape = value.avatarShape ?? "orb";
	const color = value.avatarColor;
	return (
		<div
			className="@container/appearance flex w-full min-w-0 flex-col gap-1 [--hit-gap-x:0px] [--hit-gap-y:4px]"
			data-bot-appearance
		>
			<div className="mb-1 grid grid-cols-[56px_minmax(0,1fr)_auto] items-center gap-3 pr-1.5">
				<BotAvatar bot={{ name: seed, avatarShape: value.avatarShape, avatarColor: color }} size={56} />
				{children}
				<IconButton
					data-avatar-shuffle
					disabled={disabled}
					icon={<Shuffle />}
					label={t("bots.avatar.shuffle")}
					onClick={() => onChange(chooseAppearance(bots, { avatarColor: color, avatarShape: shape }))}
					size="lg"
				/>
			</div>
			<ChoiceCards
				swatch
				aria-label={t("bots.avatar.shape")}
				className="grid-cols-6 gap-1"
				disabled={disabled}
				onChange={avatarShape => onChange({ avatarShape })}
				optionAttr="data-avatar-shape"
				options={silhouettes.map(({ value, path }) => ({
					value,
					title: t(`bots.avatar.shape.${value}`),
					icon: (
						<span
							aria-hidden
							className="flex size-full items-center justify-center rounded-(--sc-radius-md) border border-(--sc-line) bg-(--sc-surface-input) text-(--sc-text-muted) group-hover/choice:border-(--sc-line-strong) group-aria-checked/choice:border-(--sc-accent) group-aria-checked/choice:bg-(--sc-accent-soft) group-aria-checked/choice:text-(--sc-accent-on-soft)"
						>
							<svg className="size-6" viewBox="-16 -16 32 32" fill="currentColor">
								<path d={path} />
							</svg>
						</span>
					),
				}))}
				value={shape}
			/>
			<ChoiceCards
				swatch
				aria-label={t("bots.avatar.color")}
				// Eight 20 px colours need 176 px; the side panel at its narrowest has less, so they take two rows there.
				className="grid-cols-8 @max-[176px]/appearance:grid-cols-4"
				disabled={disabled}
				onChange={avatarColor => onChange({ avatarColor })}
				optionAttr="data-avatar-color"
				options={AVATAR_KEYS.map(value => ({
					value,
					title: t(`bots.avatar.color.${value}`),
					icon: (
						<span
							aria-hidden
							className="size-5 rounded-full outline-offset-2 group-aria-checked/choice:outline-2 group-aria-checked/choice:outline-(--sc-text)"
							style={{
								backgroundColor: AVATAR_COLORS[value],
								backgroundImage:
									"radial-gradient(at 36% 27%, rgb(255 255 255 / 18%), transparent 42%, rgb(5 6 15 / 22%))",
							}}
						/>
					),
				}))}
				value={color ?? null}
			/>
		</div>
	);
}
