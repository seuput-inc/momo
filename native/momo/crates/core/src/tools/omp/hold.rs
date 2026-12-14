use serde::Serialize;
/// `OmpUpdateHold`: a newer omp Momo does not install on its own.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Hold {
    pub version: String,
    /// `verifying`, `failed`, `untested` (newer than the tested omp, same major) or `untested-major` (a major above it).
    pub reason: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
}
