fn main() {
    // SAFETY: the build script is single-threaded.
    unsafe { std::env::set_var("PROTOC", protoc_bin_vendored::protoc_bin_path().unwrap()) };
    tonic_prost_build::configure()
        .build_server(false)
        .bytes(".")
        .compile_protos(&["proto/emulator.proto", "proto/idb.proto"], &["proto"])
        .unwrap();
    println!("cargo:rerun-if-changed=proto");
}
