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
    let vendor_root = manifest_dir.join("vendor").join("moonlight-common-c");
    let ml_src = vendor_root.join("src");
    let enet_dir = vendor_root.join("enet");
    let enet_inc = enet_dir.join("include");
    let nanors_dir = vendor_root.join("nanors");
    let nanors_deps = nanors_dir.join("deps");
    let nanors_obl = nanors_deps.join("obl");
    let csrc_dir = manifest_dir.join("csrc");

    println!("cargo:rerun-if-changed={}", csrc_dir.display());
    println!("cargo:rerun-if-changed={}", ml_src.display());

    // 1. Compile ENet static library (Windows backend: win32.c, exclude unix.c)
    let mut enet_build = cc::Build::new();
    let enet_files = collect_c_files(&enet_dir, &["unix.c"]);
    enet_build
        .files(&enet_files)
        .include(&enet_inc)
        .define("HAS_SOCKLEN_T", "1")
        .define("HAS_GETADDRINFO", "1")
        .define("HAS_GETNAMEINFO", "1")
        .define("HAS_INET_PTON", "1")
        .define("HAS_INET_NTOP", "1")
        .define("HAS_QOS_FLOWID", "1")
        .define("HAS_PQOS_FLOWID", "1")
        .define("_WIN32_WINNT", "0x0A00")
        .define("WIN32_LEAN_AND_MEAN", None)
        .warnings(false);
    enet_build.compile("moonlight_enet");

    // 2. Compile moonlight-common-c + nanors + Windows CNG PlatformCrypto + log trampoline
    let mut ml_build = cc::Build::new();
    let ml_files = collect_c_files(&ml_src, &["PlatformCrypto.c"]);

    ml_build
        .files(&ml_files)
        .file(nanors_dir.join("rs.c"))
        .file(nanors_obl.join("oblas_common.c"))
        .file(nanors_obl.join("oblas_lite.c"))
        .file(csrc_dir.join("platform_crypto_win.c"))
        .file(csrc_dir.join("limelight_bridge.c"))
        .include(&ml_src)
        .include(&enet_inc)
        .include(&nanors_dir)
        .include(&nanors_deps)
        .include(&nanors_obl)
        .define("HAS_SOCKLEN_T", "1")
        .define("NDEBUG", None)
        .define("_WIN32_WINNT", "0x0A00")
        .define("WIN32_LEAN_AND_MEAN", None)
        .flag_if_supported("-std=c11")
        .warnings(false);
    ml_build.compile("moonlight_common_c");

    // Link required Windows system libraries
    println!("cargo:rustc-link-lib=ws2_32");
    println!("cargo:rustc-link-lib=winmm");
    println!("cargo:rustc-link-lib=bcrypt");
    println!("cargo:rustc-link-lib=iphlpapi");
}
