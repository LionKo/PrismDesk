use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn collect_c_files(dir: &Path, exclude: &[&str]) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let entries = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("failed to read C source dir {}: {e}", dir.display()));
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("c") {
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            if !exclude.contains(&name) {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let workspace_root = manifest_dir
        .parent()
        .expect("core-host must reside inside workspace root");
    let enet_dir = workspace_root
        .join("core-client")
        .join("vendor")
        .join("moonlight-common-c")
        .join("enet");
    let enet_inc = enet_dir.join("include");
    let csrc_dir = manifest_dir.join("csrc");
    let prefix_hdr = csrc_dir.join("host_enet_prefix.h");

    println!("cargo:rerun-if-changed={}", csrc_dir.display());
    println!("cargo:rerun-if-changed={}", enet_dir.display());

    let mut build = cc::Build::new();
    let enet_files = collect_c_files(&enet_dir, &["unix.c"]);
    build
        .files(&enet_files)
        .file(csrc_dir.join("host_enet_bridge.c"))
        .include(&enet_inc)
        .include(&csrc_dir)
        .define("HAS_SOCKLEN_T", "1")
        .define("HAS_GETADDRINFO", "1")
        .define("HAS_GETNAMEINFO", "1")
        .define("HAS_INET_PTON", "1")
        .define("HAS_INET_NTOP", "1")
        .define("HAS_QOS_FLOWID", "1")
        .define("HAS_PQOS_FLOWID", "1")
        .define("_WIN32_WINNT", "0x0A00")
        .define("WIN32_LEAN_AND_MEAN", None)
        .flag("-include")
        .flag(prefix_hdr.to_str().expect("UTF-8 prefix header path"))
        .warnings(false);

    build.compile("prismdesk_host_enet");

    println!("cargo:rustc-link-lib=ws2_32");
    println!("cargo:rustc-link-lib=winmm");
}
