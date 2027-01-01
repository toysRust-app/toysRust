//! Puts the icon, the version and the manifest in the program, with the resource compiler of LLVM-MinGW,
//! and packs the tables of languages (`assets/lang`, and of `assets/strings` the keys the code uses).
use std::{env, fs, path::Path, process::Command};

#[path = "src/res_keys.rs"]
mod res_keys;

fn main() {
    println!("cargo::rerun-if-changed=assets");
    println!("cargo::rerun-if-changed=src");
    let dir = env::var("OUT_DIR").unwrap();
    for code in ["fr", "de", "it", "pt", "ja", "zh", "ru", "pl", "tr", "ko", "uk", "nl", "tw", "ar"] {
        let text = fs::read(format!("assets/lang/{code}.json")).unwrap_or_else(|_| b"{}".to_vec());
        fs::write(format!("{dir}/{code}.json.z"), miniz_oxide::deflate::compress_to_vec(&text, 10)).unwrap();
    }
    // PowerToys' own texts, by the name of the resource: all of them would make the program much bigger.
    let used = res_keys::used(Path::new("."));
    for code in ["en", "es", "fr", "de", "it", "pt", "ja", "zh", "ru", "pl", "tr", "ko", "uk", "nl", "tw", "ar"] {
        let text = fs::read_to_string(format!("assets/strings/{code}.json")).unwrap_or_else(|_| "{}".into());
        let all: serde_json::Map<String, serde_json::Value> = serde_json::from_str(text.trim_start_matches('\u{feff}')).unwrap();
        let kept: serde_json::Map<_, _> = all.into_iter().filter(|(key, _)| used.contains(key)).collect();
        let text = serde_json::to_vec(&kept).unwrap();
        fs::write(format!("{dir}/res-{code}.json.z"), miniz_oxide::deflate::compress_to_vec(&text, 10)).unwrap();
    }
    // The shortcuts of each program for Shortcut Guide.
    let guides: serde_json::Map<_, _> = fs::read_dir("assets/shortcuts").unwrap().map(|f| f.unwrap()).map(|f| (f.file_name().into_string().unwrap(), fs::read_to_string(f.path()).unwrap().into())).collect();
    fs::write(format!("{dir}/shortcuts.json.z"), miniz_oxide::deflate::compress_to_vec(&serde_json::to_vec(&guides).unwrap(), 10)).unwrap();
    // A release carries the Explorer DLL inside the program (see README): `TOYSRUST_EXPLORER_DLL` names it.
    println!("cargo::rerun-if-env-changed=TOYSRUST_EXPLORER_DLL");
    println!("cargo::rustc-check-cfg=cfg(embedded_dll)");
    if let Ok(dll) = env::var("TOYSRUST_EXPLORER_DLL") {
        println!("cargo::rerun-if-changed={dll}");
        let bytes = fs::read(&dll).unwrap_or_else(|e| panic!("TOYSRUST_EXPLORER_DLL {dll}: {e}"));
        fs::write(format!("{dir}/explorer.dll.z"), miniz_oxide::deflate::compress_to_vec(&bytes, 10)).unwrap();
        println!("cargo::rustc-cfg=embedded_dll");
    }
    // And what runs the community plugins of PowerToys Run: the folder where `plugins/Host` was built for this processor.
    println!("cargo::rerun-if-env-changed=TOYSRUST_PLUGINS_DIR");
    println!("cargo::rustc-check-cfg=cfg(embedded_plugins)");
    if let Ok(from) = env::var("TOYSRUST_PLUGINS_DIR") {
        println!("cargo::rerun-if-changed={from}");
        let mut files: Vec<_> = fs::read_dir(&from).unwrap_or_else(|e| panic!("TOYSRUST_PLUGINS_DIR {from}: {e}")).map(|f| f.unwrap().path()).collect();
        let arch = if env::var("CARGO_CFG_TARGET_ARCH").unwrap() == "aarch64" { "arm64" } else { "x64" };
        files.push(Path::new(&from).join(format!("runtimes/win-{arch}/native/e_sqlite3.dll")));
        files.sort();
        let mut all = vec![];
        for path in files {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            // The big one is fetched from Microsoft, only for whom has plugins.
            if name != "Microsoft.Windows.SDK.NET.dll" && (name.ends_with(".dll") || name.ends_with(".runtimeconfig.json")) {
                let data = fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
                for part in [name.as_bytes(), &data] {
                    all.extend((part.len() as u32).to_le_bytes());
                    all.extend(part);
                }
            }
        }
        fs::write(format!("{dir}/plugins.z"), miniz_oxide::deflate::compress_to_vec(&all, 10)).unwrap();
        println!("cargo::rustc-cfg=embedded_plugins");
    }
    let out = format!("{dir}/toysrust.o");
    // The version Windows shows is the one in Cargo.toml.
    let version = env::var("CARGO_PKG_VERSION").unwrap();
    let numbers = format!("VER_NUM={},0", version.split('-').next().unwrap().replace('.', ","));
    let text = format!("VER_STR=\\\"{version}\\\"");
    // The one for the target: plain `windres` makes objects for this computer.
    let windres = format!("{}-w64-mingw32-windres", env::var("CARGO_CFG_TARGET_ARCH").unwrap());
    let done = Command::new(windres).args(["-I", "assets", "-D", &numbers, "-D", &text, "assets/toysrust.rc", "-O", "coff", "-o", &out]).status();
    assert!(done.is_ok_and(|s| s.success()), "windres failed: run `. ./env.sh` first (see README)");
    println!("cargo::rustc-link-arg={out}");
}
