//! WSL registration data shared by the Windows reader in `crate::sys` and the setup handlers in momo-core.
use serde::Serialize;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Distribution {
    pub id: String,
    pub name: String,
    pub version: u32,
    pub is_default: bool,
}

#[cfg(any(windows, test, feature = "test-support"))]
impl Distribution {
    pub fn registered(
        mut id: String,
        name: String,
        version: u32,
        default: Option<&str>,
    ) -> std::io::Result<Self> {
        if !guid(&id)
            || name.trim().is_empty()
            || name.chars().any(char::is_control)
            || !matches!(version, 1 | 2)
        {
            return Err(std::io::Error::other("Invalid WSL registration"));
        }
        id.make_ascii_lowercase();
        Ok(Self {
            is_default: default.is_some_and(|d| d.eq_ignore_ascii_case(&id)),
            id,
            name,
            version,
        })
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Inventory {
    pub app_version: Option<String>,
    pub distributions: Vec<Distribution>,
}

pub fn guid(id: &str) -> bool {
    id.len() == 38
        && id.bytes().enumerate().all(|(i, byte)| match i {
            0 => byte == b'{',
            37 => byte == b'}',
            9 | 14 | 19 | 24 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

fn number(part: &str) -> Option<u32> {
    if part.is_empty()
        || !part.bytes().all(|b| b.is_ascii_digit())
        || (part.len() > 1 && part.starts_with('0'))
    {
        return None;
    }
    part.parse().ok()
}

pub fn triplet(version: &str) -> Option<[u32; 3]> {
    let mut p = version.split('.');
    let core = [number(p.next()?)?, number(p.next()?)?, number(p.next()?)?];
    p.next().is_none().then_some(core)
}

#[cfg(any(windows, test, feature = "test-support"))]
pub fn package_version(s: &str) -> Option<[u32; 4]> {
    let (core, revision) = if s.bytes().filter(|b| *b == b'.').count() == 3 {
        let (core, rev) = s.rsplit_once('.')?;
        (core, number(rev)?)
    } else {
        (s, 0)
    };
    let [a, b, c] = triplet(core)?;
    Some([a, b, c, revision])
}
