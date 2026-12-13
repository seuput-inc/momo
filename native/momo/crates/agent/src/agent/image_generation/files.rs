//! Resolve paths before any billable work. Publish a new file without clobbering
//! an existing one, even if another request chose the same name while we waited.
use super::{Arguments, RegisteredAccount, resolve_confined_path};
use image::{ImageFormat, ImageReader, Limits};
use std::{
    fs,
    io::{Cursor, Read, Write},
    path::{Path, PathBuf},
};

pub(super) struct Files {
    pub references: Vec<(&'static str, Vec<u8>)>,
    output: Option<PathBuf>,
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

fn reader(bytes: &[u8]) -> Result<ImageReader<Cursor<&[u8]>>, String> {
    const INVALID: &str = "Expected a PNG, JPEG or WebP image.";
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| INVALID)?;
    if !matches!(
        reader.format(),
        Some(ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP)
    ) {
        return Err(INVALID.into());
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    Ok(reader)
}

pub(super) fn prepare(cwd: &Path, args: &Arguments) -> Result<Files, String> {
    let output = args
        .output_path
        .as_deref()
        .map(|name| confined(cwd, Path::new(name)))
        .transpose()?;
    if let Some(path) = &output {
        format(path)?;
        if !matches!(path.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound) {
            return Err("Choose a new output path. This file already exists.".into());
        }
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
        cwd: &Path,
        bytes: Vec<u8>,
        account: &RegisteredAccount,
        model: &str,
        provider: &str,
    ) -> Result<String, String> {
        let invalid = "The image service returned an unreadable image.";
        let input = reader(&bytes)?;
        let source = input.format().ok_or(invalid)?;
        let image = input.decode().map_err(|_| invalid)?;
        let write = "Could not save the image. Check the folder and choose a new file name.";
        let parent = self.output.as_deref().and_then(Path::parent).unwrap_or(cwd);
        let parent = confined(cwd, parent)?;
        fs::create_dir_all(&parent).map_err(|_| write)?;
        let parent = confined(cwd, &parent)?;
        let target = self
            .output
            .as_deref()
            .map(format)
            .transpose()?
            .unwrap_or(source);
        let mut temp = tempfile::Builder::new()
            .prefix("image-")
            .suffix(&format!(".{}", target.extensions_str()[0]))
            .tempfile_in(&parent)
            .map_err(|_| write)?;
        if source == target {
            temp.write_all(&bytes).map_err(|_| write)?;
        } else {
            image
                .write_to(temp.as_file_mut(), target)
                .map_err(|_| write)?;
        }
        let size = temp.as_file().metadata().map_err(|_| write)?.len();
        let path = if let Some(output) = self.output {
            let output = parent.join(output.file_name().ok_or(write)?);
            temp.persist_noclobber(&output).map_err(|_| write)?;
            output
        } else {
            temp.keep().map_err(|_| write)?.1
        };
        Ok(serde_json::json!({
            "path": path, "bytes": size, "width": image.width(), "height": image.height(),
            "model": model, "accountId": account.id, "backend":account.backend,
            "provider":provider, "mimeType":target.to_mime_type(),
        })
        .to_string())
    }
}
