//! For Windows: puts the icons, the version and the manifest into the two programs.

use std::{env, fs, path::Path, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=res");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let here = env::var("CARGO_MANIFEST_DIR").unwrap();
    let out = env::var("OUT_DIR").unwrap();
    // The feeder's version, as its installer has it.
    let iss = Path::new(&here).join("../windows/installer/feeder.iss");
    println!("cargo:rerun-if-changed={}", iss.display());
    let version = fs::read_to_string(&iss)
        .ok()
        .and_then(|s| {
            let v = s.split_once("#define AppVersion \"")?.1.split('"').next()?;
            Some(v.to_owned())
        })
        .unwrap_or_else(|| env::var("CARGO_PKG_VERSION").unwrap());
    // Windows takes four numbers: "0.1.0-alpha" is 0,1,0,0.
    let plain = version.split('-').next().unwrap_or_default();
    let numbers = plain.replace('.', ",") + ",0";
    for (bin, about) in [
        ("OceaniaFeederTray", "Oceania Feeder"),
        ("oceania-feeder", "Oceania Feeder service"),
    ] {
        let icons = if bin == "OceaniaFeederTray" {
            "1 ICON \"app.ico\"\n2 ICON \"green.ico\"\n3 ICON \"amber.ico\"\n4 ICON \"red.ico\"\n1 24 \"tray.manifest\"\n"
        } else {
            "1 ICON \"app.ico\"\n"
        };
        let rc = format!(
            r#"{icons}1 VERSIONINFO
FILEVERSION {numbers}
PRODUCTVERSION {numbers}
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "CompanyName", "oceania.watch"
      VALUE "FileDescription", "{about}"
      VALUE "FileVersion", "{version}"
      VALUE "OriginalFilename", "{bin}.exe"
      VALUE "ProductName", "Oceania Feeder"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
        );
        let (from, to) = (format!("{out}/{bin}.rc"), format!("{out}/{bin}.res.o"));
        fs::write(&from, rc).unwrap();
        let done = Command::new("x86_64-w64-mingw32-windres")
            .args(["-I", &format!("{here}/res"), "-O", "coff", &from, &to])
            .status()
            .expect("windres (binutils-mingw-w64-x86-64) runs");
        assert!(done.success(), "windres failed");
        println!("cargo:rustc-link-arg-bin={bin}={to}");
    }
}
