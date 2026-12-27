/** Memory › Maintenance. `en` and `ko` carry exactly the same keys (locales.test.ts). */
export const ko: Record<string, string> = {
	"memory.maint.care": "이번 주 스스로 정리함: {what}",
	"memory.maint.care.retired": "오래된 페이지 {count}개 숨김",
	"memory.maint.care.flagged": "검토할 페이지 {count}개 표시",
	"memory.maint.care.backfilled": "지난 대화의 결론 {count}개 채움",
	"memory.maint.care.undo": "되돌리기",
	"memory.maint.care.undone": "페이지 {count}개를 되돌렸어요",
	"memory.maint.lint": "페이지 점검",
	"memory.maint.lint.run": "점검 실행",
	"memory.maint.lint.none": "고칠 것이 없어요.",
	"memory.maint.sweep": "보존 정리",
	"memory.maint.sweep.preview": "미리보기",
	"memory.maint.sweep.run": "정리 실행",
	"memory.maint.sweep.would":
		"내보내기 {evicted}개, 압축 {compacted}개, 병합 {merged}개, 만료 {expired}개, 관찰 정리 {observations}개 예정이에요(검사 {evaluated}개).",
	"memory.maint.sweep.done":
		"내보냄 {evicted}개, 압축 {compacted}개, 병합 {merged}개, 만료 {expired}개, 관찰 {observations}개를 정리했어요.",
	"memory.maint.sweep.title": "정리를 실행할까요?",
	"memory.maint.sweep.confirm":
		"미리보기로 본 내용을 이 프로젝트에 적용해요. 지워진 페이지는 페이지 탭에서 복원할 수 없어요.",
	"memory.maint.sweep.ran": "정리를 마쳤어요",
	"memory.maint.purge": "모든 메모리 삭제",
	"memory.maint.purge.info": "이 컴퓨터의 모든 페이지, 핸드오프, 세션, 관찰을 모든 프로젝트에 걸쳐 지워요.",
	"memory.maint.purge.title": "모든 메모리를 삭제할까요?",
	"memory.maint.purge.message":
		"이 컴퓨터의 모든 페이지, 핸드오프, 기록된 세션과 관찰을 모든 프로젝트에 걸쳐 지워요. 되돌릴 수 없어요.",
	"memory.maint.purge.word": "삭제",
	"memory.maint.purge.type": "확인하려면 “{word}”를 입력하세요",
	"memory.maint.purged": "모든 메모리를 삭제했어요",
	"memory.lint.kind.broken_link": "깨진 링크",
	"memory.lint.kind.contradiction": "모순",
	"memory.lint.kind.duplicate": "중복",
	"memory.lint.kind.feedback_flagged": "신고됨",
	"memory.lint.kind.pinned_expiring": "고정 만료 임박",
	"memory.lint.kind.rule_suggestion": "규칙 후보",
	"memory.lint.kind.stale": "오래됨",
};
