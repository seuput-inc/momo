//! The Files panel's notebook operations. The pool supplies the owner and workspace, never the page.
use super::{
    KernelParams, MAX_CODE_BYTES, StartParams, execute, interrupt, kernels, poll, start_on_path,
    stop, uuid_like,
};
use crate::fs::{path, workspace};
use crate::server::Fault;
use serde_json::Value;

/// Reserve a kernel before the workspace lookup. A lost request or a refused workspace drops the
/// reservation. Closing a window or a tab also withdraws it under the same lock that admits a spawn.
pub(super) struct Pending(pub(super) String);

impl Drop for Pending {
    fn drop(&mut self) {
        if let Ok(mut table) = kernels() {
            table.starting.remove(&self.0);
        }
    }
}

enum Operation {
    Start {
        owner: String,
        path: String,
        pending: Pending,
    },
    Execute(KernelParams),
    Interrupt(KernelParams),
    Stop(KernelParams),
    Poll(KernelParams),
}

pub struct PageRequest(Operation);

/// A non-negative JavaScript safe integer, including a JSON number spelled with an exponent.
fn count(value: &Value) -> Option<u64> {
    let n = value.as_f64()?;
    (n.fract() == 0.0 && (0.0..=9_007_199_254_740_991.0).contains(&n)).then_some(n as u64)
}

impl PageRequest {
    /// Only fields of the selected operation are used. A page cannot supply a spawn PATH or an owner.
    pub fn parse(owner: String, mut op: Value) -> Option<Self> {
        if op["action"] == "start" {
            let path = op["path"].as_str()?;
            if path.is_empty() || path.encode_utf16().count() >= 4096 {
                return None;
            }
            let id = format!("nb-{}", uuid_like());
            kernels().ok()?.starting.insert(id.clone(), owner.clone());
            return Some(Self(Operation::Start {
                owner,
                path: path.into(),
                pending: Pending(id),
            }));
        }
        let id = op["id"].as_str()?;
        let digits = id.strip_prefix("nb-")?;
        if digits.len() != 24
            || !digits
                .bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
        {
            return None;
        }
        let mut params = KernelParams {
            owner,
            id: id.into(),
            run: None,
            code: None,
            after: None,
            wait_ms: None,
        };
        Some(Self(match op["action"].as_str()? {
            "execute" => {
                let Value::String(code) = op.get_mut("code")?.take() else {
                    return None;
                };
                if code.len() > MAX_CODE_BYTES {
                    return None;
                }
                params.code = Some(code);
                params.run = Some(count(&op["run"])?);
                Operation::Execute(params)
            }
            "interrupt" => Operation::Interrupt(params),
            "stop" => Operation::Stop(params),
            "poll" => {
                params.after = Some(count(&op["after"])?);
                params.wait_ms = Some(count(&op["waitMs"])?);
                Operation::Poll(params)
            }
            _ => return None,
        }))
    }

    pub async fn run(self, root: Option<String>) -> Result<Value, Fault> {
        match self.0 {
            Operation::Start {
                owner,
                path,
                pending,
            } => {
                let (root, path) = place(root, &path).ok_or_else(|| {
                    Fault::new("no_workspace", "The notebook is not in this tab's folder")
                })?;
                start_on_path(StartParams {
                    owner,
                    root,
                    path,
                    path_env: String::new(),
                    pending: Some(pending),
                })
                .await
            }
            Operation::Execute(params) => execute(&params),
            Operation::Interrupt(params) => interrupt(&params),
            Operation::Stop(params) => stop(&params),
            Operation::Poll(params) => poll(params).await,
        }
    }
}

/// Only an explicitly opened absolute path may be outside the workspace. In that case the
/// interpreter lookup stops beside the notebook. A missing tab never supplies a workspace.
fn place(root: Option<String>, name: &str) -> Option<(String, String)> {
    let root = root.filter(|root| !root.is_empty())?;
    if path::is_absolute(cfg!(windows), name) {
        let file = path::host_join(&[name]);
        let root = if workspace::within(&root, &file).is_ok() {
            root
        } else {
            path::dirname(cfg!(windows), &file)
        };
        return Some((root, file));
    }
    let file = workspace::within(&root, &name.replace('\\', "/")).ok()?;
    Some((root, file))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn page_operations_check_utf16_paths_utf8_code_and_safe_numbers() {
        let valid = |op| PageRequest::parse("21:shape".into(), op).is_some();
        let id = "nb-000000000000000000000001";
        assert!(valid(json!({"action":"start","path":"x".repeat(4095)})));
        assert!(!valid(json!({"action":"start","path":"😀".repeat(2048)})));
        assert!(valid(
            json!({"action":"poll","id":id,"after":0,"waitMs":9007199254740991u64})
        ));
        for n in [-1.0, 1.5, 9007199254740992.0] {
            assert!(!valid(
                json!({"action":"execute","id":id,"code":"x","run":n})
            ));
        }
        assert!(valid(
            json!({"action":"execute","id":id,"run":1,"code":"😀".repeat(MAX_CODE_BYTES / 4)})
        ));
        assert!(!valid(
            json!({"action":"execute","id":id,"run":1,"code":"😀".repeat(MAX_CODE_BYTES / 4 + 1)})
        ));
        assert!(valid(json!({"action":"stop","id":id})));
        assert!(valid(json!({"action":"interrupt","id":id})));
        assert!(!valid(
            json!({"action":"stop","id":"nb-00000000000000000000000A"})
        ));
    }

    #[test]
    fn only_an_absolute_path_may_put_the_environment_outside_the_tab() {
        let tmp = tempfile::tempdir().unwrap();
        let path = |name: &str| tmp.path().join(name).to_string_lossy().into_owned();
        let root = path("project");
        let inside = path("project/nb/a.ipynb");
        let outside = path("other/b.ipynb");
        for name in [r"nb\a.ipynb", "nb/a.ipynb", &inside] {
            let (actual_root, actual_path) = place(Some(root.clone()), name).unwrap();
            assert_eq!(actual_root, root);
            assert_eq!(
                std::path::Path::new(&actual_path),
                std::path::Path::new(&inside)
            );
        }
        assert!(place(Some(root.clone()), "../other/a.ipynb").is_none());
        assert!(place(None, "a.ipynb").is_none());
        assert!(place(None, &outside).is_none());
        let (actual_root, actual_path) = place(Some(root), &outside).unwrap();
        assert_eq!(std::path::Path::new(&actual_root), tmp.path().join("other"));
        assert_eq!(
            std::path::Path::new(&actual_path),
            std::path::Path::new(&outside)
        );
    }

    #[tokio::test]
    async fn a_release_while_starting_cannot_leave_a_kernel_or_cancel_a_later_start() {
        let tmp = tempfile::tempdir().unwrap();
        let python = tmp.path().join(if cfg!(windows) {
            ".venv/Scripts/python.exe"
        } else {
            ".venv/bin/python"
        });
        std::fs::create_dir_all(python.parent().unwrap()).unwrap();
        // Only discovery may run. Trying to start this file would fail with notebook_spawn.
        std::fs::write(python, []).unwrap();
        let owner = "21:race";
        let reserve = || {
            PageRequest::parse(owner.into(), json!({"action":"start","path":"a.ipynb"})).unwrap()
        };
        let count = || {
            kernels()
                .unwrap()
                .starting
                .values()
                .filter(|s| s.as_str() == owner)
                .count()
        };
        let first = reserve();
        assert_eq!(count(), 1);
        super::super::stop_owner(owner);
        assert_eq!(count(), 0);
        let later = reserve();
        let fault = first
            .run(Some(tmp.path().to_string_lossy().into_owned()))
            .await
            .unwrap_err();
        assert_eq!(fault.code, "notebook_not_found");
        assert_eq!(count(), 1);
        drop(later);
        assert_eq!(count(), 0);
    }
}
