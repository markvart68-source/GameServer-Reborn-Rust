fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Použij vendored protoc, ať build nezávisí na systémové instalaci.
    let protoc = protoc_bin_vendored::protoc_bin_path()?;
    // SAFETY: build script je jednovláknový, proměnná se nastavuje před
    // spuštěním prost-build a nikdo jiný ji souběžně nečte.
    unsafe { std::env::set_var("PROTOC", protoc) };

    // Descriptor set pro prost-reflect (admin inspectLand převádí
    // LandMessage na JSON jako protobufjs toObject v originálu).
    let out_dir = std::env::var("OUT_DIR")?;
    let mut config = prost_build::Config::new();
    config.file_descriptor_set_path(std::path::Path::new(&out_dir).join("descriptor.bin"));
    config.compile_protos(&["proto/TappedOut.proto"], &["proto/"])?;
    println!("cargo:rerun-if-changed=proto/TappedOut.proto");
    Ok(())
}
