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
    embed_windows_icon();
    Ok(())
}

// Minimální base64 dekodér (stejný jako v launcher/build.rs).
// Ikona je v repozitáři jako text (launcher/assets/donut.ico.b64),
// aby šla nahrát přes textový snapshot push na GitHub.
fn base64_decode(input: &str) -> Vec<u8> {
    fn value(byte: u8) -> Option<u8> {
        match byte {
            b'A'..=b'Z' => Some(byte - b'A'),
            b'a'..=b'z' => Some(byte - b'a' + 26),
            b'0'..=b'9' => Some(byte - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let mut out = Vec::new();
    let mut buffer: u32 = 0;
    let mut bits = 0;
    for byte in input.bytes() {
        let Some(v) = value(byte) else { continue };
        buffer = (buffer << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    out
}

/// Číselná verze pro VERSIONINFO z CARGO_PKG_VERSION
/// (0.1.0-alpha.14 -> 0,1,0,14).
fn numeric_version(version: &str) -> String {
    let mut parts: Vec<String> = version
        .split(['.', '-'])
        .filter_map(|part| {
            part.chars()
                .filter(|c| c.is_ascii_digit())
                .collect::<String>()
                .parse::<u32>()
                .ok()
                .map(|n| n.to_string())
        })
        .collect();
    parts.resize(4, "0".to_owned());
    parts.truncate(4);
    parts.join(",")
}

/// Donut ikona + verze i do server exe, ne jen do launcheru:
/// uživatel často vidí/spouští přímo project-eden-server.exe
/// a ten dřív žádnou ikonu neměl (generická Windows ikona).
fn embed_windows_icon() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let icon = base64_decode(include_str!("launcher/assets/donut.ico.b64"));
    let icon_path = out_dir.join("donut.ico");
    std::fs::write(&icon_path, icon).expect("zápis donut.ico");
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    let rc = format!(
        r#"1 ICON "{icon}"

#include <winver.h>

VS_VERSION_INFO VERSIONINFO
 FILEVERSION {numeric}
 PRODUCTVERSION {numeric}
 FILEFLAGSMASK 0x3fL
 FILEFLAGS 0x0L
 FILEOS 0x40004L
 FILETYPE 0x1L
 FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904b0"
        BEGIN
            VALUE "CompanyName", "Project Eden"
            VALUE "FileDescription", "Project Eden server"
            VALUE "FileVersion", "{version}"
            VALUE "InternalName", "project-eden-server"
            VALUE "OriginalFilename", "project-eden-server.exe"
            VALUE "ProductName", "Project Eden"
            VALUE "ProductVersion", "{version}"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x409, 1200
    END
END
"#,
        icon = icon_path.display().to_string().replace('\\', "/"),
        numeric = numeric_version(&version),
    );
    let rc_path = out_dir.join("server.rc");
    std::fs::write(&rc_path, rc).expect("zápis server.rc");
    embed_resource::compile(&rc_path, embed_resource::NONE)
        .manifest_optional()
        .unwrap();
    println!("cargo:rerun-if-changed=launcher/assets/donut.ico.b64");
}
