//! Build script for `echo-ui` (`echo-chat` desktop binary).
//!
//! On Windows targets, embeds `assets/echo-icon.ico` as the Win32 `IDI_ICON1` application icon
//! resource (`1 ICON ...`) so Windows Explorer, desktop shortcuts, taskbar pinning, and Alt+Tab
//! show the native Echo Chat logo without requiring any external build-dependencies.

#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/echo-icon.ico");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let Ok(manifest_dir) = env::var("CARGO_MANIFEST_DIR") else {
        return;
    };
    let Ok(out_dir) = env::var("OUT_DIR") else {
        return;
    };

    let ico_path = Path::new(&manifest_dir).join("assets").join("echo-icon.ico");
    if !ico_path.is_file() {
        println!("cargo:warning=echo-icon.ico not found; skipping Windows icon embedding");
        return;
    }

    let out_dir_path = PathBuf::from(&out_dir);
    let rc_path = out_dir_path.join("echo-icon.rc");
    let res_path = out_dir_path.join("echo-icon.res");

    // Escape backslashes for Windows RC syntax (`1 ICON "C:\\...\\echo-icon.ico"`).
    let escaped_ico = ico_path.to_string_lossy().replace('\\', "\\\\");
    let rc_content = format!("1 ICON \"{escaped_ico}\"\n");
    if fs::write(&rc_path, rc_content).is_err() {
        println!("cargo:warning=failed to write echo-icon.rc; skipping Windows icon embedding");
        return;
    }

    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_env == "gnu" {
        let obj_path = out_dir_path.join("echo-icon.o");
        let status = Command::new("windres")
            .arg(&rc_path)
            .arg("-O")
            .arg("coff")
            .arg("-o")
            .arg(&obj_path)
            .status();
        if status.is_ok_and(|s| s.success()) {
            println!("cargo:rustc-link-arg-bin=echo-chat={}", obj_path.display());
        }
        return;
    }

    let Some(rc_exe) = find_windows_rc_exe() else {
        println!(
            "cargo:warning=Windows SDK rc.exe not found; echo-chat.exe will build without embedded ICO"
        );
        return;
    };

    let status = Command::new(&rc_exe)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res_path)
        .arg(&rc_path)
        .status();

    if status.is_ok_and(|s| s.success()) && res_path.is_file() {
        println!("cargo:rustc-link-arg-bin=echo-chat={}", res_path.display());
    } else {
        println!(
            "cargo:warning=rc.exe failed to compile echo-icon.rc; skipping Windows icon embedding"
        );
    }
}

fn find_windows_rc_exe() -> Option<PathBuf> {
    // 1. Check if `rc.exe` is already in PATH (e.g., VS Developer Prompt or GitHub Actions).
    if Command::new("rc.exe").arg("/?").output().is_ok() {
        return Some(PathBuf::from("rc.exe"));
    }

    let arch_dir = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        Ok("x86") => "x86",
        _ => "x64",
    };

    let kit_roots = [
        PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin"),
        PathBuf::from(r"C:\Program Files\Windows Kits\10\bin"),
    ];

    let mut candidates: Vec<PathBuf> = Vec::new();
    for root in kit_roots {
        if let Ok(entries) = fs::read_dir(&root) {
            for entry in entries.flatten() {
                let p = entry.path().join(arch_dir).join("rc.exe");
                if p.is_file() {
                    candidates.push(p);
                }
            }
        }
        let direct = root.join(arch_dir).join("rc.exe");
        if direct.is_file() {
            candidates.push(direct);
        }
    }

    // Pick the newest installed Windows SDK version lexicographically.
    candidates.sort();
    candidates.pop()
}
