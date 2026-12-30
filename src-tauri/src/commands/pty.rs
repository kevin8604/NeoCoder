//! Each opened conversation terminal owns its PTY. Closing a panel only hides
//! it. Restarting or disposing a terminal cannot stop another conversation.
use crate::terminal::{PtyHandles, detect_shell, spawn_pty_in};
use portable_pty::PtySize;
use std::{
    collections::HashMap,
    io::{Read, Write},
    sync::{Arc, Mutex},
};
use tauri::{AppHandle, Emitter, State};

struct Shell {
    master: Box<dyn portable_pty::MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn portable_pty::Child + Send>,
}

impl Drop for Shell {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

type Handle = Arc<Mutex<Shell>>;

#[derive(Default, Clone)]
pub struct PtyState(Arc<Mutex<HashMap<String, Handle>>>);

impl PtyState {
    pub fn new() -> Self {
        Self::default()
    }

    fn get(&self, id: &str) -> Result<Handle, String> {
        self.0
            .lock()
            .map_err(|e| e.to_string())?
            .get(id)
            .cloned()
            .ok_or("终端尚未启动".into())
    }

    pub fn stop(&self, id: &str) {
        if let Ok(mut shells) = self.0.lock() {
            shells.remove(id);
        }
    }
}

#[tauri::command]
pub async fn start_terminal(
    app: AppHandle,
    state: State<'_, PtyState>,
    session_id: String,
    project_path: Option<String>,
) -> Result<(), String> {
    uuid::Uuid::parse_str(&session_id).map_err(|_| "无效的终端会话")?;
    let cwd = super::worktree::bound_path(&app, &session_id, project_path).await?;
    let shell = detect_shell().0;
    let PtyHandles {
        mut reader,
        writer,
        master,
        child,
    } = spawn_pty_in(&shell, 24, 80, cwd.as_deref())?;
    let entry = Arc::new(Mutex::new(Shell {
        master,
        writer,
        child,
    }));
    let identity = Arc::downgrade(&entry);
    state
        .0
        .lock()
        .map_err(|e| e.to_string())?
        .insert(session_id.clone(), entry);
    let registry = state.inner().clone();
    // A PTY reader blocks in read(). Keep it off the async executor and use a
    // weak identity to discard any late output from a restarted process.
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        loop {
            let result = reader.read(&mut buf);
            let Ok(mut shells) = registry.0.lock() else {
                break;
            };
            if !shells
                .get(&session_id)
                .is_some_and(|s| identity.ptr_eq(&Arc::downgrade(s)))
            {
                break;
            }
            match result {
                Ok(n) if n > 0 => {
                    let _ = app.emit(
                        &format!("pty-output-{session_id}"),
                        String::from_utf8_lossy(&buf[..n]),
                    );
                }
                other => {
                    shells.remove(&session_id);
                    if let Err(e) = other {
                        let _ = app.emit(&format!("pty-error-{session_id}"), e.to_string());
                    }
                    let _ = app.emit(&format!("pty-exit-{session_id}"), "Process terminated");
                    break;
                }
            }
        }
    });
    Ok(())
}

#[tauri::command]
pub fn write_stdin(
    state: State<'_, PtyState>,
    session_id: String,
    data: String,
) -> Result<(), String> {
    let shell = state.get(&session_id)?;
    let mut shell = shell.lock().map_err(|e| e.to_string())?;
    shell
        .writer
        .write_all(data.as_bytes())
        .map_err(|e| e.to_string())?;
    shell.writer.flush().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn stop_terminal(state: State<'_, PtyState>, session_id: String) {
    state.stop(&session_id);
}

#[tauri::command]
pub fn resize_terminal(
    state: State<'_, PtyState>,
    session_id: String,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    let shell = state.get(&session_id)?;
    shell
        .lock()
        .map_err(|e| e.to_string())?
        .master
        .resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|e| e.to_string())
}
