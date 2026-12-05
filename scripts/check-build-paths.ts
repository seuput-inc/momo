// Run in a clean checkout after building. Git collapses ignored directories the same way the cleanup preview does.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";

const ignored = execFileSync(
	"git",
	["ls-files", "-z", "--others", "--ignored", "--exclude-standard", "--directory", "--no-empty-directory"],
	{ encoding: "utf8" },
)
	.split("\0")
	.filter(Boolean);
const unexpected = ignored.filter(file => !/^(?:\.cache|out|node_modules)\/$/.test(file) && !file.endsWith("/target/"));
assert.deepEqual(unexpected, [], "Ignored paths outside regenerable build directories");
