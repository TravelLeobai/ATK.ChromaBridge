//! Starting things that are not ours: the Dynamic Lighting settings page, the
//! Razer app, and a folder in Explorer. Port of the C# `ShellLauncher`.

use std::ffi::c_void;
use std::path::PathBuf;

#[link(name = "shell32")]
extern "system" {
    fn ShellExecuteW(
        hwnd: *mut c_void,
        operation: *const u16,
        file: *const u16,
        parameters: *const u16,
        directory: *const u16,
        show: i32,
    ) -> isize;
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn shell_execute(target: &str) -> Result<(), String> {
    let operation = wide("open");
    let target_wide = wide(target);
    // SAFETY: all pointers are NUL-terminated and live across the call.
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            operation.as_ptr(),
            target_wide.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
        )
    };
    if result > 32 {
        Ok(())
    } else {
        Err(format!("ShellExecute failed for {target} ({result})"))
    }
}

pub fn open_dynamic_lighting() -> Result<(), String> {
    shell_execute("ms-settings:dynamiclighting").map_err(|error| {
        format!(
            "打不开「动态照明」设置页：{error}。手动路径：设置 → 个性化 → 动态照明。"
        )
    })
}

fn program_files_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(value) = std::env::var("ProgramFiles") {
        roots.push(PathBuf::from(value));
    }
    if let Ok(value) = std::env::var("ProgramFiles(x86)") {
        roots.push(PathBuf::from(value));
    }
    roots
}

fn find_razer_executable() -> Option<PathBuf> {
    const NAMES: [&str; 4] = [
        "RazerAppEngine.exe",
        "Razer Synapse 4.exe",
        "Razer Synapse 3.exe",
        "RazerSynapse.exe",
    ];
    for root in program_files_roots() {
        let directory = root.join("Razer");
        if !directory.is_dir() {
            continue;
        }
        let mut stack = vec![directory];
        while let Some(directory) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&directory) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
                    if NAMES.iter().any(|candidate| candidate.eq_ignore_ascii_case(name)) {
                        return Some(path);
                    }
                }
            }
        }
    }
    None
}

fn find_razer_shortcut() -> Option<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(value) = std::env::var("APPDATA") {
        roots.push(PathBuf::from(value).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    if let Ok(value) = std::env::var("ProgramData") {
        roots.push(PathBuf::from(value).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    for root in roots {
        if !root.is_dir() {
            continue;
        }
        let mut stack = vec![root];
        while let Some(directory) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&directory) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().and_then(|ext| ext.to_str()) == Some("lnk") {
                    let name = path.file_stem().and_then(|stem| stem.to_str()).unwrap_or("");
                    if name.to_lowercase().contains("razer") {
                        return Some(path);
                    }
                }
            }
        }
    }
    None
}

pub fn open_chroma_app() -> Result<(), String> {
    if let Some(path) = find_razer_executable() {
        return shell_execute(&path.to_string_lossy());
    }
    if let Some(path) = find_razer_shortcut() {
        return shell_execute(&path.to_string_lossy());
    }
    Err("没有找到 Razer Synapse / Chroma 应用（已查 Program Files 与开始菜单）。若已安装，请手动启动它。".into())
}

pub fn open_folder(directory: &str) -> Result<(), String> {
    shell_execute(directory)
}
