use momo_package_probe::layout::Layout;
use std::{path::Path, process::Command};

#[test]
fn package_layout_matches_typescript() {
    let output = Command::new("bun")
        .arg("tests/fixtures.ts")
        .output()
        .expect("Bun is required for TypeScript comparisons");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rows = String::from_utf8(output.stdout).unwrap();
    assert_eq!(rows.lines().count(), 144);
    for row in rows.lines() {
        let fields: Vec<_> = row.split('\0').collect();
        let [app, resources, executable] = fields.as_slice() else {
            panic!("unexpected layout fixture");
        };
        let layout = Layout::resolve(Path::new(app));
        assert_eq!(layout.resources.as_os_str(), *resources, "{app}");
        assert_eq!(layout.executable.as_os_str(), *executable, "{app}");
    }
}
