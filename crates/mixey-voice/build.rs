fn main() {
    println!("cargo::rerun-if-changed=shim/stretch_shim.cpp");
    println!("cargo::rerun-if-changed=vendor/signalsmith-stretch/signalsmith-stretch.h");

    let mut build = cc::Build::new();
    build
        .cpp(true)
        .file("shim/stretch_shim.cpp")
        .include("vendor")
        .include("vendor/signalsmith-linear/include")
        .warnings(false);
    if build.get_compiler().is_like_msvc() {
        build.flag("/std:c++14").flag("/EHsc");
    } else {
        build.flag("-std=c++14");
    }
    // The DSP is the hot path even in debug builds; keep it optimised.
    build.opt_level(2);
    build.compile("mixey_stretch_shim");
}
