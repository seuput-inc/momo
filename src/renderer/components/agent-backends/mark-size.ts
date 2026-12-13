/**
 * Default 20 px slot unless the caller already supplies a Tailwind sizing utility (`size-*`, `w-*`, `h-*`).
 * Without this, `size-5` stays in the class list and beats `size-4` / `size-(--sc-icon-md)` in Tailwind's cascade.
 */
const HAS_SIZE_UTILITY = /(?:^|\s)(?:size|w|h)-/;

export function defaultMarkSize(className?: string): "size-5" | undefined {
	return className && HAS_SIZE_UTILITY.test(className) ? undefined : "size-5";
}
