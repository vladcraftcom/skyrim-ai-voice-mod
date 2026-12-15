use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const MANIFEST_FILE_NAME: &str = "skyrim_ai_install_manifest.json";
pub const BACKUP_DIR_NAME: &str = ".skyrim_ai_backup";
pub const UNINSTALLER_EXE_NAME: &str = "Uninstall_SkyrimAIVoiceMod.exe";
pub const UNINSTALL_REG_KEY: &str =
    r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\SkyrimAIVoiceMod";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackedUpFile {
    pub relative_path: String,
    pub backup_relative_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallManifest {
    pub mod_name: String,
    pub version: String,
    pub installed_files: Vec<String>,
    pub backed_up_files: Vec<BackedUpFile>,
    pub created_dirs: Vec<String>,
    pub registered_in_windows: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallReport {
    pub target_dir: PathBuf,
    pub installed_files_count: usize,
    pub backed_up_files_count: usize,
    pub manifest_path: PathBuf,
    pub uninstaller_path: Option<PathBuf>,
    pub registered_in_windows: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UninstallReport {
    pub target_dir: PathBuf,
    pub removed_files_count: usize,
    pub restored_files_count: usize,
    pub unregistered_from_windows: bool,
    pub restored_cleanly: bool,
}

/// Validates whether `dir` looks like a Skyrim Special Edition installation folder.
pub fn validate_skyrim_dir(dir: &Path) -> bool {
    dir.is_dir() && (dir.join("SkyrimSE.exe").is_file() || dir.join("Data").is_dir())
}

/// Automatically detects the Skyrim Special Edition installation directory on Windows
/// via Steam / Bethesda registry keys and standard Steam library paths.
pub fn detect_skyrim_se_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        for key in [
            r"HKLM\SOFTWARE\WOW6432Node\Bethesda Softworks\Skyrim Special Edition",
            r"HKLM\SOFTWARE\Bethesda Softworks\Skyrim Special Edition",
        ] {
            if let Ok(out) = Command::new("reg")
                .args(["query", key, "/v", "Installed Path"])
                .output()
            {
                if out.status.success() {
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    for line in stdout.lines() {
                        if let Some(idx) = line.find("REG_SZ") {
                            let val = line[idx + "REG_SZ".len()..].trim();
                            let p = PathBuf::from(val);
                            if validate_skyrim_dir(&p) {
                                return Some(p);
                            }
                        }
                    }
                }
            }
        }
    }

    let candidates = [
        r"C:\Program Files (x86)\Steam\steamapps\common\Skyrim Special Edition",
        r"C:\Program Files\Steam\steamapps\common\Skyrim Special Edition",
        r"D:\SteamLibrary\steamapps\common\Skyrim Special Edition",
        r"E:\SteamLibrary\steamapps\common\Skyrim Special Edition",
        r"C:\GOG Games\Skyrim Anniversary Edition",
    ];
    for c in candidates {
        let p = PathBuf::from(c);
        if validate_skyrim_dir(&p) {
            return Some(p);
        }
    }
    None
}

fn collect_files_recursive(base: &Path, current: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = std::fs::read_dir(current)
        .map_err(|e| format!("failed to read {}: {e}", current.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if path.is_dir() {
            collect_files_recursive(base, &path, out)?;
        } else if path.is_file() {
            let rel = path
                .strip_prefix(base)
                .map_err(|e| e.to_string())?
                .to_path_buf();
            out.push(rel);
        }
    }
    Ok(())
}

fn normalize_rel(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

/// Installs all files from `payload_dir` into `target_skyrim_dir`, backing up any
/// pre-existing overwritten files into `.skyrim_ai_backup/`, writing `skyrim_ai_install_manifest.json`,
/// and optionally registering the uninstaller in Windows Add/Remove Programs.
pub fn install_mod(
    payload_dir: &Path,
    target_skyrim_dir: &Path,
    register_windows: bool,
) -> Result<InstallReport, String> {
    if !payload_dir.is_dir() {
        return Err(format!(
            "Payload directory does not exist: {}",
            payload_dir.display()
        ));
    }
    if !target_skyrim_dir.is_dir() {
        return Err(format!(
            "Target Skyrim directory does not exist: {}",
            target_skyrim_dir.display()
        ));
    }

    let mut rel_files = Vec::new();
    collect_files_recursive(payload_dir, payload_dir, &mut rel_files)?;
    rel_files.sort();
    if rel_files.is_empty() {
        return Err("Payload directory contains no files to install".into());
    }

    let backup_root = target_skyrim_dir.join(BACKUP_DIR_NAME);
    let mut installed_files = Vec::with_capacity(rel_files.len());
    let mut backed_up_files = Vec::new();
    let mut created_dirs = BTreeSet::new();

    for rel in &rel_files {
        let src = payload_dir.join(rel);
        let dst = target_skyrim_dir.join(rel);

        // Track newly created intermediate directories (so uninstall leaves zero leftover empty dirs).
        if let Some(parent) = rel.parent() {
            let mut acc = PathBuf::new();
            for comp in parent.components() {
                acc.push(comp);
                let full_dir = target_skyrim_dir.join(&acc);
                if !full_dir.exists() {
                    created_dirs.insert(normalize_rel(&acc));
                }
            }
        }
        if let Some(parent_full) = dst.parent() {
            std::fs::create_dir_all(parent_full)
                .map_err(|e| format!("mkdir {}: {e}", parent_full.display()))?;
        }

        // Back up pre-existing file before overwriting (e.g. Data/Interface/fontconfig.txt).
        if dst.is_file() {
            let bak_dst = backup_root.join(rel);
            if let Some(bak_parent) = bak_dst.parent() {
                std::fs::create_dir_all(bak_parent)
                    .map_err(|e| format!("mkdir backup {}: {e}", bak_parent.display()))?;
            }
            std::fs::copy(&dst, &bak_dst)
                .map_err(|e| format!("backup {} -> {}: {e}", dst.display(), bak_dst.display()))?;
            backed_up_files.push(BackedUpFile {
                relative_path: normalize_rel(rel),
                backup_relative_path: normalize_rel(&Path::new(BACKUP_DIR_NAME).join(rel)),
            });
        }

        std::fs::copy(&src, &dst)
            .map_err(|e| format!("copy {} -> {}: {e}", src.display(), dst.display()))?;
        installed_files.push(normalize_rel(rel));
    }

    let uninstaller_candidate = target_skyrim_dir.join(UNINSTALLER_EXE_NAME);
    let uninstaller_path = if uninstaller_candidate.is_file() {
        Some(uninstaller_candidate)
    } else {
        None
    };

    let mut registered = false;
    if register_windows {
        if let Some(ref uninst) = uninstaller_path {
            registered = register_windows_uninstaller(target_skyrim_dir, uninst).is_ok();
        }
        if target_skyrim_dir.join("Data").join("SkyrimAIVoiceMod.esp").is_file() {
            let _ = register_skyrim_esp_in_default_plugins_txt("SkyrimAIVoiceMod.esp");
        }
    }

    let manifest = InstallManifest {
        mod_name: "Skyrim AI Voice Mod".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        installed_files: installed_files.clone(),
        backed_up_files: backed_up_files.clone(),
        created_dirs: created_dirs.into_iter().collect(),
        registered_in_windows: registered,
    };
    let manifest_path = target_skyrim_dir.join(MANIFEST_FILE_NAME);
    let raw = serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?;
    std::fs::write(&manifest_path, raw)
        .map_err(|e| format!("write manifest {}: {e}", manifest_path.display()))?;

    Ok(InstallReport {
        target_dir: target_skyrim_dir.to_path_buf(),
        installed_files_count: installed_files.len(),
        backed_up_files_count: backed_up_files.len(),
        manifest_path,
        uninstaller_path,
        registered_in_windows: registered,
    })
}

/// Cleanly removes every file installed by `install_mod`, restores all backed-up pre-existing
/// files, deletes empty mod directories and the manifest, and unregisters from Windows Add/Remove Programs.
pub fn uninstall_mod(
    target_skyrim_dir: &Path,
    unregister_windows: bool,
) -> Result<UninstallReport, String> {
    let manifest_path = target_skyrim_dir.join(MANIFEST_FILE_NAME);
    let raw = std::fs::read_to_string(&manifest_path)
        .map_err(|e| format!("Cannot read {}: {e}", manifest_path.display()))?;
    let manifest: InstallManifest =
        serde_json::from_str(&raw).map_err(|e| format!("Invalid install manifest: {e}"))?;

    let current_exe = std::env::current_exe().ok();
    let mut removed_files_count = 0usize;
    let mut deferred_self_delete: Option<PathBuf> = None;

    for rel in &manifest.installed_files {
        let full = target_skyrim_dir.join(rel);
        if !full.exists() {
            continue;
        }
        // If the running uninstaller binary is deleting itself, defer via cmd ping+del.
        if current_exe
            .as_ref()
            .and_then(|ce| std::fs::canonicalize(ce).ok())
            .zip(std::fs::canonicalize(&full).ok())
            .map(|(a, b)| a == b)
            .unwrap_or(false)
        {
            deferred_self_delete = Some(full);
            removed_files_count += 1;
            continue;
        }
        if std::fs::remove_file(&full).is_ok() {
            removed_files_count += 1;
        }
    }

    let mut restored_files_count = 0usize;
    for bak in &manifest.backed_up_files {
        let bak_full = target_skyrim_dir.join(&bak.backup_relative_path);
        let orig_full = target_skyrim_dir.join(&bak.relative_path);
        if bak_full.is_file() {
            if let Some(p) = orig_full.parent() {
                let _ = std::fs::create_dir_all(p);
            }
            std::fs::copy(&bak_full, &orig_full)
                .map_err(|e| format!("restore {}: {e}", orig_full.display()))?;
            let _ = std::fs::remove_file(&bak_full);
            restored_files_count += 1;
        }
    }

    let backup_root = target_skyrim_dir.join(BACKUP_DIR_NAME);
    if backup_root.exists() {
        let _ = std::fs::remove_dir_all(&backup_root);
    }
    let _ = std::fs::remove_file(&manifest_path);

    // Remove created directories deepest-first (only succeeds if empty, never touches vanilla files).
    let mut dirs = manifest.created_dirs.clone();
    dirs.sort_by(|a, b| b.len().cmp(&a.len()));
    for d in dirs {
        let _ = std::fs::remove_dir(target_skyrim_dir.join(d));
    }

    let mut unregistered = false;
    if unregister_windows && manifest.registered_in_windows {
        unregistered = unregister_windows_uninstaller().is_ok();
    }

    #[cfg(windows)]
    if let Some(self_exe) = deferred_self_delete {
        let cmd_str = format!(
            "ping 127.0.0.1 -n 2 > nul & del /F /Q \"{}\"",
            self_exe.display()
        );
        let _ = Command::new("cmd").args(["/C", &cmd_str]).spawn();
    }

    let restored_cleanly = !manifest_path.exists() && !backup_root.exists();
    Ok(UninstallReport {
        target_dir: target_skyrim_dir.to_path_buf(),
        removed_files_count,
        restored_files_count,
        unregistered_from_windows: unregistered,
        restored_cleanly,
    })
}

fn register_windows_uninstaller(target_dir: &Path, uninstaller_exe: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        let entries = [
            ("DisplayName", "Skyrim AI Voice Mod".to_string()),
            ("DisplayVersion", env!("CARGO_PKG_VERSION").to_string()),
            ("Publisher", "Skyrim AI Voice Mod".to_string()),
            ("InstallLocation", target_dir.display().to_string()),
            ("UninstallString", format!("\"{}\"", uninstaller_exe.display())),
            ("NoModify", "1".to_string()),
            ("NoRepair", "1".to_string()),
        ];
        for (name, val) in entries {
            let kind = if name == "NoModify" || name == "NoRepair" {
                "REG_DWORD"
            } else {
                "REG_SZ"
            };
            let out = Command::new("reg")
                .args(["add", UNINSTALL_REG_KEY, "/v", name, "/t", kind, "/d", &val, "/f"])
                .output()
                .map_err(|e| e.to_string())?;
            if !out.status.success() {
                return Err(String::from_utf8_lossy(&out.stderr).to_string());
            }
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (target_dir, uninstaller_exe);
        Ok(())
    }
}

fn unregister_windows_uninstaller() -> Result<(), String> {
    #[cfg(windows)]
    {
        let out = Command::new("reg")
            .args(["delete", UNINSTALL_REG_KEY, "/f"])
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).to_string());
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use adapter_transport_ws::EnvHttpDebugCallback;
    use domain::DebugCallbackPort;
    use std::sync::Arc;

    #[tokio::test]
    async fn m29_4_install_backup_uninstall_roundtrip_and_callback() {
        let root = std::env::temp_dir().join(format!(
            "skyrim_m29_4_test_{}",
            uuid::Uuid::new_v4().simple()
        ));
        let payload = root.join("payload");
        let mock_skyrim = root.join("Skyrim Special Edition");

        // Prepare mock Skyrim SE folder with a pre-existing fontconfig.txt to verify backup+restore
        std::fs::create_dir_all(mock_skyrim.join("Data/Interface")).unwrap();
        std::fs::write(mock_skyrim.join("SkyrimSE.exe"), b"MZ_MOCK_SKYRIM").unwrap();
        std::fs::write(
            mock_skyrim.join("Data/Interface/fontconfig.txt"),
            b"ORIGINAL_VANILLA_FONTCONFIG",
        )
        .unwrap();
        assert!(validate_skyrim_dir(&mock_skyrim));

        // Prepare mock mod payload
        std::fs::create_dir_all(payload.join("Data/SKSE/Plugins")).unwrap();
        std::fs::create_dir_all(payload.join("Data/Textures/Interface/Books")).unwrap();
        std::fs::create_dir_all(payload.join("Data/Interface")).unwrap();
        std::fs::create_dir_all(payload.join("SkyrimAIVoiceMod/worlds/skyrim")).unwrap();
        std::fs::write(payload.join("Data/SKSE/Plugins/SkyrimAIVoiceMod.dll"), b"MOCK_DLL").unwrap();
        std::fs::write(
            payload.join("Data/Textures/Interface/Books/SkyrimAIVoiceMod_Seal.dds"),
            b"MOCK_DDS",
        )
        .unwrap();
        std::fs::write(payload.join("Data/Interface/fontconfig.txt"), b"MOD_UNIVERSAL_FONT").unwrap();
        std::fs::write(payload.join("SkyrimAIVoiceMod/sidecar.exe"), b"MOCK_SIDECAR").unwrap();
        std::fs::write(
            payload.join("SkyrimAIVoiceMod/skyrim-ai-launcher.exe"),
            b"MOCK_LAUNCHER",
        )
        .unwrap();
        std::fs::write(
            payload.join("SkyrimAIVoiceMod/worlds/skyrim/world_pack.json"),
            b"{}",
        )
        .unwrap();
        std::fs::write(payload.join(UNINSTALLER_EXE_NAME), b"MOCK_UNINSTALLER").unwrap();

        // 1. Install mod (register_windows=false in unit test)
        let inst = install_mod(&payload, &mock_skyrim, false).expect("install_mod failed");
        assert_eq!(inst.installed_files_count, 7);
        assert_eq!(inst.backed_up_files_count, 1);
        assert!(inst.manifest_path.is_file());
        assert!(mock_skyrim.join(UNINSTALLER_EXE_NAME).is_file());
        assert_eq!(
            std::fs::read(mock_skyrim.join("Data/Interface/fontconfig.txt")).unwrap(),
            b"MOD_UNIVERSAL_FONT"
        );

        // 2. Uninstall mod -> assert exact pre-mod restoration
        let uninst = uninstall_mod(&mock_skyrim, false).expect("uninstall_mod failed");
        assert_eq!(uninst.removed_files_count, 7);
        assert_eq!(uninst.restored_files_count, 1);
        assert!(uninst.restored_cleanly);
        assert!(!mock_skyrim.join("Data/SKSE/Plugins/SkyrimAIVoiceMod.dll").exists());
        assert!(!mock_skyrim.join(UNINSTALLER_EXE_NAME).exists());
        assert!(!mock_skyrim.join("SkyrimAIVoiceMod").exists());
        assert_eq!(
            std::fs::read(mock_skyrim.join("Data/Interface/fontconfig.txt")).unwrap(),
            b"ORIGINAL_VANILLA_FONTCONFIG"
        );

        // 3. Emit planned Debug Pipeline callback
        let debug_cb: Arc<dyn DebugCallbackPort> = Arc::new(EnvHttpDebugCallback::from_env());
        debug_cb
            .emit(
                "installer:package_verified",
                serde_json::json!({
                    "target_dir": mock_skyrim.display().to_string(),
                    "installed_files_count": inst.installed_files_count,
                    "backed_up_files_count": inst.backed_up_files_count,
                    "restored_cleanly": uninst.restored_cleanly,
                }),
            )
            .await;

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn m35_4_ensure_esp_in_plugins_txt_is_idempotent() {
        let root = std::env::temp_dir().join(format!(
            "skyrim_ai_plugins_txt_{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let plugins_txt = root.join("plugins.txt");
        std::fs::write(&plugins_txt, "# Automatically generated\r\n*Skyrim.esm\r\n").unwrap();

        ensure_esp_in_plugins_txt(&plugins_txt, "SkyrimAIVoiceMod.esp").unwrap();
        ensure_esp_in_plugins_txt(&plugins_txt, "SkyrimAIVoiceMod.esp").unwrap();

        let content = std::fs::read_to_string(&plugins_txt).unwrap();
        let matches = content
            .lines()
            .filter(|l| l.trim().eq_ignore_ascii_case("*SkyrimAIVoiceMod.esp"))
            .count();
        assert_eq!(matches, 1, "SkyrimAIVoiceMod.esp must be registered exactly once");

        let _ = std::fs::remove_dir_all(&root);
    }
}

/// Ensures `*<esp_name>` is listed in `%LOCALAPPDATA%\Skyrim Special Edition\plugins.txt`
/// so Skyrim SE automatically loads `SkyrimAIVoiceMod.esp` on fresh installs (M35-4, journal#659).
pub fn register_skyrim_esp_in_default_plugins_txt(esp_name: &str) -> Result<(), String> {
    let local_app_data = std::env::var_os("LOCALAPPDATA")
        .ok_or_else(|| "LOCALAPPDATA not set".to_string())?;
    let plugins_txt = PathBuf::from(local_app_data)
        .join("Skyrim Special Edition")
        .join("plugins.txt");
    ensure_esp_in_plugins_txt(&plugins_txt, esp_name)
}

/// Idempotently appends `*<esp_name>` to `plugins_txt` if not already present (case-insensitive).
pub fn ensure_esp_in_plugins_txt(plugins_txt: &Path, esp_name: &str) -> Result<(), String> {
    if let Some(parent) = plugins_txt.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    let existing = std::fs::read_to_string(plugins_txt).unwrap_or_default();
    let active_entry = format!("*{esp_name}");
    let already_active = existing
        .lines()
        .any(|line| line.trim().eq_ignore_ascii_case(&active_entry));
    if already_active {
        return Ok(());
    }
    // If present without leading '*', upgrade it in-place; otherwise append.
    let mut replaced = false;
    let mut lines: Vec<String> = existing
        .lines()
        .map(|line| {
            if line.trim().eq_ignore_ascii_case(esp_name) {
                replaced = true;
                active_entry.clone()
            } else {
                line.to_string()
            }
        })
        .collect();
    if !replaced {
        lines.push(active_entry);
    }
    let mut out = lines.join("\r\n");
    out.push_str("\r\n");
    std::fs::write(plugins_txt, out)
        .map_err(|e| format!("write {}: {e}", plugins_txt.display()))
}
