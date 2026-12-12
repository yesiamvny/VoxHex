// Embeds app.manifest into the exe.
//
// Rust's default linker (mingw) ships no manifest, so Windows treats VoxHex as
// a Vista-era binary: no per-monitor DPI, no long paths, and WebView2 takes its
// legacy host paths. windres (part of the same mingw toolchain) is used to turn
// the manifest into a resource object; if it is missing the build still works,
// it just goes back to the manifest-less behaviour.

use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=dist/VoxHex.ico");

    let out = std::env::var("OUT_DIR").unwrap();
    let obj = format!("{out}\\app_manifest.o");

    let windres = Command::new("windres")
        .arg("--input=app.rc")
        .arg(format!("--output={obj}"))
        .status();

    match windres {
        Ok(s) if s.success() => {
            println!("cargo:rustc-link-arg={obj}");
        }
        other => {
            println!(
                "cargo:warning=windres not usable ({other:?}); building without app.manifest"
            );
        }
    }
}
