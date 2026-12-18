/// Writes an executable script without opening its inode for writing in this process: another
/// test forking at the same time cannot inherit a writable descriptor and make Linux `execve`
/// fail with `ETXTBSY`.
pub fn write_script(dir: &std::path::Path, name: &str, script: &str) {
    use std::os::unix::fs::PermissionsExt;
    let pending = dir.join(format!("{name}.tmp"));
    let status = std::process::Command::new("/bin/sh")
        .args(["-c", r#"printf '%s' "$1" > "$0""#])
        .arg(&pending)
        .arg(script)
        .status()
        .unwrap();
    assert!(status.success());
    let file = std::fs::File::open(&pending).unwrap();
    file.set_permissions(std::fs::Permissions::from_mode(0o700))
        .unwrap();
    file.sync_all().unwrap();
    drop(file);
    std::fs::rename(pending, dir.join(name)).unwrap();
}
