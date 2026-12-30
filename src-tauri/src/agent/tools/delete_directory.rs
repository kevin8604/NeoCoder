use super::{DeleteFileIo, Tool, ToolContext, is_link_metadata, is_project_root_target};
use crate::fs_service::FileService;
use crate::sandbox::SandboxChecker;
use std::path::Path;

const MAX_PREFLIGHT_DEPTH: usize = 128;

#[derive(Default)]
struct DirectoryStats {
    file_count: usize,
    total_size: u64,
}

pub struct DeleteDirectory;

#[async_trait::async_trait]
impl Tool for DeleteDirectory {
    fn name(&self) -> &str {
        "delete_directory"
    }

    async fn execute(&self, args: serde_json::Value, ctx: &ToolContext) -> String {
        let Some(raw) = args["path"].as_str().filter(|path| !path.trim().is_empty()) else {
            return "Error: path is required and must not be blank".to_string();
        };
        let path = FileService::resolve(ctx.project_path.as_deref(), raw);
        let checked = match ctx
            .sandbox
            .check_path(&path, ctx.project_path.as_deref(), true)
        {
            Ok(checked) => checked,
            Err(error) => {
                return format!(
                    "Error deleting directory {}: Sandbox blocked: {}",
                    path.display(),
                    error
                );
            }
        };
        if is_project_root_target(&path, &checked, ctx.project_path.as_deref()) {
            return format!(
                "Error deleting directory {}: refusing to delete the project root",
                path.display()
            );
        }
        let info = match ctx.delete_file_io.symlink_metadata(&path) {
            Ok(info) => info,
            Err(error) => {
                return format!("Error deleting directory {}: {}", path.display(), error);
            }
        };
        if is_link_metadata(&info) {
            return format!(
                "Error deleting directory {}: target is a link, not a directory",
                path.display()
            );
        }
        if !info.is_dir() {
            return format!(
                "Error deleting directory {}: target is not a directory",
                path.display()
            );
        }

        let mut stats = DirectoryStats::default();
        if let Err(error) = preflight_directory(
            &path,
            ctx.project_path.as_deref(),
            &ctx.sandbox,
            ctx.delete_file_io.as_ref(),
            0,
            &mut stats,
        ) {
            return format!("Error deleting directory {}: {}", path.display(), error);
        }

        let size_str = if stats.total_size < 1024 {
            format!("{}B", stats.total_size)
        } else if stats.total_size < 1024 * 1024 {
            format!("{:.1}KB", stats.total_size as f64 / 1024.0)
        } else {
            format!("{:.1}MB", stats.total_size as f64 / (1024.0 * 1024.0))
        };

        match FileService::remove(&path, ctx.project_path.as_deref(), Some(&ctx.sandbox)) {
            Ok(()) => format!(
                "Deleted directory: {} ({} files, {} removed)",
                path.display(),
                stats.file_count,
                size_str
            ),
            Err(e) => format!("Error deleting directory {}: {}", path.display(), e),
        }
    }
}

/// Complete all checks and statistics before the caller performs any removal.
fn preflight_directory(
    dir: &Path,
    project_path: Option<&str>,
    sandbox: &SandboxChecker,
    io: &dyn DeleteFileIo,
    depth: usize,
    stats: &mut DirectoryStats,
) -> Result<(), String> {
    if depth > MAX_PREFLIGHT_DEPTH {
        return Err(format!(
            "directory nesting exceeds the maximum preflight depth of {MAX_PREFLIGHT_DEPTH}"
        ));
    }
    let entries = io
        .read_dir(dir)
        .map_err(|error| format!("Failed to read directory {}: {}", dir.display(), error))?;
    for entry in entries {
        let entry = entry
            .map_err(|error| format!("Failed to read entry in {}: {}", dir.display(), error))?;
        let path = entry.path();
        sandbox
            .check_path(&path, project_path, true)
            .map_err(|error| format!("Sandbox blocked: {}", error))?;
        let metadata = io.symlink_metadata(&path).map_err(|error| {
            format!("Failed to read metadata for {}: {}", path.display(), error)
        })?;
        if is_link_metadata(&metadata) {
            stats.file_count = stats.file_count.saturating_add(1);
            stats.total_size = stats.total_size.saturating_add(metadata.len());
        } else if metadata.is_dir() {
            preflight_directory(
                &path,
                project_path,
                sandbox,
                io,
                depth.saturating_add(1),
                stats,
            )?;
        } else {
            stats.file_count = stats.file_count.saturating_add(1);
            stats.total_size = stats.total_size.saturating_add(metadata.len());
        }
    }
    Ok(())
}
