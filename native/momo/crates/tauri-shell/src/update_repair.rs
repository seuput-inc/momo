use shell_core::startup;
use std::path::Path;

pub(super) fn layout(dir: &Path, env: startup::LayoutEnv) -> Result<startup::Layout, String> {
    startup::layout(dir, &dir.join("resources"), env, |p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn broken_install_names_the_unreadable_resource_even_with_a_checkout_override() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let files = [
            "Momo.exe",
            "resources/momo-bin/momo-core.exe",
            "resources/momo-bin/momo.exe",
            "resources/app/out/renderer/index.html",
            "resources/app/out/preload/tauri.js",
        ];
        for name in files {
            let file = dir.join(name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "ok").unwrap();
        }
        let inspect = || {
            layout(
                dir,
                startup::LayoutEnv {
                    app_dir: Some(dir.join("checkout")),
                    ..Default::default()
                },
            )
        };
        assert!(inspect().unwrap().packaged);
        for name in files[1..].iter().rev() {
            let file = dir.join(name);
            fs::remove_file(&file).unwrap();
            assert!(inspect().unwrap_err().contains(name));
            fs::write(&file, "").unwrap();
            assert!(inspect().unwrap_err().contains(name));
            fs::write(file, "ok").unwrap();
        }
    }
}
