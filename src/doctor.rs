use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{self, Command};

use crate::audit::{sha256_hex, BridgeLock};
use crate::codegen::{check_sdl3_available, check_vulkan_available, TargetPlatform};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckStatus {
    Pass,
    Warn,
    Fail,
    Info,
}

impl CheckStatus {
    fn tag(self) -> &'static str {
        match self {
            CheckStatus::Pass => "[PASS]",
            CheckStatus::Warn => "[WARN]",
            CheckStatus::Fail => "[FAIL]",
            CheckStatus::Info => "[INFO]",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallHints {
    pub fedora_dnf: &'static str,
    pub ubuntu_apt: &'static str,
    pub windows_mingw: &'static str,
}

#[derive(Debug, Clone)]
pub struct DoctorItem {
    pub label: &'static str,
    pub status: CheckStatus,
    pub detail: String,
    pub required: bool,
    pub install_hints: Option<InstallHints>,
    pub action_hint: Option<String>,
}

#[derive(Debug, Clone)]
pub struct DoctorReport {
    pub toolchain: Vec<DoctorItem>,
    pub project: Vec<DoctorItem>,
}

impl DoctorReport {
    pub fn has_required_failures(&self) -> bool {
        self.toolchain
            .iter()
            .any(|item| item.required && item.status == CheckStatus::Fail)
    }

    pub fn format(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "awarec doctor (v{})", env!("CARGO_PKG_VERSION"));
        let _ = writeln!(out, "=======================");
        let _ = writeln!(out, "Toolchain:");
        for item in &self.toolchain {
            format_item(&mut out, item);
        }

        let _ = writeln!(out);
        let _ = writeln!(out, "Project (current directory):");
        for item in &self.project {
            format_item(&mut out, item);
        }

        let _ = writeln!(out);
        if self.has_required_failures() {
            let _ = writeln!(
                out,
                "Result: missing required toolchain dependency (see install hints above)."
            );
        } else {
            let warn_count = self
                .toolchain
                .iter()
                .chain(self.project.iter())
                .filter(|i| i.status == CheckStatus::Warn)
                .count();
            if warn_count > 0 {
                let _ = writeln!(
                    out,
                    "Result: required checks passed ({warn_count} optional warning(s))."
                );
            } else {
                let _ = writeln!(out, "Result: all checks passed.");
            }
        }
        out
    }
}

fn format_item(out: &mut String, item: &DoctorItem) {
    let _ = writeln!(out, "  {} {:<14} {}", item.status.tag(), item.label, item.detail);
    if let Some(hints) = &item.install_hints {
        let _ = writeln!(out, "         Fedora (dnf):        {}", hints.fedora_dnf);
        let _ = writeln!(out, "         Ubuntu/Debian (apt): {}", hints.ubuntu_apt);
        let _ = writeln!(out, "         Windows/MinGW:       {}", hints.windows_mingw);
    }
    if let Some(hint) = &item.action_hint {
        let _ = writeln!(out, "         hint: {hint}");
    }
}

const HINTS_CC: InstallHints = InstallHints {
    fedora_dnf: "sudo dnf install gcc",
    ubuntu_apt: "sudo apt install build-essential",
    windows_mingw: "pacman -S mingw-w64-ucrt-x86_64-gcc (MSYS2 UCRT64) or install w64devkit",
};

const HINTS_PKG_CONFIG: InstallHints = InstallHints {
    fedora_dnf: "sudo dnf install pkgconf-pkg-config",
    ubuntu_apt: "sudo apt install pkg-config",
    windows_mingw: "pacman -S mingw-w64-ucrt-x86_64-pkgconf",
};

const HINTS_SDL3: InstallHints = InstallHints {
    fedora_dnf: "sudo dnf install SDL3-devel",
    ubuntu_apt: "sudo apt install libsdl3-dev",
    windows_mingw: "pacman -S mingw-w64-ucrt-x86_64-sdl3 (or use bundled os_bridge/win32/ from `awarec init`)",
};

const HINTS_OPENGL: InstallHints = InstallHints {
    fedora_dnf: "sudo dnf install mesa-libGL-devel",
    ubuntu_apt: "sudo apt install libgl-dev",
    windows_mingw: "included with MinGW GCC (-lopengl32 via pacman -S mingw-w64-ucrt-x86_64-gcc)",
};

const HINTS_VULKAN: InstallHints = InstallHints {
    fedora_dnf: "sudo dnf install vulkan-headers vulkan-loader-devel",
    ubuntu_apt: "sudo apt install libvulkan-dev",
    windows_mingw: "pacman -S mingw-w64-ucrt-x86_64-vulkan-headers mingw-w64-ucrt-x86_64-vulkan-loader",
};

/// Runs all toolchain and current-directory project checks.
pub fn run_doctor(cwd: &Path) -> DoctorReport {
    let host_target = if cfg!(windows) {
        TargetPlatform::WindowsX86_64
    } else {
        TargetPlatform::LinuxX86_64
    };

    let mut toolchain = Vec::new();

    // 1. C compiler (`gcc` or `clang`) — required
    let detected_cc = detect_c_compiler();
    let cc_name = match &detected_cc {
        Some((cc, ver)) => {
            toolchain.push(DoctorItem {
                label: "C compiler",
                status: CheckStatus::Pass,
                detail: format!("{cc} ({ver})"),
                required: true,
                install_hints: None,
                action_hint: None,
            });
            Some(cc.clone())
        }
        None => {
            toolchain.push(DoctorItem {
                label: "C compiler",
                status: CheckStatus::Fail,
                detail: "neither 'gcc' nor 'clang' found on PATH".to_string(),
                required: true,
                install_hints: Some(HINTS_CC),
                action_hint: None,
            });
            None
        }
    };

    // 2. pkg-config — helpful/optional
    match detect_pkg_config() {
        Some(ver) => toolchain.push(DoctorItem {
            label: "pkg-config",
            status: CheckStatus::Pass,
            detail: ver,
            required: false,
            install_hints: None,
            action_hint: None,
        }),
        None => toolchain.push(DoctorItem {
            label: "pkg-config",
            status: CheckStatus::Warn,
            detail: "not found on PATH (optional; aids SDL3/OpenGL/Vulkan discovery)".to_string(),
            required: false,
            install_hints: Some(HINTS_PKG_CONFIG),
            action_hint: None,
        }),
    }

    // 3. SDL3 headers/lib — required for graphics/audio
    let sdl3_item = check_sdl3_item(cc_name.as_deref(), host_target, cwd);
    toolchain.push(sdl3_item);

    // 4. OpenGL dev — optional (for --gfx3d=opengl)
    let opengl_item = check_opengl_item(cc_name.as_deref(), host_target);
    toolchain.push(opengl_item);

    // 5. Vulkan dev — optional (for --gfx3d=vulkan)
    let vulkan_item = check_vulkan_item(cc_name.as_deref(), host_target);
    toolchain.push(vulkan_item);

    // 6. Project checks in current directory (when relevant)
    let project = check_project_status(cwd);

    DoctorReport { toolchain, project }
}

fn detect_c_compiler() -> Option<(String, String)> {
    for candidate in ["gcc", "clang"] {
        if let Ok(out) = Command::new(candidate).arg("--version").output() {
            if out.status.success() {
                let first_line = String::from_utf8_lossy(&out.stdout)
                    .lines()
                    .next()
                    .unwrap_or(candidate)
                    .trim()
                    .to_string();
                return Some((candidate.to_string(), first_line));
            }
        }
    }
    None
}

fn detect_pkg_config() -> Option<String> {
    let out = Command::new("pkg-config").arg("--version").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let ver = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if ver.is_empty() {
        None
    } else {
        Some(ver)
    }
}

fn pkg_config_modversion(pkg: &str) -> Option<String> {
    let out = Command::new("pkg-config")
        .args(["--modversion", pkg])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let ver = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if ver.is_empty() {
        None
    } else {
        Some(ver)
    }
}

fn check_sdl3_item(cc: Option<&str>, target: TargetPlatform, cwd: &Path) -> DoctorItem {
    let Some(cc) = cc else {
        return DoctorItem {
            label: "SDL3",
            status: CheckStatus::Fail,
            detail: "cannot probe SDL3 headers/lib without a C compiler".to_string(),
            required: true,
            install_hints: Some(HINTS_SDL3),
            action_hint: None,
        };
    };

    let mut inc_dirs: Vec<PathBuf> = Vec::new();
    let mut extra_flags: Vec<String> = Vec::new();
    if target == TargetPlatform::WindowsX86_64 {
        let win32_inc = cwd.join("os_bridge").join("win32").join("include");
        let win32_lib = cwd.join("os_bridge").join("win32").join("lib");
        if win32_inc.join("SDL3").join("SDL.h").is_file() {
            inc_dirs.push(win32_inc);
        }
        if win32_lib.is_dir() {
            extra_flags.push(format!("-L{}", win32_lib.display()));
        }
    }

    match check_sdl3_available(cc, target, &inc_dirs, &extra_flags) {
        Ok(_) => {
            let detail = match pkg_config_modversion("sdl3") {
                Some(ver) => format!("{ver} (headers + libSDL3)"),
                None => "headers + libSDL3 verified".to_string(),
            };
            DoctorItem {
                label: "SDL3",
                status: CheckStatus::Pass,
                detail,
                required: true,
                install_hints: None,
                action_hint: None,
            }
        }
        Err(_) => DoctorItem {
            label: "SDL3",
            status: CheckStatus::Fail,
            detail: "headers/lib not found (required for 2D/3D graphics and audio)".to_string(),
            required: true,
            install_hints: Some(HINTS_SDL3),
            action_hint: None,
        },
    }
}

fn check_opengl_item(cc: Option<&str>, target: TargetPlatform) -> DoctorItem {
    let Some(cc) = cc else {
        return DoctorItem {
            label: "OpenGL dev",
            status: CheckStatus::Warn,
            detail: "skipped (no C compiler; needed for --gfx3d=opengl)".to_string(),
            required: false,
            install_hints: Some(HINTS_OPENGL),
            action_hint: None,
        };
    };

    if probe_opengl_available(cc, target) {
        let detail = match pkg_config_modversion("gl") {
            Some(ver) => format!("{ver} (headers + libGL, for --gfx3d=opengl)"),
            None if target == TargetPlatform::WindowsX86_64 => {
                "headers + opengl32 verified (for --gfx3d=opengl)".to_string()
            }
            None => "headers + libGL verified (for --gfx3d=opengl)".to_string(),
        };
        DoctorItem {
            label: "OpenGL dev",
            status: CheckStatus::Pass,
            detail,
            required: false,
            install_hints: None,
            action_hint: None,
        }
    } else {
        DoctorItem {
            label: "OpenGL dev",
            status: CheckStatus::Warn,
            detail: "headers/lib not found (needed for --gfx3d=opengl)".to_string(),
            required: false,
            install_hints: Some(HINTS_OPENGL),
            action_hint: None,
        }
    }
}

fn probe_opengl_available(cc: &str, target: TargetPlatform) -> bool {
    let mut pkg_flags: Vec<String> = Vec::new();
    if target == TargetPlatform::LinuxX86_64 {
        if let Ok(out) = Command::new("pkg-config")
            .args(["--cflags", "--libs", "gl"])
            .output()
        {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                pkg_flags.extend(text.split_whitespace().map(ToString::to_string));
            }
        }
    }

    static GL_PROBE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let pid = process::id();
    let seq = GL_PROBE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let probe_c = env::temp_dir().join(format!("awarec_gl_probe_{pid}_{seq}.c"));
    let probe_out = env::temp_dir().join(format!("awarec_gl_probe_{pid}_{seq}.out"));
    let probe_src = if target == TargetPlatform::WindowsX86_64 {
        "#include <windows.h>\n#include <GL/gl.h>\nint main(void) { return 0; }\n"
    } else {
        concat!(
            "#if defined(__has_include)\n",
            "#  if __has_include(<GL/gl.h>)\n",
            "#    include <GL/gl.h>\n",
            "#  elif __has_include(<GL/glcorearb.h>)\n",
            "#    include <GL/glcorearb.h>\n",
            "#  else\n",
            "#    error \"OpenGL development headers not found\"\n",
            "#  endif\n",
            "#else\n",
            "#  include <GL/gl.h>\n",
            "#endif\n",
            "int main(void) { return 0; }\n",
        )
    };
    if fs::write(&probe_c, probe_src).is_err() {
        return false;
    }

    let gl_flag = match target {
        TargetPlatform::LinuxX86_64 => "-lGL",
        TargetPlatform::WindowsX86_64 => "-lopengl32",
    };

    let mut cmd = Command::new(cc);
    cmd.arg("-std=c11");
    let mut link_tail: Vec<String> = Vec::new();
    for flag in &pkg_flags {
        if flag.starts_with("-I") || flag.starts_with("-D") {
            cmd.arg(flag);
        } else {
            link_tail.push(flag.clone());
        }
    }
    cmd.arg(&probe_c).arg("-o").arg(&probe_out);
    for f in &link_tail {
        cmd.arg(f);
    }
    if !link_tail
        .iter()
        .any(|f| f == gl_flag || f.eq_ignore_ascii_case(gl_flag))
    {
        cmd.arg(gl_flag);
    }

    let ok = cmd.output().is_ok_and(|o| o.status.success());
    let _ = fs::remove_file(&probe_c);
    let _ = fs::remove_file(&probe_out);
    ok
}

fn check_vulkan_item(cc: Option<&str>, target: TargetPlatform) -> DoctorItem {
    let Some(cc) = cc else {
        return DoctorItem {
            label: "Vulkan dev",
            status: CheckStatus::Warn,
            detail: "skipped (no C compiler; optional, needed for --gfx3d=vulkan)".to_string(),
            required: false,
            install_hints: Some(HINTS_VULKAN),
            action_hint: None,
        };
    };

    match check_vulkan_available(cc, target, &[], &[]) {
        Ok(_) => {
            let detail = match pkg_config_modversion("vulkan") {
                Some(ver) => format!("{ver} (headers + libvulkan, for --gfx3d=vulkan)"),
                None => "headers + libvulkan verified (for --gfx3d=vulkan)".to_string(),
            };
            DoctorItem {
                label: "Vulkan dev",
                status: CheckStatus::Pass,
                detail,
                required: false,
                install_hints: None,
                action_hint: None,
            }
        }
        Err(_) => DoctorItem {
            label: "Vulkan dev",
            status: CheckStatus::Warn,
            detail: "headers/lib not found (optional; needed for --gfx3d=vulkan)".to_string(),
            required: false,
            install_hints: Some(HINTS_VULKAN),
            action_hint: None,
        },
    }
}

fn check_project_status(cwd: &Path) -> Vec<DoctorItem> {
    let bridge_dir = cwd.join("os_bridge");
    let lock_path = cwd.join("bridge.lock");
    let has_aware_files = fs::read_dir(cwd)
        .ok()
        .map(|entries| {
            entries.flatten().any(|e| {
                let p = e.path();
                p.is_file() && p.extension().and_then(|x| x.to_str()) == Some("aware")
            })
        })
        .unwrap_or(false);

    if !bridge_dir.exists() && !lock_path.exists() && !has_aware_files {
        return vec![DoctorItem {
            label: "workspace",
            status: CheckStatus::Info,
            detail: "no Aware project detected in current directory".to_string(),
            required: false,
            install_hints: None,
            action_hint: Some(
                "run 'awarec init' or 'awarec init --template <cli|app2d|game3d>' to scaffold a project"
                    .to_string(),
            ),
        }];
    }

    let mut items = Vec::new();

    // Check os_bridge/
    if bridge_dir.is_dir() {
        let count = fs::read_dir(&bridge_dir)
            .ok()
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|e| {
                        let p = e.path();
                        p.is_file() && p.extension().and_then(|x| x.to_str()) == Some("aware")
                    })
                    .count()
            })
            .unwrap_or(0);
        if count > 0 {
            items.push(DoctorItem {
                label: "os_bridge/",
                status: CheckStatus::Pass,
                detail: format!("{count} .aware bridge module(s)"),
                required: false,
                install_hints: None,
                action_hint: None,
            });
        } else {
            items.push(DoctorItem {
                label: "os_bridge/",
                status: CheckStatus::Warn,
                detail: "directory exists but contains no .aware bridge modules".to_string(),
                required: false,
                install_hints: None,
                action_hint: Some(
                    "run 'awarec init --force' to restore built-in os_bridge/ modules".to_string(),
                ),
            });
        }
    } else {
        items.push(DoctorItem {
            label: "os_bridge/",
            status: CheckStatus::Warn,
            detail: "missing in current directory".to_string(),
            required: false,
            install_hints: None,
            action_hint: Some("run 'awarec init' to scaffold os_bridge/ and bridge.lock".to_string()),
        });
    }

    // Check bridge.lock
    if lock_path.is_file() {
        match fs::read_to_string(&lock_path) {
            Ok(txt) => match BridgeLock::parse(&txt) {
                Ok(lock) => {
                    let mut mismatched: Vec<String> = Vec::new();
                    for lf in &lock.files {
                        let full = cwd.join(&lf.path);
                        match fs::read(&full) {
                            Ok(bytes) => {
                                if sha256_hex(&bytes) != lf.sha256 {
                                    mismatched.push(format!("{} (hash mismatch)", lf.path));
                                }
                            }
                            Err(_) => {
                                mismatched.push(format!("{} (missing)", lf.path));
                            }
                        }
                    }
                    if mismatched.is_empty() {
                        items.push(DoctorItem {
                            label: "bridge.lock",
                            status: CheckStatus::Pass,
                            detail: format!(
                                "{} locked file(s), {} export(s), SHA-256 verified",
                                lock.files.len(),
                                lock.exports.len()
                            ),
                            required: false,
                            install_hints: None,
                            action_hint: None,
                        });
                    } else {
                        items.push(DoctorItem {
                            label: "bridge.lock",
                            status: CheckStatus::Warn,
                            detail: format!("out of sync: {}", mismatched.join(", ")),
                            required: false,
                            install_hints: None,
                            action_hint: Some(
                                "run 'awarec lock' to update bridge.lock if edits were intentional"
                                    .to_string(),
                            ),
                        });
                    }
                }
                Err(err) => items.push(DoctorItem {
                    label: "bridge.lock",
                    status: CheckStatus::Warn,
                    detail: format!("parse error: {err}"),
                    required: false,
                    install_hints: None,
                    action_hint: Some("run 'awarec lock' to regenerate bridge.lock".to_string()),
                }),
            },
            Err(err) => items.push(DoctorItem {
                label: "bridge.lock",
                status: CheckStatus::Warn,
                detail: format!("unreadable: {err}"),
                required: false,
                install_hints: None,
                action_hint: Some("check file permissions or run 'awarec lock'".to_string()),
            }),
        }
    } else {
        items.push(DoctorItem {
            label: "bridge.lock",
            status: CheckStatus::Warn,
            detail: "missing in current directory".to_string(),
            required: false,
            install_hints: None,
            action_hint: Some(
                "run 'awarec lock' (if os_bridge/ exists) or 'awarec init'".to_string(),
            ),
        });
    }

    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_dependency_report_formats_dnf_apt_and_mingw_hints() {
        let report = DoctorReport {
            toolchain: vec![
                DoctorItem {
                    label: "C compiler",
                    status: CheckStatus::Fail,
                    detail: "neither 'gcc' nor 'clang' found on PATH".to_string(),
                    required: true,
                    install_hints: Some(HINTS_CC),
                    action_hint: None,
                },
                DoctorItem {
                    label: "pkg-config",
                    status: CheckStatus::Warn,
                    detail: "not found".to_string(),
                    required: false,
                    install_hints: Some(HINTS_PKG_CONFIG),
                    action_hint: None,
                },
                DoctorItem {
                    label: "SDL3",
                    status: CheckStatus::Fail,
                    detail: "not found".to_string(),
                    required: true,
                    install_hints: Some(HINTS_SDL3),
                    action_hint: None,
                },
                DoctorItem {
                    label: "OpenGL dev",
                    status: CheckStatus::Warn,
                    detail: "not found".to_string(),
                    required: false,
                    install_hints: Some(HINTS_OPENGL),
                    action_hint: None,
                },
                DoctorItem {
                    label: "Vulkan dev",
                    status: CheckStatus::Warn,
                    detail: "not found".to_string(),
                    required: false,
                    install_hints: Some(HINTS_VULKAN),
                    action_hint: None,
                },
            ],
            project: vec![DoctorItem {
                label: "workspace",
                status: CheckStatus::Info,
                detail: "no Aware project detected in current directory".to_string(),
                required: false,
                install_hints: None,
                action_hint: Some("run 'awarec init'".to_string()),
            }],
        };

        assert!(report.has_required_failures());
        let text = report.format();
        assert!(text.contains("[FAIL] C compiler"));
        assert!(text.contains("sudo dnf install gcc"));
        assert!(text.contains("sudo apt install build-essential"));
        assert!(text.contains("mingw-w64-ucrt-x86_64-gcc"));
        assert!(text.contains("sudo dnf install pkgconf-pkg-config"));
        assert!(text.contains("sudo apt install pkg-config"));
        assert!(text.contains("sudo dnf install SDL3-devel"));
        assert!(text.contains("sudo apt install libsdl3-dev"));
        assert!(text.contains("mingw-w64-ucrt-x86_64-sdl3"));
        assert!(text.contains("sudo dnf install mesa-libGL-devel"));
        assert!(text.contains("sudo apt install libgl-dev"));
        assert!(text.contains("sudo dnf install vulkan-headers vulkan-loader-devel"));
        assert!(text.contains("sudo apt install libvulkan-dev"));
        assert!(text.contains("mingw-w64-ucrt-x86_64-vulkan-headers"));
        assert!(text.contains("Result: missing required toolchain dependency"));
    }

    #[test]
    fn project_status_reports_empty_dir_and_tampered_lock() {
        let dir = env::temp_dir().join(format!("awarec_doctor_unit_{}", process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let empty_items = check_project_status(&dir);
        assert_eq!(empty_items.len(), 1);
        assert_eq!(empty_items[0].status, CheckStatus::Info);

        fs::create_dir_all(dir.join("os_bridge")).unwrap();
        fs::write(dir.join("os_bridge/io.aware"), "fn os_log() {}\n").unwrap();
        fs::write(
            dir.join("bridge.lock"),
            "file os_bridge/io.aware sha256=0000000000000000000000000000000000000000000000000000000000000000\n",
        )
        .unwrap();

        let proj_items = check_project_status(&dir);
        assert_eq!(proj_items.len(), 2);
        assert_eq!(proj_items[0].status, CheckStatus::Pass);
        assert_eq!(proj_items[1].status, CheckStatus::Warn);
        assert!(proj_items[1].detail.contains("hash mismatch"));

        let _ = fs::remove_dir_all(&dir);
    }
}
