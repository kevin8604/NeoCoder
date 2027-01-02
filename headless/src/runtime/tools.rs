use super::*;
use std::{
    io::{Read, Write},
    path::Component,
    process::{Command, Stdio},
};

pub(super) fn definitions(write: bool) -> Vec<Value> {
    let mut tools = vec![];
    let mut add = |name: &str, desc: &str, keys: &[&str]| {
        let mut props = json!({});
        for k in keys {
            props[*k] = json!({"type":"string"});
        }
        tools.push(json!({"type":"function","function":{"name":name,"description":desc,"parameters":{"type":"object","properties":props,"required":keys,"additionalProperties":false}}}));
    };
    add(
        "list_files",
        "List one directory relative to workspace. Use . for root.",
        &["path"],
    );
    add(
        "read_file",
        "Read one UTF-8 file (up to 128 KiB).",
        &["path"],
    );
    add(
        "search",
        "Find literal text in workspace files.",
        &["query"],
    );
    if write {
        add(
            "edit_file",
            "Replace a single unique nonempty old_text in an existing UTF-8 file.",
            &["path", "old_text", "new_text"],
        );
        add(
            "create_file",
            "Create a new UTF-8 file in an existing directory. Never overwrites.",
            &["path", "content"],
        );
    }
    tools
}
fn blocked(name: &str) -> bool {
    let s = name.to_ascii_lowercase();
    s.starts_with(".env")
        || s.starts_with(".git")
        || s.starts_with(".neocoder")
        || s.contains(':')
        || s.contains('\\')
        || s.ends_with(['.', ' '])
        || matches!(
            s.as_str(),
            "node_modules"
                | "target"
                | ".ssh"
                | ".aws"
                | ".npmrc"
                | ".netrc"
                | "id_rsa"
                | "id_ed25519"
                | "credentials"
                | "credentials.json"
                | "secrets.json"
        )
        || [".pem", ".key", ".pfx", ".p12"]
            .iter()
            .any(|ext| s.ends_with(ext))
}
fn link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    meta.is_symlink()
}
fn resolve(root: &Path, path: &str, new: bool) -> Result<PathBuf, String> {
    let mut current = root.to_owned();
    let mut parts = Path::new(path).components().peekable();
    while let Some(c) = parts.next() {
        if c == Component::CurDir {
            continue;
        }
        let Component::Normal(part) = c else {
            return Err("Expected workspace-relative path".into());
        };
        if blocked(&part.to_string_lossy()) {
            return Err("Restricted path".into());
        }
        current.push(part);
        match current.symlink_metadata() {
            Ok(m) if !link(&m) && (m.is_file() || m.is_dir()) => {}
            Err(e) if new && parts.peek().is_none() && e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(current);
            }
            _ => return Err("Missing or restricted path".into()),
        }
        current = current.canonicalize().map_err(|_| "Cannot resolve path")?;
        if !current.starts_with(root)
            || current
                .strip_prefix(root)
                .unwrap()
                .iter()
                .any(|n| blocked(&n.to_string_lossy()))
        {
            return Err("Restricted path".into());
        }
    }
    Ok(current)
}
const LIMIT: usize = 128 * 1024;
fn read(path: &Path) -> Result<String, String> {
    if !path.is_file() {
        return Err("Expected a regular file".into());
    }
    let mut text = String::new();
    fs::File::open(path)
        .map_err(|_| "Cannot open file")?
        .take(LIMIT as u64 + 1)
        .read_to_string(&mut text)
        .map_err(|_| "Expected UTF-8")?;
    if text.len() > LIMIT || text.contains('\0') {
        return Err("File too large or binary".into());
    }
    Ok(text)
}
fn entries(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut files = fs::read_dir(dir)
        .map_err(|_| "Cannot read directory")?
        .take(1024)
        .flatten()
        .filter(|e| {
            !blocked(&e.file_name().to_string_lossy())
                && e.path()
                    .symlink_metadata()
                    .is_ok_and(|m| !link(&m) && (m.is_dir() || m.is_file()))
        })
        .map(|e| e.path())
        .collect::<Vec<_>>();
    files.sort();
    Ok(files)
}

fn search(root: &Path, query: &str) -> Result<String, String> {
    if query.is_empty() {
        return Err("Empty query".into());
    }
    let mut result = String::new();
    let mut stack = vec![root.to_owned()];
    for _ in 0..1500 {
        let Some(path) = stack.pop() else {
            return Ok(result);
        };
        if path.is_dir() {
            if let Ok(files) = entries(&path) {
                stack.extend(
                    files
                        .into_iter()
                        .rev()
                        .take(4096usize.saturating_sub(stack.len())),
                )
            }
        } else if let Ok(text) = read(&path) {
            for (i, line) in text.lines().enumerate().filter(|(_, l)| l.contains(query)) {
                result.push_str(&format!(
                    "{}:{}: {}\n",
                    path.strip_prefix(root).unwrap().display(),
                    i + 1,
                    line.chars().take(300).collect::<String>()
                ));
                if result.len() > 32000 {
                    return Ok(result + "[truncated]");
                }
            }
        }
    }
    Ok(result + "[search limit reached]")
}

pub(super) fn run(root: &Path, write: bool, name: &str, args: &Value) -> Result<String, String> {
    let arg = |key: &str| {
        args[key]
            .as_str()
            .ok_or_else(|| format!("Missing string argument {key}"))
    };
    if name == "search" {
        return search(root, arg("query")?);
    }
    let path = resolve(root, arg("path")?, name == "create_file")?;
    match name {
        "list_files" => Ok(entries(&path)?
            .iter()
            .map(|p| {
                format!(
                    "{}{}",
                    p.strip_prefix(root).unwrap().display(),
                    if p.is_dir() { "/" } else { "" }
                )
            })
            .collect::<Vec<_>>()
            .join("\n")),
        "read_file" => read(&path),
        "create_file" | "edit_file" if write => {
            let change = prepare(root, name, args)?;
            change.apply(root, false)?;
            Ok("Saved".into())
        }
        _ => Err("Tool not permitted".into()),
    }
}

// The base is a user option, never a model-selected shell command.
pub fn diff(root: &Path, base: &str) -> Result<String, String> {
    if base.is_empty()
        || base.starts_with('-')
        || base.len() > 256
        || !base
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_./-~^".contains(&b))
    {
        return Err("Invalid base revision".into());
    }
    let mut child = Command::new("git")
        .current_dir(root)
        .args([
            "--no-pager",
            "-c",
            "core.fsmonitor=false",
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            base,
            "--",
            ".",
        ])
        .args(
            [
                ".env*",
                ".neocoder*",
                "*.key",
                "*.pem",
                "*.pfx",
                "*.p12",
                ".npmrc",
                ".netrc",
                "credentials*",
                "secrets.json",
                "id_rsa",
                "id_ed25519",
                ".aws/**",
                ".ssh/**",
            ]
            .iter()
            .map(|p| format!(":(exclude,icase){p}")),
        )
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| "Cannot start git")?;
    let mut data = Vec::new();
    let read = child
        .stdout
        .take()
        .unwrap()
        .take(LIMIT as u64 + 1)
        .read_to_end(&mut data);
    if read.is_err() || data.len() > LIMIT {
        let _ = child.kill();
        let _ = child.wait();
        return Err("Cannot read diff or exceeds 128 KiB".into());
    }
    if !child.wait().is_ok_and(|s| s.success()) {
        return Err("Cannot diff against base revision".into());
    }
    if data.is_empty() {
        return Err("No tracked changes against base".into());
    }
    Ok(String::from_utf8_lossy(&data).into_owned())
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Change {
    pub path: String,
    pub before: Option<String>,
    pub after: String,
}
pub(super) fn prepare(root: &Path, name: &str, args: &Value) -> Result<Change, String> {
    let arg = |key: &str| {
        args[key]
            .as_str()
            .ok_or_else(|| format!("Missing string argument {key}"))
    };
    let new = name == "create_file";
    let path = resolve(root, arg("path")?, new)?;
    if path == root || path.is_dir() {
        return Err("Expected a file path".into());
    }
    let (before, after) = if new {
        if path.exists() {
            return Err("File already exists".into());
        }
        (None, arg("content")?.to_owned())
    } else {
        let original = read(&path)?;
        let old = arg("old_text")?;
        if old.is_empty() || original.matches(old).count() != 1 {
            return Err("Expected exactly one match".into());
        }
        let text = original.replacen(old, arg("new_text")?, 1);
        (Some(original), text)
    };
    if after.len() > LIMIT || after.contains('\0') {
        return Err("File too large or binary".into());
    }
    Ok(Change {
        path: path
            .strip_prefix(root)
            .map_err(|_| "Invalid workspace path")?
            .to_str()
            .ok_or("Expected UTF-8 path")?
            .into(),
        before,
        after,
    })
}
impl Change {
    pub fn current(&self, root: &Path) -> Result<Option<String>, String> {
        let path = resolve(root, &self.path, true)?;
        if path.try_exists().map_err(|_| "Cannot check file")? {
            read(&path).map(Some)
        } else {
            Ok(None)
        }
    }
    pub fn apply(&self, root: &Path, undo: bool) -> Result<(), String> {
        let (expected, next) = if undo {
            (Some(self.after.as_str()), self.before.as_deref())
        } else {
            (self.before.as_deref(), Some(self.after.as_str()))
        };
        if self.current(root)?.as_deref() != expected {
            return Err(format!("File changed: {}", self.path));
        }
        let new = expected.is_none();
        let path = resolve(root, &self.path, new)?;
        let Some(text) = next else {
            return fs::remove_file(path).map_err(|_| "Cannot undo file creation".into());
        };
        let mut temp = tempfile::NamedTempFile::new_in(path.parent().ok_or("Missing directory")?)
            .map_err(|_| "Cannot stage edit")?;
        temp.write_all(text.as_bytes())
            .map_err(|_| "Cannot write")?;
        if new {
            temp.persist_noclobber(path)
                .map_err(|_| "Cannot create file or already exists")?;
        } else {
            let perms = path
                .metadata()
                .map_err(|_| "Cannot stat file")?
                .permissions();
            if perms.readonly() {
                return Err("Read-only file".into());
            }
            temp.as_file()
                .set_permissions(perms)
                .map_err(|_| "Cannot preserve permissions")?;
            temp.persist(path).map_err(|_| "Cannot replace file")?;
        }
        Ok(())
    }
}
