//! Win7 release links: VC-LTL5 replaces the UCRT import libraries, YY-Thunks supplies the
//! Windows 8+ APIs the CRT calls.  Opt-in with `STRATA_WIN7_LTL=1` (set by `tools/build-shell.ps1 -Win7`),
//! so an ordinary developer build stays a normal modern-CRT build.

use std::path::{Path, PathBuf};
use std::process::Command;

/// `cl.exe` for the host: the one on PATH, or the one under a Visual Studio 2019 or 2022 install.
/// The Win7 shell builds on hosted runners (VS2022 image) as well as on the VS2019 build machine;
/// this one C file (the combase thunk) compiles with either toolset.
fn find_cl() -> Option<PathBuf> {
    if let Ok(cc) = std::env::var("CC")
        && Path::new(&cc).is_file()
    {
        return Some(PathBuf::from(cc));
    }
    if let Some(from_path) = std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths).find_map(|dir| {
            let candidate = dir.join("cl.exe");
            candidate.is_file().then_some(candidate)
        })
    }) {
        return Some(from_path);
    }
    let edition = ["BuildTools", "Community", "Professional", "Enterprise"];
    for root in [
        PathBuf::from(r"C:\Program Files (x86)\Microsoft Visual Studio\2019"),
        PathBuf::from(r"C:\Program Files\Microsoft Visual Studio\2019"),
        PathBuf::from(r"C:\Program Files\Microsoft Visual Studio\2022"),
        PathBuf::from(r"C:\Program Files (x86)\Microsoft Visual Studio\2022"),
    ] {
        for edition in edition {
            let msvc = root.join(edition).join("VC").join("Tools").join("MSVC");
            let Ok(entries) = std::fs::read_dir(&msvc) else { continue };
            for entry in entries.flatten() {
                let candidate = entry
                    .path()
                    .join("bin")
                    .join("Hostx64")
                    .join("x64")
                    .join("cl.exe");
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=STRATA_WIN7_LTL");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    if std::env::var("STRATA_WIN7_LTL").as_deref() != Ok("1") {
        return;
    }
    // shell/crates/strata-server → <project>/assets/win7
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..");
    let vc_ltl = root.join("assets").join("win7").join("vc-ltl").join("x64");
    let yy_obj = root
        .join("assets")
        .join("win7")
        .join("yy-thunks")
        .join("YY_Thunks_for_Win7.obj");
    if !vc_ltl.is_dir() || !yy_obj.is_file() {
        println!(
            "cargo:warning=STRATA_WIN7_LTL=1 but assets/win7 is missing; linking with the modern CRT"
        );
        return;
    }
    // The CRT libraries and the thunk object are link-time inputs cargo never reads: a bump under
    // assets/win7 has to re-run this script so the crate relinks against the pinned version.
    println!("cargo:rerun-if-changed={}", yy_obj.display());
    for lib in ["libucrt.lib", "libvcruntime.lib", "ucrt.lib", "vcruntime.lib"] {
        println!("cargo:rerun-if-changed={}", vc_ltl.join(lib).display());
    }
    println!("cargo:rustc-link-search=native={}", vc_ltl.display());
    println!("cargo:rustc-link-arg=/NODEFAULTLIB:kernel32.lib");
    println!("cargo:rustc-link-arg={}", yy_obj.display());
    println!("cargo:rustc-link-arg=kernel32.lib");

    // combase.dll does not exist on Windows 7, and the `windows` crate (through sysinfo) asks for
    // CoTaskMemAlloc from it.  `win7/combase_thunks.c` defines the import thunk itself and resolves
    // the function from ole32.dll, which has it on 6.1 and forwards it on newer systems; the linker
    // then never pulls the combase import.  tools/win7_audit.py checks the import table afterwards.
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("win7")
        .join("combase_thunks.c");
    println!("cargo:rerun-if-changed={}", src.display());
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap_or_else(|_| ".".into()));
    match find_cl() {
        None => println!(
            "cargo:warning=cl.exe not found; the exe keeps its combase.dll import and will not load \
             on Windows 7"
        ),
        Some(cl) => {
            let obj = out_dir.join("combase_thunks.obj");
            let status = Command::new(&cl)
                .args(["/nologo", "/c", "/W3", "/Gs0"])
                .arg(format!("/Fo{}", obj.display()))
                .arg(&src)
                .status();
            match status {
                Ok(s) if s.success() => println!("cargo:rustc-link-arg={}", obj.display()),
                other => println!(
                    "cargo:warning=compiling {} with {} failed ({:?}); the exe keeps its \
                     combase.dll import",
                    src.display(),
                    cl.display(),
                    other
                ),
            }
        }
    }
}
