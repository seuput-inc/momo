use crate::routines::captured;
use crate::routines::text::*;

#[test]
fn clips_as_the_typescript_did() {
    let rows = captured("clip");
    assert_eq!(rows.len(), 150);
    for row in rows {
        let text = row[0].as_str().unwrap();
        let max = row[1].as_u64().unwrap() as usize;
        assert_eq!(clip(text, max), row[2].as_str().unwrap(), "{text:?} {max}");
    }
}

#[test]
fn describes_commits_as_the_typescript_did() {
    let rows = captured("describeCommits");
    assert_eq!(rows.len(), 11);
    for row in rows {
        let lines: Vec<String> = row[2]
            .as_array()
            .unwrap()
            .iter()
            .map(|line| line.as_str().unwrap().to_owned())
            .collect();
        assert_eq!(
            describe_commits(row[0].as_str().unwrap(), row[1].as_f64().unwrap(), &lines),
            row[3].as_str().unwrap()
        );
    }
}
