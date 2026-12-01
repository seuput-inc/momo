/**
 * A changed submodule in the Changes panel (core `git/submodule.rs`; Orca's `submodule-expansion.ts`, MIT): its row
 * says whether the pointer moved (the commit the parent records against the one checked out) apart from files changed
 * inside it, and a file of its expansion is selected by a key no real path can spell.
 */
import type { RpcGitSubmoduleMark } from "../../../../shared/rpc-types";
import { useT } from "../../../lib/i18n";
import { Badge } from "../../common";

/** Every selection key of a submodule's own file starts with NUL, which no path git prints holds. */
const KEY_MARK = "\0submodule\0";

export interface SubmoduleFile {
	/** The submodule's path in the parent, `/`-separated. */
	submodule: string;
	/** The file's path inside the submodule. */
	path: string;
	/** Changed by the pointer move (`from..to`), else uncommitted inside the submodule. */
	pointer: boolean;
}

export function submoduleKey(file: SubmoduleFile): string {
	return `${KEY_MARK}${file.submodule}\0${file.pointer ? "pointer" : "worktree"}\0${file.path}`;
}

export function parseSubmoduleKey(key: string): SubmoduleFile | null {
	if (!key.startsWith(KEY_MARK)) return null;
	const [submodule, origin, path] = key.slice(KEY_MARK.length).split("\0");
	if (!submodule || !path || (origin !== "pointer" && origin !== "worktree")) return null;
	return { submodule, path, pointer: origin === "pointer" };
}

/** What the person reads for a selection: the file's path as the parent spells it. */
export function selectionLabel(key: string): string {
	const file = parseSubmoduleKey(key);
	return file ? `${file.submodule}/${file.path}` : key;
}

export const shortSha = (sha: string | null) => (sha ? sha.slice(0, 7) : "∅");

export function pointerMoved(mark: RpcGitSubmoduleMark): boolean {
	return mark.from !== mark.to;
}

/** The row's marks: the pointer's move, dirty files inside it, or that it is not checked out. */
export function SubmoduleBadges({ mark }: { mark: RpcGitSubmoduleMark }) {
	const t = useT();
	return (
		<span className="flex shrink-0 items-center gap-1" data-submodule-mark>
			{pointerMoved(mark) && (
				<Badge
					data-submodule-pointer
					size="xs"
					title={t("scm.submodule.pointerTitle", { from: mark.from ?? "∅", to: mark.to ?? "∅" })}
					variant="info"
				>
					<span className="font-mono">{`${shortSha(mark.from)}→${shortSha(mark.to)}`}</span>
				</Badge>
			)}
			{(mark.modified || mark.untracked) && (
				<Badge data-submodule-dirty size="xs" variant="warning">
					{t(mark.modified ? "scm.submodule.modified" : "scm.submodule.untracked")}
				</Badge>
			)}
			{!mark.initialized && (
				<Badge data-submodule-uninitialized size="xs" variant="muted">
					{t("scm.submodule.uninitialized")}
				</Badge>
			)}
		</span>
	);
}
