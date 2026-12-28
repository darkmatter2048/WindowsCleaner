use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::clean::CleanResult;
use crate::file_cleanup::{CleanupPlan, FileFilter};

// ─── INI Parsing ───

#[allow(dead_code)]
struct Entry {
    #[allow(dead_code)]
    name: String,
    detects: Vec<String>,            // registry keys that must exist
    detect_files: Vec<String>,       // files/folders that must exist
    file_keys: Vec<String>,          // "path|pattern|options"
    reg_keys: Vec<(String, String)>, // (key, value_name)
    exclude_keys: Vec<String>,
}

fn parse_entries(ini_content: &str) -> Vec<Entry> {
    let mut entries: Vec<Entry> = Vec::new();
    let mut current: Option<Entry> = None;

    for line in ini_content.lines() {
        let trimmed = line.trim();

        // Skip comments and blanks
        if trimmed.is_empty() || trimmed.starts_with(';') {
            continue;
        }

        // Section header: [App Name *]
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            // Save previous entry
            if let Some(entry) = current.take() {
                entries.push(entry);
            }
            let name = &trimmed[1..trimmed.len() - 1];
            current = Some(Entry {
                name: name.to_string(),
                detects: Vec::new(),
                detect_files: Vec::new(),
                file_keys: Vec::new(),
                reg_keys: Vec::new(),
                exclude_keys: Vec::new(),
            });
            continue;
        }

        // Key=Value within a section
        if let Some(ref mut entry) = current {
            if let Some((key, value)) = trimmed.split_once('=') {
                let key = key.trim();
                let value = value.trim();

                if key.starts_with("DetectFile") {
                    entry.detect_files.push(expand_env(value));
                } else if key.starts_with("Detect") && !key.starts_with("DetectOS") {
                    entry.detects.push(value.to_string());
                } else if key.starts_with("FileKey") {
                    entry.file_keys.push(value.to_string());
                } else if key.starts_with("ExcludeKey") {
                    entry.exclude_keys.push(value.to_string());
                } else if key.starts_with("RegKey") {
                    if let Some((k, v)) = value.split_once('|') {
                        entry.reg_keys.push((k.to_string(), v.to_string()));
                    } else {
                        entry.reg_keys.push((value.to_string(), String::new()));
                    }
                }
                // Ignore LangSecRef, Section, DetectOS, etc.
            }
        }
    }

    // Don't forget the last entry
    if let Some(entry) = current.take() {
        entries.push(entry);
    }

    entries
}

// ─── Environment variable expansion ───

fn expand_env(s: &str) -> String {
    let vars: HashMap<&str, &str> = [
        ("LocalAppData", "LOCALAPPDATA"),
        ("AppData", "APPDATA"),
        ("WinDir", "SystemRoot"),
        ("SystemDrive", "SystemDrive"),
        ("UserProfile", "USERPROFILE"),
        ("ProgramFiles", "ProgramFiles"),
        ("CommonAppData", "ProgramData"),
        ("LocalAppDataLow", "LOCALAPPDATA"),
        ("Documents", "USERPROFILE"),
    ]
    .into_iter()
    .collect();

    let mut result = s.to_string();
    for (placeholder, env_var) in &vars {
        let pattern = format!("%{}%", placeholder);
        if result.contains(&pattern) {
            let expanded = std::env::var(env_var).unwrap_or_default();
            result = result.replace(&pattern, &expanded);
        }
    }
    result
}

// ─── Detection ───

fn detect(entry: &Entry) -> bool {
    if entry.detects.is_empty() && entry.detect_files.is_empty() {
        return false; // no detection = skip (avoids false positives)
    }

    // Check registry detects
    for reg_key in &entry.detects {
        if !reg_exists(reg_key) {
            return false;
        }
    }

    // Check file/folder detects
    for file_path in &entry.detect_files {
        let p = Path::new(file_path);
        if !p.exists() {
            return false;
        }
    }

    true
}

fn reg_exists(key: &str) -> bool {
    let hkey = match key {
        k if k.starts_with("HKCU\\") => (winreg::enums::HKEY_CURRENT_USER, &k[5..]),
        k if k.starts_with("HKLM\\") => (winreg::enums::HKEY_LOCAL_MACHINE, &k[5..]),
        k if k.starts_with("HKU\\") => {
            // HKU detection is rare; skip for now
            return false;
        }
        _ => return false,
    };

    winreg::RegKey::predef(hkey.0).open_subkey(hkey.1).is_ok()
}

// ─── Execution ───

fn add_file_key(raw: &str, plan: &mut CleanupPlan) {
    let mut parts = raw.splitn(3, '|');
    let (Some(base), Some(pattern)) = (parts.next(), parts.next()) else {
        return;
    };
    let options = parts.next().unwrap_or("");
    let recurse = options.contains("RECURSE");
    let remove_self = options.contains("REMOVESELF");
    let base = expand_env(base);
    let base = Path::new(&base);
    if pattern == "*" && recurse {
        plan.add_rule(
            base,
            FileFilter::Pattern("*".into()),
            true,
            true,
            remove_self,
        );
    } else {
        plan.add_rule(
            base,
            FileFilter::Pattern(pattern.into()),
            recurse,
            false,
            remove_self,
        );
    }
}

/// Simple wildcard match: supports * and ?
pub(crate) fn wildmatch(name: &str, pattern: &str) -> bool {
    let name = name.to_lowercase();
    let pattern = pattern.to_lowercase();

    // Fast path: exact match or single *
    if pattern == "*" || pattern == "*.*" {
        return true;
    }

    // Multiple semicolon-separated patterns
    for pat in pattern.split(';') {
        let pat = pat.trim();
        if pat.is_empty() {
            continue;
        }
        if wildmatch_single(&name, pat) {
            return true;
        }
    }
    false
}

fn wildmatch_single(name: &str, pattern: &str) -> bool {
    let n: Vec<char> = name.chars().collect();
    let p: Vec<char> = pattern.chars().collect();
    let mut dp = vec![vec![false; p.len() + 1]; n.len() + 1];
    dp[0][0] = true;

    for j in 1..=p.len() {
        if p[j - 1] == '*' {
            dp[0][j] = dp[0][j - 1];
        }
    }

    for i in 1..=n.len() {
        for j in 1..=p.len() {
            if p[j - 1] == '*' {
                dp[i][j] = dp[i - 1][j] || dp[i][j - 1];
            } else if p[j - 1] == '?' || p[j - 1] == n[i - 1] {
                dp[i][j] = dp[i - 1][j - 1];
            }
        }
    }

    dp[n.len()][p.len()]
}

fn exec_reg_key(key: &str, value: &str) {
    let hkey = if key.starts_with("HKCU\\") {
        (winreg::enums::HKEY_CURRENT_USER, &key[5..])
    } else if key.starts_with("HKLM\\") {
        (winreg::enums::HKEY_LOCAL_MACHINE, &key[5..])
    } else {
        return;
    };

    if let Ok(k) = winreg::RegKey::predef(hkey.0).open_subkey_with_flags(
        hkey.1,
        winreg::enums::KEY_SET_VALUE | winreg::enums::KEY_QUERY_VALUE,
    ) {
        if value.is_empty() {
            // Delete the entire subkey
            let _ = winreg::RegKey::predef(hkey.0).delete_subkey_all(hkey.1);
        } else {
            let _ = k.delete_value(value);
        }
    }
}

// ─── Public API ───

const WINAPP2_INI: &str = include_str!("../resources/Winapp2.ini");

// Winapp2 自带的 ExcludeKey 未覆盖以下用户设置。
const PROTECTED_REGISTRY_KEYS: &[&str] = &[
    // #80 保留与 Bags 配套的视图索引和资源管理器视图设置，避免桌面布局重置。
    r"HKCU\Software\Microsoft\Windows\Shell\BagMRU",
    r"HKCU\Software\Microsoft\Windows\ShellNoRoam\BagMRU",
    r"HKCU\Software\Classes\Local Settings\Software\Microsoft\Windows\Shell\BagMRU",
    r"HKCU\Software\Classes\Wow6432Node\Local Settings\Software\Microsoft\Windows\Shell\BagMRU",
    r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\Streams",
    r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\StreamMRU",
    // #93 FileExts 下各扩展名的 UserChoice 保存默认打开方式，同时保留 MIME 关联。
    r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts",
    r"HKU\.DEFAULT\Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts",
    r"HKCU\Software\Classes\MIME\Database\Content Type",
];

/// Add detected file rules before the shared cleanup traversal starts.
pub(crate) fn append_file_rules(plan: &mut CleanupPlan) -> Vec<(String, String)> {
    append_rules(plan, parse_entries(WINAPP2_INI).into_iter().filter(detect))
}

fn append_rules(
    plan: &mut CleanupPlan,
    entries: impl IntoIterator<Item = Entry>,
) -> Vec<(String, String)> {
    let mut registry_keys = Vec::new();
    let mut protected: Vec<_> = PROTECTED_REGISTRY_KEYS
        .iter()
        .map(|key| PathBuf::from(key.to_ascii_lowercase()))
        .collect();
    for entry in entries {
        for exclusion in &entry.exclude_keys {
            if let Some(key) = exclusion.strip_prefix("REG|") {
                protected.push(PathBuf::from(key.to_ascii_lowercase()));
            } else if let Some(file) = exclusion.strip_prefix("FILE|") {
                // #100 Windows Taskbar 规则用 FILE 排除存储快速访问固定项的文件。
                if let Some((directory, name)) = file.split_once('|') {
                    plan.exclude_file(Path::new(&expand_env(directory)), name);
                }
            }
        }
        for key in &entry.file_keys {
            add_file_key(key, plan);
        }
        registry_keys.extend(entry.reg_keys);
    }
    // #80 汇总所有规则后再过滤。递归删除 Bags 会连带删除排除的 Bags\1\Desktop，
    // 因此也要拦截父键的整树删除，但允许清理父键上无关的单个值。
    registry_keys.retain(|(key, value)| {
        let key = PathBuf::from(key.to_ascii_lowercase());
        !protected.iter().any(|excluded| {
            key.starts_with(excluded) || (value.is_empty() && excluded.starts_with(&key))
        })
    });
    registry_keys
}

pub(crate) fn clean_registry_keys(keys: &[(String, String)]) {
    for (key, value) in keys {
        exec_reg_key(key, value);
    }
}

#[tauri::command]
pub async fn clean_winapp2() -> CleanResult {
    tauri::async_runtime::spawn_blocking(|| {
        crate::clean::run_clean_options(&[crate::clean::CleanOption::Winapp2])
    })
    .await
    .unwrap_or_else(|_| {
        let mut result = CleanResult::new();
        result.add_error("Winapp2 clean task panicked".into());
        result
    })
}
