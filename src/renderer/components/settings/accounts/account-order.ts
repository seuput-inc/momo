import { compareProviderNames } from "../providers/provider-marks";

interface AccountName {
	name: string;
	id: string;
}

/** Case and leading zeros may distinguish IDs even when the collator considers them equivalent. */
export function compareAccountIds(a: string, b: string) {
	return compareProviderNames(a, b) || (a < b ? -1 : a > b ? 1 : 0);
}

/** Match the provider list's English, case-insensitive natural order in every language. */
export function compareAccounts(a: AccountName, b: AccountName) {
	return compareProviderNames(a.name, b.name) || compareAccountIds(a.id, b.id);
}
