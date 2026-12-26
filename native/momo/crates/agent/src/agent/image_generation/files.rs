//! Resolve paths before any billable work. Publish a new file without clobbering
//! an existing one, even if another request chose the same name while we waited.
use super::{Arguments, RegisteredAccount, resolve_confined_path};
use crate::agent::attachments::image_reader as reader;
use crate::agent::media_output::Output;
use image::ImageFormat;
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

pub(super) struct Files {
    pub references: Vec<(&'static str, Vec<u8>)>,
    output: Output,
}

fn confined(cwd: &Path, raw: &Path) -> Result<PathBuf, String> {
    resolve_confined_path(cwd, raw, false)
        .map_err(|_| "Choose an image path inside this working folder.".into())
}

fn format(path: &Path) -> Result<ImageFormat, String> {
    match ImageFormat::from_path(path) {
        Ok(f @ (ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP)) => Ok(f),
        _ => Err("Choose a .png, .jpg or .webp output path.".into()),
    }
}

pub(super) fn prepare(cwd: &Path, args: &Arguments) -> Result<Files, String> {
    let output = Output::prepare(cwd, args.output_path.as_deref())?;
    if let Some(path) = &output.path {
        format(path)?;
    }
    let mut references = Vec::new();
    let mut remaining = 24 * 1024 * 1024;
    for name in &args.reference_images {
        let path = confined(cwd, Path::new(name))?;
        let invalid = "Choose a readable reference image in this working folder.";
        if !path.is_file() {
            return Err(invalid.into());
        }
        let mut bytes = Vec::new();
        fs::File::open(path)
            .map_err(|_| invalid)?
            .take(remaining + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| invalid)?;
        remaining = remaining
            .checked_sub(bytes.len() as u64)
            .ok_or("Reference images must total at most 24 MiB.")?;
        let input = reader(&bytes)?;
        let mime = input.format().ok_or(invalid)?.to_mime_type();
        input.decode().map_err(|_| invalid)?;
        references.push((mime, bytes));
    }
    Ok(Files { references, output })
}

impl Files {
    pub(super) fn save(
        self,
        bytes: Vec<u8>,
        account: &RegisteredAccount,
        model: &str,
        provider: &str,
    ) -> Result<String, String> {
        let invalid = "The image service returned an unreadable image.";
        let input = reader(&bytes)?;
        let source = input.format().ok_or(invalid)?;
        let image = input.decode().map_err(|_| invalid)?;
        let target = self
            .output
            .path
            .as_deref()
            .map(format)
            .transpose()?
            .unwrap_or(source);
        let (path, size) = self
            .output
            .save("image", target.extensions_str()[0], |file| {
                if source == target {
                    file.write_all(&bytes)
                } else {
                    image.write_to(file, target).map_err(std::io::Error::other)
                }
            })?;
        Ok(serde_json::json!({
            "path": path, "bytes": size, "width": image.width(), "height": image.height(),
            "model": model, "accountId": account.id, "backend":account.backend,
            "provider":provider, "mimeType":target.to_mime_type(),
        })
        .to_string())
    }
}
