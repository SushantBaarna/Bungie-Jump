use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

fn find_rc_exe(arch: &str) -> Option<PathBuf> {
    if let Ok(path) = env::var("RC_EXE") {
        let p = PathBuf::from(path);
        if p.is_file() {
            return Some(p);
        }
    }
    if Command::new("rc.exe")
        .arg("/?")
        .output()
        .map(|o| !o.stdout.is_empty() || !o.stderr.is_empty())
        .unwrap_or(false)
    {
        return Some(PathBuf::from("rc.exe"));
    }

    let sdk_arch = match arch {
        "aarch64" => "arm64",
        "x86" => "x86",
        _ => "x64",
    };
    let mut roots = Vec::new();
    for key in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Ok(val) = env::var(key) {
            roots.push(PathBuf::from(val).join(r"Windows Kits\10\bin"));
        }
    }
    roots.push(PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin"));

    let mut versions: Vec<PathBuf> = Vec::new();
    for root in roots {
        if let Ok(entries) = fs::read_dir(&root) {
            for entry in entries.flatten() {
                let candidate = entry.path().join(sdk_arch).join("rc.exe");
                if candidate.is_file() {
                    versions.push(candidate);
                }
            }
        }
        let direct = root.join(sdk_arch).join("rc.exe");
        if direct.is_file() {
            versions.push(direct);
        }
    }
    versions.sort();
    versions.pop()
}

fn main() {
    println!("cargo:rerun-if-changed=assets/app-icon.ico");
    println!("cargo:rerun-if-changed=assets/app-icon.png");
    println!("cargo:rerun-if-changed=assets/agent-cursor.png");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }

    let ico_src = Path::new("assets/app-icon.ico");
    if !ico_src.is_file() {
        return;
    }

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR not set"));
    let ico_dst = out_dir.join("app-icon.ico");
    fs::copy(ico_src, &ico_dst).expect("copy app-icon.ico to OUT_DIR");

    let rc_path = out_dir.join("app-icon.rc");
    fs::write(&rc_path, "1 ICON \"app-icon.ico\"\r\n").expect("write app-icon.rc");

    let res_path = out_dir.join("app-icon.res");
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_else(|_| "x86_64".into());
    let Some(rc_exe) = find_rc_exe(&arch) else {
        println!("cargo:warning=rc.exe not found; skipping Windows EXE icon embedding");
        return;
    };

    let status = Command::new(&rc_exe)
        .current_dir(&out_dir)
        .args(["/nologo", "/fo", "app-icon.res", "app-icon.rc"])
        .status()
        .expect("failed to invoke rc.exe");
    assert!(status.success(), "rc.exe failed to compile app-icon.rc");

    println!("cargo:rustc-link-arg-bin=bungie-jump={}", res_path.display());
}
