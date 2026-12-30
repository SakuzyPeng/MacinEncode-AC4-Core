//! 例程共用的输出写入。所有文件都成功新建后才写数据，已存在的文件不会被覆盖；
//! 创建或写入失败时，清理本次新建的文件。

use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;

/// 新建并写入 `files` 中的每个文件。出错时删除本次新建的文件，返回错误说明。
pub fn write_new_files(files: &[(PathBuf, &[u8])]) -> Result<(), String> {
    let mut created = Vec::with_capacity(files.len());
    let result = (|| -> Result<(), String> {
        for (path, bytes) in files {
            let file = File::create_new(path).map_err(|e| format!("{}: {e}", path.display()))?;
            created.push((path, file, *bytes));
        }
        for (path, file, bytes) in &mut created {
            file.write_all(bytes)
                .map_err(|e| format!("{}: {e}", path.display()))?;
        }
        Ok(())
    })();
    if let Err(mut message) = result {
        for (path, file, _) in created.into_iter().rev() {
            drop(file);
            if let Err(e) = fs::remove_file(path) {
                message.push_str(&format!("\ncould not remove {}: {e}", path.display()));
            }
        }
        return Err(message);
    }
    Ok(())
}
