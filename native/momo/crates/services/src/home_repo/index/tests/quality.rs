//! Fixed, single-answer queries for comparing search revisions. Each pair
//! shares its Korean topic but refers to different software. The last column
//! alternates misspellings and unfinished words.

use std::collections::HashSet;

use super::Corpus;

#[test]
fn benchmark_extended_search_quality() {
    let groups = ["mixed", "alias", "symbol", "typo/prefix"];
    let examples = [
        (
            "lessons/wal.md",
            "---\naliases: [writer lock]\ntags: [sqlite]\n---\n# SQLite 잠금\nretryLockedWrite waits for the checkpoint.",
            [
                "SQLite잠금",
                "writer lock",
                "retry_locked_write",
                "checkpont",
            ],
        ),
        (
            "decisions/lease.md",
            "---\naliases: [분산 락]\n---\n# Redis 잠금\nExtendLease renews a distributed mutex.",
            ["Redis 잠금", "분산 락", "extend-lease", "distribu"],
        ),
        (
            "playbooks/snapshot.md",
            "---\naliases: [volume restore]\n---\n# Docker 볼륨 복구\nUse restore_volume to unpack the archive.",
            ["Docker복구", "volume restore", "restoreVolume", "archvie"],
        ),
        (
            "playbooks/branch.md",
            "---\naliases: [브랜치 되살리기]\n---\n# Git 복구\nfind-lost-commit searches the reflog.",
            ["Git 복구하기", "브랜치 되살리기", "FindLostCommit", "reflo"],
        ),
        (
            "lessons/transport.md",
            "---\naliases: [exponential backoff]\n---\n# HTTP 재시도\nHTTPRetryPolicy handles a gateway timeout.",
            [
                "HTTP재시도",
                "exponential backoff",
                "http_retry_policy",
                "gatway",
            ],
        ),
        (
            "lessons/queue.md",
            "---\naliases: [메시지 재전송]\n---\n# Kafka 재시도\nredeliverBatch checks the consumer offset.",
            ["Kafka 재시도", "메시지 재전송", "redeliver-batch", "consum"],
        ),
        (
            "decisions/dependencies.md",
            "---\naliases: [dependency resolution]\n---\n# Cargo 버전 충돌\nresolve_crate_version reads the manifest.",
            [
                "Cargo충돌",
                "dependency resolution",
                "resolveCrateVersion",
                "manfiest",
            ],
        ),
        (
            "lessons/order.md",
            "---\naliases: [선택자 우선순위]\n---\n# CSS 충돌\nSelectorWeight measures specificity.",
            [
                "CSS 충돌에서",
                "선택자 우선순위",
                "selector_weight",
                "specifi",
            ],
        ),
        (
            "playbooks/images.md",
            "---\naliases: [layer pruning]\n---\n# Podman 이미지 정리\nprune-layers removes dangling layers.",
            ["Podman정리", "layer pruning", "PruneLayers", "danglng"],
        ),
        (
            "playbooks/blobs.md",
            "---\naliases: [버킷 비우기]\n---\n# S3 정리\nexpireObjects enforces lifecycle rules.",
            ["S3 정리", "버킷 비우기", "expire_objects", "lifecy"],
        ),
        (
            "decisions/hooks.md",
            "---\naliases: [state reconciliation]\n---\n# React 상태 동기화\nuseExternalStore prevents tearing during rendering.",
            [
                "React동기화",
                "state reconciliation",
                "use-external-store",
                "rendring",
            ],
        ),
        (
            "lessons/time.md",
            "---\naliases: [시계 보정]\n---\n# NTP 동기화\nApplyClockOffset corrects oscillator drift.",
            ["NTP 동기화는", "시계 보정", "apply_clock_offset", "oscill"],
        ),
    ];
    let mut corpus = Corpus::new();
    for (path, text, _) in examples {
        corpus.write(path, text);
    }
    // Partial matches in headings, aliases and bodies compete with the
    // answer. Background pages share neither the topic nor the vocabulary.
    for (path, text) in [
        ("editor.md", "# Writer preferences\n편집 잠금과 입력 모드"),
        ("thread.md", "# Thread lock\n잠금 대기열과 분산 처리"),
        ("rescue.md", "# Restore session\n복구 지점과 브랜치 목록"),
        ("volume.md", "# Volume sizing\nDocker 디스크 할당량"),
        ("network.md", "# Backoff schedule\n메시지 재시도 간격"),
        ("jobs.md", "# Exponential growth\n재전송 큐의 크기"),
        ("layout.md", "# Screen resolution\nCSS 우선순위 설정"),
        ("build.md", "# Dependency graph\n빌드 순서 충돌"),
        ("cache.md", "# Cache pruning\n로컬 버킷 정리"),
        ("map.md", "# Layer order\n지도 레이어 정리"),
        ("history.md", "# State history\n시계 표시와 지역 설정"),
        ("files.md", "# File reconciliation\n파일 동기화 보정"),
        ("meals.md", "# 장보기\n빵과 우유"),
        ("travel.md", "# Trip itinerary\nRailway platforms"),
        ("fonts.md", "# 서체\n글자 폭과 행간"),
    ] {
        corpus.write(path, text);
    }
    corpus.reconcile();

    let mut queries = HashSet::new();
    let mut total = 0;
    let mut reciprocal_sum = 0.0;
    for (column, group) in groups.iter().enumerate() {
        let mut hits = 0;
        let mut sum = 0.0;
        for (expected, _, cases) in examples {
            let query = cases[column];
            assert!(queries.insert(query), "repeated query {query:?}");
            let response = corpus.search(query);
            let paths = response["hits"]
                .as_array()
                .unwrap()
                .iter()
                .map(|hit| hit["path"].as_str().unwrap())
                .collect::<Vec<_>>();
            assert!(paths.len() <= 5);
            let rank = paths.iter().position(|&path| path == expected);
            if let Some(index) = rank {
                hits += 1;
                sum += 1.0 / (index + 1) as f64;
            }
            if rank != Some(0) {
                eprintln!("{group} {query:?} expected {expected}, got {paths:?}");
            }
        }
        let n = examples.len();
        eprintln!("{group} Recall@5 {hits}/{n}, MRR@5 {:.4}", sum / n as f64);
        total += hits;
        reciprocal_sum += sum;
    }
    let n = queries.len();
    assert_eq!(n, 48);
    eprintln!(
        "Overall Recall@5 {total}/{n}, MRR@5 {:.4}",
        reciprocal_sum / n as f64
    );
    assert_eq!(total, n, "every query must recall its answer");
    assert_eq!(
        reciprocal_sum, n as f64,
        "each expected document should lead"
    );
}
