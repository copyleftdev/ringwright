//! Compiles the bridge and links it against OCCT.
//!
//! OCCT comes from `RINGWRIGHT_OCCT_ROOT` (a prefix with `include/` and `lib/`)
//! when that is set, and otherwise from the pinned `occt-sys` source build.

use std::path::PathBuf;

/// Toolkits the bridge needs. They are bundled into this crate's rlib, so the
/// order here does not matter to the linker.
const LIBS: &[&str] = &[
    "TKDESTEP",
    "TKDE",
    "TKXCAF",
    "TKVCAF",
    "TKV3d",
    "TKService",
    "TKHLR",
    "TKCAF",
    "TKLCAF",
    "TKCDF",
    "TKXSBase",
    "TKShHealing",
    "TKMesh",
    "TKOffset",
    "TKFillet",
    "TKBool",
    "TKBO",
    "TKPrim",
    "TKTopAlgo",
    "TKGeomAlgo",
    "TKBRep",
    "TKGeomBase",
    "TKG3d",
    "TKG2d",
    "TKMath",
    "TKernel",
];

fn main() -> Result<(), String> {
    println!("cargo:rerun-if-env-changed=RINGWRIGHT_OCCT_ROOT");
    println!("cargo:rerun-if-changed=cpp/bridge.cpp");
    println!("cargo:rerun-if-changed=cpp/bridge.h");

    let (root, dynamic) = match std::env::var_os("RINGWRIGHT_OCCT_ROOT") {
        Some(r) => (PathBuf::from(r), true),
        None => {
            let root = occt_sys::occt_path();
            if !root.join("lib/libTKernel.a").exists()
                || !root.join("include/Standard_Version.hxx").exists()
            {
                occt_sys::build_occt();
            }
            (root, false)
        }
    };
    let include = ["include", "include/opencascade"]
        .iter()
        .map(|d| root.join(d))
        .find(|d| d.join("Standard_Version.hxx").exists())
        .ok_or_else(|| format!("no OCCT headers under {}", root.display()))?;

    cc::Build::new()
        .cpp(true)
        .std("c++17")
        // OCCT's own headers are not ours to fix: they are system headers.
        .flag(format!("-isystem{}", include.display()))
        .include("cpp")
        .warnings(true)
        .extra_warnings(true)
        .warnings_into_errors(true)
        .file("cpp/bridge.cpp")
        .compile("ringwright_occt_bridge");

    println!("cargo:rustc-link-search=native={}", root.join("lib").display());
    let kind = if dynamic { "dylib" } else { "static" };
    for lib in LIBS {
        println!("cargo:rustc-link-lib={kind}={lib}");
    }
    Ok(())
}
