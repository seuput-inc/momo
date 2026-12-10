//! Read the COFF machine and RT_VERSION from the bounded head of the private NSIS copy.
use serde::Serialize;

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Facts {
    machine: Option<String>,
    product_name: Option<String>,
    product_version: Option<String>,
    fixed_version: Option<String>,
}

fn word(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}
fn dword(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

pub(super) fn facts(bytes: &[u8]) -> Facts {
    let mut facts = Facts::default();
    if let Some(info) = version_resource(bytes, &mut facts) {
        version_blocks(info, 0, "", &mut facts);
    }
    facts
}

fn version_resource<'a>(bytes: &'a [u8], facts: &mut Facts) -> Option<&'a [u8]> {
    if bytes.get(..2)? != b"MZ" {
        return None;
    }
    let pe = bytes
        .get(dword(bytes, 0x3c)? as usize..)?
        .strip_prefix(b"PE\0\0")?;
    facts.machine = Some(match word(pe, 0)? {
        0x14c => "i386".into(),
        0x8664 => "x64".into(),
        0xaa64 => "arm64".into(),
        other => format!("0x{other:x}"),
    });
    let count = usize::from(word(pe, 2)?);
    if count > 96 {
        return None;
    }
    let size = usize::from(word(pe, 16)?);
    let optional = pe.get(20..20 + size)?;
    let dirs = match word(optional, 0)? {
        0x10b => 96,
        0x20b => 112,
        _ => return None,
    };
    if dword(optional, dirs - 4)? < 3 {
        return None;
    }
    let sections = pe.get(20 + size..)?;
    let at_rva = |rva: u32| {
        for section in sections.as_chunks::<40>().0.iter().take(count) {
            let address = dword(section, 12)?;
            let raw_size = dword(section, 16)?;
            if let Some(delta) = rva.checked_sub(address)
                && delta < raw_size
            {
                let at = dword(section, 20)? as usize + delta as usize;
                let end = (at + (raw_size - delta) as usize).min(bytes.len());
                return bytes.get(at..end);
            }
        }
        None
    };
    let root_rva = dword(optional, dirs + 16)?;
    if root_rva == 0 {
        return None;
    }
    let root = at_rva(root_rva)?;
    // Type (RT_VERSION = 16), name, language. Directory offsets are relative to the resource root.
    let entry = |dir: &[u8], id: Option<u32>| {
        let count = usize::from(word(dir, 12)?) + usize::from(word(dir, 14)?);
        let row = dir
            .get(16..)?
            .as_chunks::<8>()
            .0
            .iter()
            .take(count.min(256))
            .find(|row| id.is_none() || id == dword(*row, 0))?;
        dword(row, 4)
    };
    let subdir = |offset: u32| root.get(offset.checked_sub(1 << 31)? as usize..);
    let names = subdir(entry(root, Some(16))?)?;
    let languages = subdir(entry(names, None)?)?;
    let leaf = root.get(entry(languages, None)? as usize..)?;
    at_rva(dword(leaf, 0)?)?.get(..dword(leaf, 4)? as usize)
}

// VS_VERSIONINFO blocks use byte lengths, UTF-16 keys and four-byte alignment within the resource.
fn wide(b: &[u8]) -> Option<(String, usize)> {
    let mut units = Vec::new();
    for &c in b.as_chunks::<2>().0 {
        let unit = u16::from_le_bytes(c);
        if unit == 0 {
            return Some((String::from_utf16_lossy(&units), (units.len() + 1) * 2));
        }
        units.push(unit);
    }
    None
}

fn version_blocks(mut blocks: &[u8], depth: usize, parent: &str, facts: &mut Facts) -> Option<()> {
    for _ in 0..64 {
        let size = usize::from(word(blocks, 0)?);
        let block = blocks.get(..size)?;
        let len = usize::from(word(block, 2)?);
        let ty = word(block, 4)?;
        let (key, used) = wide(block.get(6..)?)?;
        let value = block
            .get((6 + used).next_multiple_of(4)..)
            .unwrap_or_default();
        let skip = if key == "VS_VERSION_INFO" && len >= 52 && value.len() >= 52 {
            if dword(value, 0)? == 0xfeef04bd {
                let ms = dword(value, 16)?;
                let ls = dword(value, 20)?;
                let mut version = format!("{}.{}.{}", ms >> 16, ms & 0xffff, ls >> 16);
                if ls & 0xffff != 0 {
                    version.push_str(&format!(".{}", ls & 0xffff));
                }
                facts.fixed_version = Some(version);
            }
            len
        } else if ty == 1 && !matches!(parent, "" | "VS_VERSION_INFO" | "StringFileInfo") {
            match key.as_str() {
                "ProductName" => facts.product_name = wide(value).map(|v| v.0),
                "ProductVersion" => facts.product_version = wide(value).map(|v| v.0),
                _ => {}
            }
            value.len()
        } else if ty == 0 {
            len
        } else {
            0
        };
        if depth < 3
            && let Some(children) = value.get(skip.next_multiple_of(4)..)
        {
            version_blocks(children, depth + 1, &key, facts);
        }
        blocks = blocks.get(size.next_multiple_of(4)..)?;
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Captured from local-build-core.test.ts's minimal PE32 NSIS version-resource builder.
    const PE: &[u8] = include_bytes!("pe32.fixture");

    #[test]
    fn reads_coff_and_the_string_and_fixed_product_versions() {
        let mut bytes = PE.to_owned();
        for (code, machine) in [
            (0x14cu16, "i386"),
            (0x8664, "x64"),
            (0xaa64, "arm64"),
            (0x1c0, "0x1c0"),
        ] {
            bytes[0x84..0x86].copy_from_slice(&code.to_le_bytes());
            let value = facts(&bytes);
            assert_eq!(value.machine.as_deref(), Some(machine));
            assert_eq!(value.product_name.as_deref(), Some("Momo"));
            assert_eq!(value.product_version.as_deref(), Some("0.3.0-beta.1"));
            assert_eq!(value.fixed_version.as_deref(), Some("0.3.0"));
        }
    }

    #[test]
    fn malformed_or_cut_headers_cannot_supply_product_strings() {
        let mut bytes = PE.to_owned();
        bytes[0x400 + 88..0x400 + 90].fill(0xff); // version block extends beyond its resource
        for bad in [
            b"not a setup".as_slice(),
            bytes.as_slice(),
            &PE[..0x90],
            &PE[..0x420],
            &[],
        ] {
            let value = facts(bad);
            assert!(value.product_name.is_none() && value.product_version.is_none());
        }
    }
}
