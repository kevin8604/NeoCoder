use std::path::{Path, PathBuf};

pub fn excerpt(s: &str, limit: usize) -> String {
    if s.chars().take(limit + 1).count() <= limit {
        return s.into();
    }
    let tail = s.char_indices().rev().nth(limit / 2 - 1).unwrap().0;
    format!(
        "{}\n[…]\n{}",
        s.chars().take(limit / 2).collect::<String>(),
        &s[tail..]
    )
}

// Only allow source files inside the effective checkout. Re-read on disk so
// deleted files and stale chunks from a shared index cannot enter a task.
pub fn source(root: &Path, file: &str) -> Option<PathBuf> {
    let path = root.join(file).canonicalize().ok()?;
    let rel = path.strip_prefix(root).ok()?;
    if rel.components().any(|c| {
        let name = c.as_os_str().to_string_lossy().to_lowercase();
        name.starts_with('.')
            || matches!(name.as_str(), "vendor" | "target" | "dist" | "node_modules")
            || ["secret", "credential", "private_key"]
                .iter()
                .any(|word| name.contains(word))
    }) || !matches!(
        path.extension()?.to_str()?,
        "rs" | "ts"
            | "tsx"
            | "js"
            | "jsx"
            | "py"
            | "go"
            | "java"
            | "cs"
            | "kt"
            | "cpp"
            | "h"
            | "c"
            | "vue"
            | "swift"
            | "css"
            | "rb"
            | "php"
            | "svelte"
    ) {
        return None;
    }
    let meta = path.metadata().ok()?;
    (meta.is_file() && meta.len() <= 256 * 1024).then_some(path)
}

pub fn terms(query: &str) -> Vec<String> {
    query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| (3..=64).contains(&s.len()))
        .take(24)
        .map(str::to_lowercase)
        .collect()
}

pub fn rank(path: &str, terms: &[String]) -> usize {
    let lower = path.to_lowercase();
    terms.iter().filter(|s| lower.contains(s.as_str())).count()
}

// Recognize path:line:column and TypeScript path(line,column) diagnostics.
// Paths are still scoped and checked before reading.
pub fn locations(output: &str) -> Vec<(String, usize)> {
    output
        .split_whitespace()
        .filter_map(|part| {
            let part = part.trim_matches(|c| matches!(c, '(' | ')' | '"' | '\''));
            let (file, location) = part.rsplit_once('(').or_else(|| {
                part.match_indices(':').find_map(|(i, _)| {
                    let next = &part[i + 1..];
                    next.starts_with(|c: char| c.is_ascii_digit())
                        .then_some((&part[..i], next))
                })
            })?;
            let line = location
                .split([':', ',', ')'])
                .next()?
                .parse::<usize>()
                .ok()?;
            (line > 0 && file.contains('.') && file.len() < 400).then(|| (file.to_owned(), line))
        })
        .take(12)
        .collect()
}

#[derive(Default)]
pub struct Repairs {
    pub used: u8,
    previous: Option<String>,
}
impl Repairs {
    pub fn retry(&mut self, max: u8, command: &str, code: i32, output: &str) -> bool {
        if code <= 0 || matches!(code, 126 | 127 | 9009) || self.used >= max.min(3) {
            return false;
        }
        let stable = output
            .lines()
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.trim())
            .take(10)
            .collect::<Vec<_>>()
            .join("\n");
        let key = format!("{command}/{code}/{stable}");
        if self.previous.as_ref() == Some(&key) {
            return false;
        }
        self.previous = Some(key);
        self.used += 1;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn diagnostics_handle_multiple_platforms() {
        assert_eq!(
            locations(
                r"--> src/lib.rs:7:3
C:\dev\test.ts(42,5): error x
src/main.go:9:1: error"
            ),
            vec![
                ("src/lib.rs".into(), 7),
                (r"C:\dev\test.ts".into(), 42),
                ("src/main.go".into(), 9)
            ]
        );
        assert!(locations("time 12:00 file.rs:0").is_empty());
    }
    #[test]
    fn repeated_failure_stops() {
        let mut r = Repairs::default();
        assert!(r.retry(2, "cargo test", 1, "wrong value"));
        assert!(!r.retry(2, "cargo test", 1, "wrong value\n"));
        assert_eq!(r.used, 1);
    }
    #[test]
    fn retry_limit_and_missing_executable() {
        let mut r = Repairs::default();
        for code in [0, -1, 126, 127, 9009] {
            assert!(!r.retry(3, "npm test", code, ""));
        }
        assert!(!r.retry(0, "npm test", 1, "a"));
        assert!(r.retry(1, "npm test", 1, "a"));
        assert!(!r.retry(1, "npm test", 1, "b"));
    }
    #[test]
    fn excerpts_preserve_unicode_and_tail() {
        let s = excerpt("开始测试输出失败", 4);
        assert!(s.starts_with("开始") && s.ends_with("失败"));
        assert_eq!(excerpt("短", 4), "短");
    }
    #[test]
    fn scope_and_ranking() {
        let root = match option_env!("CARGO_MANIFEST_DIR") {
            Some(dir) => Path::new(dir).join("src/agent/autonomy/policy.rs"),
            None => PathBuf::from(file!()),
        }
        .canonicalize()
        .unwrap();
        let dir = root.parent().unwrap();
        assert!(source(dir, "policy.rs").is_some());
        assert!(source(dir, "../autonomy.rs").is_none());
        assert!(source(dir, "not-found.ts").is_none());
        let t = terms("修改 ChatPanel.tsx");
        assert!(rank("src/chatPanel.tsx", &t) > rank("src/main.tsx", &t));
    }
}
