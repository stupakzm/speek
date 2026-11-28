use std::path::PathBuf;

fn main() {
    // libvosk.so lives in <workspace>/vendor; make it findable at link time
    // and at run time (rpath) without LD_LIBRARY_PATH.
    let vendor = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../vendor");
    let vendor = vendor.canonicalize().expect("vendor/ directory with libvosk.so");
    println!("cargo:rustc-link-search=native={}", vendor.display());
    // Installed layout first (<prefix>/bin/speekd, <prefix>/lib/speek/libvosk.so),
    // then the checkout, so a development build runs from target/ unchanged.
    println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN/../lib/speek");
    println!("cargo:rustc-link-arg=-Wl,-rpath,{}", vendor.display());
    println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN");
    // The static sherpa-onnx/ONNX Runtime copies of libraries that libvosk.so
    // also bundles (OpenFst, ...) must not be exported from the executable, or
    // libvosk's weak C++ symbols bind to them and the process crashes at load.
    let map = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("exports.map");
    println!("cargo:rustc-link-arg-bins=-Wl,--version-script={}", map.display());
    println!("cargo:rerun-if-changed=exports.map");
    println!("cargo:rerun-if-changed=../../vendor/libvosk.so");
}
