//! 根据输出扩展名选择封装，使用目录时同时写同步帧和 MP4。
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use macinencode_ac4_core::write_sync_frame;

#[path = "write_files.rs"]
mod files;

pub(crate) enum Output {
    Both(PathBuf),
    Sync(PathBuf),
    Mp4(PathBuf),
}

impl Output {
    pub fn file(path: PathBuf) -> Result<Self, String> {
        let format = path
            .extension()
            .and_then(OsStr::to_str)
            .unwrap_or_default()
            .to_ascii_lowercase();
        if path
            .try_exists()
            .map_err(|e| format!("{}: {e}", path.display()))?
        {
            return Err(format!("{} already exists", path.display()));
        }
        match format.as_str() {
            "ac4" => Ok(Self::Sync(path)),
            "mp4" | "m4a" => Ok(Self::Mp4(path)),
            _ => Err("output must end in .ac4, .mp4 or .m4a".into()),
        }
    }

    pub fn parse(args: &mut impl Iterator<Item = OsString>, usage: &str) -> Result<Self, String> {
        let arg = args.next().ok_or(usage)?;
        if arg == "-o" || arg == "--output" {
            Self::file(args.next().ok_or(usage)?.into())
        } else {
            Ok(Self::Both(arg.into()))
        }
    }

    pub fn write(
        &self,
        stem: &OsStr,
        raw: &[Vec<u8>],
        mp4: impl FnOnce() -> macinencode_ac4_core::Result<Vec<u8>>,
    ) -> Result<String, String> {
        let mut outputs = Vec::new();
        let mut sync = Vec::new();
        let container;
        if !matches!(self, Self::Mp4(_)) {
            for frame in raw {
                sync.extend(write_sync_frame(frame).map_err(|e| e.to_string())?);
            }
            let path = match self {
                Self::Both(dir) => with_suffix(dir, stem, ".ac4"),
                Self::Sync(file) => file.clone(),
                Self::Mp4(_) => unreachable!(),
            };
            outputs.push((path, sync.as_slice()));
        }
        if !matches!(self, Self::Sync(_)) {
            container = mp4().map_err(|e| e.to_string())?;
            let path = match self {
                Self::Both(dir) => with_suffix(dir, stem, ".mp4"),
                Self::Mp4(file) => file.clone(),
                Self::Sync(_) => unreachable!(),
            };
            outputs.push((path, container.as_slice()));
        }
        files::write_new_files(&outputs)?;
        Ok(outputs
            .iter()
            .map(|(path, data)| format!("{} ({} bytes)", path.display(), data.len()))
            .collect::<Vec<_>>()
            .join(", "))
    }
}

pub(crate) fn with_suffix(out_dir: &Path, stem: &OsStr, suffix: &str) -> PathBuf {
    let mut name = stem.to_os_string();
    name.push(suffix);
    out_dir.join(name)
}
