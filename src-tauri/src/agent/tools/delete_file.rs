use super::{Tool, ToolContext, is_link_metadata, is_project_root_target};
use crate::fs_service::FileService;

pub struct DeleteFile;

#[async_trait::async_trait]
impl Tool for DeleteFile {
    fn name(&self) -> &str {
        "delete_file"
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
                    "Error deleting file {}: Sandbox blocked: {}",
                    path.display(),
                    error
                );
            }
        };
        if is_project_root_target(&path, &checked, ctx.project_path.as_deref()) {
            return format!(
                "Error deleting file {}: refusing to delete the project root",
                path.display()
            );
        }

        let info = match ctx.delete_file_io.symlink_metadata(&path) {
            Ok(info) => info,
            Err(error) => {
                return format!("Error deleting file {}: {}", path.display(), error);
            }
        };
        if info.is_dir() {
            return format!(
                "Error deleting file {}: target is a directory; use delete_directory instead",
                path.display()
            );
        }
        if is_link_metadata(&info) {
            return format!(
                "Error deleting file {}: target is a link, not a regular file",
                path.display()
            );
        }
        let size = info.len();
        let line_count = ctx
            .delete_file_io
            .read_to_string(&path)
            .ok()
            .map(|content| content.lines().count())
            .unwrap_or(0);

        let size_str = if size < 1024 {
            format!("{}B", size)
        } else if size < 1024 * 1024 {
            format!("{:.1}KB", size as f64 / 1024.0)
        } else {
            format!("{:.1}MB", size as f64 / (1024.0 * 1024.0))
        };

        match FileService::remove_file(&path, ctx.project_path.as_deref(), Some(&ctx.sandbox)) {
            Ok(()) => format!(
                "Deleted file: {} ({}, {} lines)",
                path.display(),
                size_str,
                line_count
            ),
            Err(e) => format!("Error deleting file {}: {}", path.display(), e),
        }
    }
}
