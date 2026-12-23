use std::path::PathBuf;

// Minimální base64 dekodér, ať build nepotřebuje další závislosti.
// Ikona je v repozitáři jako text (assets/donut.ico.b64), aby šla
// nahrát přes textový snapshot push na GitHub.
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

fn main() {
    // Ikona čokoládového donutu + verze se vkládají jen do Windows buildu.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
        let icon = base64_decode(include_str!("assets/donut.ico.b64"));
        let icon_path = out_dir.join("donut.ico");
        std::fs::write(&icon_path, icon).expect("zápis donut.ico");

        let rc_template = std::fs::read_to_string("assets/launcher.rc").expect("launcher.rc");
        let rc = rc_template.replace(
            "\"donut.ico\"",
            &format!("\"{}\"", icon_path.display().to_string().replace('\\', "/")),
        );
        let rc_path = out_dir.join("launcher.rc");
        std::fs::write(&rc_path, rc).expect("zápis launcher.rc");

        embed_resource::compile(&rc_path, embed_resource::NONE)
            .manifest_optional()
            .unwrap();
    }
    println!("cargo:rerun-if-changed=assets/launcher.rc");
    println!("cargo:rerun-if-changed=assets/donut.ico.b64");
}
