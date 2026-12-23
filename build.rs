const PROTOS: [&str; 2] = ["proto/emulator.proto", "proto/idb.proto"];

fn main() {
    // SAFETY: the build script is single-threaded.
    unsafe { std::env::set_var("PROTOC", protoc_bin_vendored::protoc_bin_path().unwrap()) };
    tonic_prost_build::configure().build_server(false).bytes(".").compile_protos(&PROTOS, &["proto"]).unwrap();

    // Only the tests include these, to stand in for devices.
    let servers = std::path::Path::new(&std::env::var_os("OUT_DIR").unwrap()).join("servers");
    std::fs::create_dir_all(&servers).unwrap();
    tonic_prost_build::configure().build_client(false).bytes(".").out_dir(servers).compile_protos(&PROTOS, &["proto"]).unwrap();
    println!("cargo:rerun-if-changed=proto");
}
