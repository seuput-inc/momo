/** Prefs key; built-in ECC pack (`resources/momo-builtin/ecc`) loads unless stored `false`. */
export const ECC_PREF = "ecc";

export function eccEnabled(value: unknown): boolean {
	return value !== false;
}
