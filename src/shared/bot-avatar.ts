// One palette for the picker and the host's registry (including headless creates).
import palette from "../../native/momo/crates/agentctl/src/agentctl/journal/bots/bot-avatar.json";

export type AvatarShape = "orb" | "squircle" | "capsule" | "pebble" | "cat" | "cloud";
export type AvatarColor = keyof typeof palette.colors;
export interface BotAppearance {
	avatarColor: AvatarColor;
	avatarShape: AvatarShape;
}

export const AVATAR_SHAPES = palette.shapes as readonly AvatarShape[];
export const AVATAR_COLORS = palette.colors;
export const AVATAR_KEYS = Object.keys(AVATAR_COLORS) as AvatarColor[];
export const LEGACY_COLORS = palette.legacyColors as readonly AvatarColor[];
