use std::collections::BTreeMap;

pub(crate) const BUILD_LIMITS: [&str; 3] = [
    "CARGO_BUILD_JOBS",
    "CMAKE_BUILD_PARALLEL_LEVEL",
    "RUST_TEST_THREADS",
];

/// The account and login shell have already supplied their environment. Only fill missing limits.
pub(crate) fn limit_build_jobs(env: &mut BTreeMap<String, String>) {
    let budget = std::cell::LazyCell::new(|| momo_checks::heavy::worker_budget().to_string());
    for key in BUILD_LIMITS {
        if !env
            .keys()
            .any(|k| k == key || cfg!(windows) && k.eq_ignore_ascii_case(key))
        {
            env.insert(key.into(), budget.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_build_limits_win_and_missing_ones_share_the_host_budget() {
        let mut env = BTreeMap::new();
        limit_build_jobs(&mut env);
        assert!(
            BUILD_LIMITS
                .iter()
                .all(|key| env[*key] == env[BUILD_LIMITS[0]])
        );
        assert!((1..=4).contains(&env[BUILD_LIMITS[0]].parse::<usize>().unwrap()));
        env.insert(BUILD_LIMITS[0].into(), "9".into());
        limit_build_jobs(&mut env);
        assert_eq!(env[BUILD_LIMITS[0]], "9");
    }
}
