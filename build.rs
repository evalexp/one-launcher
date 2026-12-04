fn main() {
    println!("cargo:rerun-if-changed=assets/app.ico");
    println!("cargo:rerun-if-changed=build.rs");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".to_string());
    let numeric_version = numeric_version(&version);

    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/app.ico")
        .set("ProductName", "OneLauncher")
        .set("FileDescription", "OneLauncher 快速启动器")
        .set("OriginalFilename", "one-launcher.exe")
        .set("InternalName", "one-launcher")
        .set("FileVersion", &version)
        .set("ProductVersion", &version)
        .set_language(0x0804);

    res.set_version_info(winresource::VersionInfo::FILEVERSION, numeric_version);
    res.set_version_info(winresource::VersionInfo::PRODUCTVERSION, numeric_version);

    if let Err(err) = res.compile() {
        // 资源编译失败不应阻断构建，但要让用户知道 exe 将缺少图标与版本信息
        println!("cargo:warning=嵌入 Windows 资源失败（exe 将缺少图标）: {err}");
    }
}

/// 将 "0.1.1" 之类的语义化版本转换为 VERSIONINFO 需要的 4 段 16 位整数。
fn numeric_version(version: &str) -> u64 {
    let mut parts = version.split('.').map(|part| {
        part.chars()
            .take_while(|c| c.is_ascii_digit())
            .collect::<String>()
            .parse::<u64>()
            .unwrap_or(0)
            & 0xFFFF
    });

    let major = parts.next().unwrap_or(0);
    let minor = parts.next().unwrap_or(0);
    let patch = parts.next().unwrap_or(0);
    let build = parts.next().unwrap_or(0);

    (major << 48) | (minor << 32) | (patch << 16) | build
}
