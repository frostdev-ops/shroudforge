use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

fn main() -> std::io::Result<()> {
    generate_definitions_file()?;
    compile_kiln_guarded_call();

    // does not change unless definitions change, so this may need to be changed in the future
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis();
    println!("cargo:rustc-env=BUILD_ID={now}");

    Ok(())
}

fn generate_definitions_file() -> std::io::Result<()> {
    let definitions_dir = Path::new("lua");

    println!("cargo:rerun-if-changed={}", definitions_dir.display());

    let mut lua_files = Vec::new();

    collect_lua_files(definitions_dir, &mut lua_files)?;

    lua_files.sort();

    for file in &lua_files {
        println!("cargo:rerun-if-changed={}", file.display());
    }

    let mut combined = String::new();

    combined.push_str("--- @meta\n");

    for file in lua_files {
        let content = fs::read_to_string(&file)?;

        if let Some(pos) = content.find('\n') {
            if content[..pos].trim().contains("@meta") {
                combined.push_str(&content[pos + 1..]);
            } else {
                combined.push_str(&content);
            }
        } else {
            combined.push_str(&content);
        }
    }

    let out_dir = env::var("OUT_DIR").unwrap();
    let out_path = Path::new(&out_dir).join("definitions.lua");

    let need_write = match fs::read_to_string(&out_path) {
        Ok(existing) => existing != combined,
        Err(_) => true,
    };

    if need_write {
        std::fs::write(&out_path, combined.as_bytes())?;
    }

    Ok(())
}

fn collect_lua_files(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let p = entry?.path();

        if p.is_dir() {
            collect_lua_files(&p, out)?;
        } else if p.extension().and_then(|s| s.to_str()) == Some("lua")
            && p.components().any(|part| part.as_os_str() == "definitions")
        {
            out.push(p);
        }
    }
    Ok(())
}

/// Kiln layer (native_bridge/kiln_guard_native_call.rs): a mod's native function runs under a structured exception guard,
/// which only C has. Windows targets only; elsewhere the function is called directly. `kiln_guard_test_outer.c` is the
/// tests' outer guard: nothing in the runtime refers to it, so the linker leaves it out of the DLL.
fn compile_kiln_guarded_call() {
    let source = Path::new("native_bridge").join("kiln_guarded_call.c");
    let test_outer = Path::new("native_bridge").join("kiln_guard_test_outer.c");
    println!("cargo:rerun-if-changed={}", source.display());
    println!("cargo:rerun-if-changed={}", test_outer.display());
    println!("cargo:rerun-if-env-changed=SHROUDFORGE_STATIC_CRT");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let msvc = env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    let static_crt = env::var("SHROUDFORGE_STATIC_CRT")
        .is_ok_and(|value| matches!(value.as_str(), "1" | "true" | "yes"))
        || env::var("CARGO_CFG_TARGET_FEATURE")
            .unwrap_or_default()
            .split(',')
            .any(|feature| feature == "crt-static");
    let mut build = cc::Build::new();
    build.file(&source).file(&test_outer);
    if msvc {
        build.static_crt(static_crt);
    }
    build.compile("shroudforge_kiln_guarded_call");
}
