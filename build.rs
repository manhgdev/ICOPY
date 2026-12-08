use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=assets/icons/icopy.rc");
    println!("cargo:rerun-if-changed=assets/icons/icopy.ico");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let rc_path = PathBuf::from("assets/icons/icopy.rc");
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();

    if target_env == "msvc" {
        let res_path = out_dir.join("icopy.res");
        let status = Command::new("rc.exe")
            .args(["/nologo", "/fo"])
            .arg(&res_path)
            .arg(&rc_path)
            .status();
        if let Ok(s) = status {
            if s.success() {
                println!("cargo:rustc-link-arg={}", res_path.display());
            }
        }
    } else {
        let obj_path = out_dir.join("icopy_rc.o");
        for tool in ["windres", "x86_64-w64-mingw32-windres"] {
            let status = Command::new(tool)
                .args(["-i"])
                .arg(&rc_path)
                .args(["-o"])
                .arg(&obj_path)
                .status();
            if let Ok(s) = status {
                if s.success() {
                    println!("cargo:rustc-link-arg={}", obj_path.display());
                    break;
                }
            }
        }
    }
}
