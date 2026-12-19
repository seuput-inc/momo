import { describe, expect, it } from "vitest";
import { fileToolEffects, shellEffects } from "../../resources/gui-bridge/modes/checkout-effects";

describe("shared checkout changes", () => {
	it("keeps the git directory and path arguments around a heredoc with quotes and parentheses", () => {
		const command = `git -c color.ui=false -C ui commit -m "$(cat <<'END'
It's ready ) or (almost)
git reset --hard
END
)" -- screen.ts`;
		expect(shellEffects(command, "/repo").git).toEqual([
			{ cwd: "/repo/ui", sub: "commit", args: ["-m", "$()", "--", "screen.ts"] },
		]);
	});

	it("distinguishes edits, overwrites and removals across wrappers and directory changes", () => {
		const command = `cd ui && env MODE=test sh -c 'echo x >> a; echo y > b; mv -t saved c d; rm e'`;
		expect(shellEffects(command, "/repo")).toEqual({
			git: [],
			writes: ["/repo/ui/b"],
			edits: ["/repo/ui/a"],
			replaces: ["/repo/ui/saved/c", "/repo/ui/saved/d"],
			deletes: ["/repo/ui/c", "/repo/ui/d", "/repo/ui/e"],
		});
	});

	it("tracks folder rewrites and removals even when a command names no individual file", () => {
		const command = 'bunx biome check --write ui; find build -name "*.js" -exec rm {} \\;';
		const effects = shellEffects(command, "/repo", path => path === "/repo/ui");
		expect(effects.replaces).toEqual(["/repo/ui/**"]);
		expect(effects.deletes).toEqual(["/repo/build/**/*.js"]);
	});

	it("tracks an inline write when the text being written mentions a git command", () => {
		const effects = shellEffects(`python3 -c 'open("readme.md", "w").write("git push")'`, "/repo");
		expect(effects.git).toEqual([]);
		expect(effects.replaces).toEqual(["/repo/readme.md"]);
	});

	it("records both sides of a file tool rename", () => {
		expect(fileToolEffects("edit", { path: "a", edits: [{ rename: "b" }] })).toEqual([
			{ path: "a", kind: "delete" },
			{ path: "b", kind: "replace" },
		]);
	});
});
