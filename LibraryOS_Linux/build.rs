use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    let manifest_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is not set"));
    let userspace_dir = manifest_dir.join("userspace");
    let source = userspace_dir.join("hello.rs");
    let linker_script = userspace_dir.join("linker.ld");
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR is not set"));
    let output = out_dir.join("init");

    println!("cargo:rerun-if-changed={}", source.display());
    println!("cargo:rerun-if-changed={}", linker_script.display());

    let rustc = env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let status = Command::new(rustc)
        .arg(&source)
        .arg("--target")
        .arg("x86_64-unknown-none")
        .arg("--edition=2021")
        .arg("--crate-name")
        .arg("libraryos_init")
        .arg("-C")
        .arg("panic=abort")
        .arg("-C")
        .arg("opt-level=z")
        .arg("-C")
        .arg("relocation-model=static")
        .arg("-C")
        .arg(format!("link-arg=-T{}", linker_script.display()))
        .arg("-o")
        .arg(&output)
        .status()
        .expect("failed to start RUSTC for userspace/hello.rs");
    if !status.success() {
        panic!("userspace/hello.rs compilation failed: {}", status);
    }

    let build_dir = manifest_dir.join("build");
    fs::create_dir_all(&build_dir).expect("failed to create manifest build directory");
    fs::copy(&output, build_dir.join("init")).expect("failed to copy init into manifest build");
    fs::write(build_dir.join("version.txt"), env!("CARGO_PKG_VERSION"))
        .expect("failed to write version into manifest build");
}
