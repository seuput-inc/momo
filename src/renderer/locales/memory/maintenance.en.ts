/** Memory › Maintenance. `en` and `ko` carry exactly the same keys (locales.test.ts). */
export const en: Record<string, string> = {
	"memory.maint.care": "Tidied by itself this week: {what}",
	"memory.maint.care.retired": "{count} out-of-date pages hidden",
	"memory.maint.care.flagged": "{count} pages marked for review",
	"memory.maint.care.backfilled": "{count} conclusions filled in from older conversations",
	"memory.maint.care.undo": "Undo",
	"memory.maint.care.undone": "{count} pages put back",
	"memory.maint.lint": "Check pages",
	"memory.maint.lint.run": "Run check",
	"memory.maint.lint.none": "Nothing to fix.",
	"memory.maint.sweep": "Retention sweep",
	"memory.maint.sweep.preview": "Preview",
	"memory.maint.sweep.run": "Run sweep",
	"memory.maint.sweep.would":
		"Would evict {evicted}, compact {compacted}, merge {merged}, expire {expired}; prune {observations} observations ({evaluated} checked).",
	"memory.maint.sweep.done":
		"Evicted {evicted}, compacted {compacted}, merged {merged}, expired {expired}; pruned {observations} observations.",
	"memory.maint.sweep.title": "Run the sweep?",
	"memory.maint.sweep.confirm":
		"This applies what the preview showed to this project. Deleted pages can't be restored from Pages.",
	"memory.maint.sweep.ran": "Sweep done",
	"memory.maint.purge": "Delete all memory",
	"memory.maint.purge.info": "Erases every page, handoff, session and observation on this computer, for all projects.",
	"memory.maint.purge.title": "Delete all memory?",
	"memory.maint.purge.message":
		"This erases every page, handoff, recorded session and observation on this computer, for all projects. It can't be undone.",
	"memory.maint.purge.word": "delete",
	"memory.maint.purge.type": "Type “{word}” to confirm",
	"memory.maint.purged": "All memory deleted",
	"memory.lint.kind.broken_link": "Broken link",
	"memory.lint.kind.contradiction": "Contradiction",
	"memory.lint.kind.duplicate": "Duplicate",
	"memory.lint.kind.feedback_flagged": "Flagged",
	"memory.lint.kind.pinned_expiring": "Pin expiring",
	"memory.lint.kind.rule_suggestion": "Could be a rule",
	"memory.lint.kind.stale": "Stale",
};
