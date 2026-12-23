//! Gives the Windows program its icon, version and manifest.

use std::path::Path;

/// gpui brings this along, but only when the build itself runs on Windows. Without it, Windows
/// loads an old `comctl32.dll` that lacks `TaskDialogIndirect`, and the program does not start.
const MANIFEST: &str = r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0" xmlns:asmv3="urn:schemas-microsoft-com:asm.v3">
  <asmv3:application>
    <asmv3:windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
    </asmv3:windowsSettings>
  </asmv3:application>
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" />
    </dependentAssembly>
  </dependency>
</assembly>
"#;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=resources/mirage.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = std::env::var("OUT_DIR").expect("cargo sets OUT_DIR");
    let out = Path::new(&out);
    // Resource scripts read backslashes as escapes.
    let quoted = |path: &Path| path.display().to_string().replace('\\', "/");
    let root = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
    let icon = quoted(&Path::new(&root).join("resources/mirage.ico"));
    let version = env!("CARGO_PKG_VERSION");
    let numbers = format!("{},0", version.replace('.', ","));
    // gpui looks for the window icon under the number 1.
    let mut script = format!(
        r#"1 ICON "{icon}"
1 VERSIONINFO
FILEVERSION {numbers}
PRODUCTVERSION {numbers}
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "FileDescription", "Mirage"
      VALUE "FileVersion", "{version}"
      VALUE "ProductName", "Mirage"
      VALUE "ProductVersion", "{version}"
      VALUE "OriginalFilename", "Mirage.exe"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    );
    if !cfg!(windows) {
        let manifest = out.join("mirage.manifest");
        std::fs::write(&manifest, MANIFEST).expect("write the manifest");
        script.push_str(&format!("1 24 \"{}\"\n", quoted(&manifest)));
    }
    let file = out.join("mirage.rc");
    std::fs::write(&file, script).expect("write the resource script");
    embed_resource::compile(&file, embed_resource::NONE)
        .manifest_required()
        .expect("compile the Windows resources");
}
