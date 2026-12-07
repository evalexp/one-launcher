use one_launcher::ui::icon_extractor::extract_icon_sync;

#[test]
fn test_icon_extraction_for_system_app() {
    let explorer_path = r"C:\Windows\explorer.exe";
    let icon = extract_icon_sync(explorer_path, 32);
    assert!(
        icon.is_some(),
        "应能成功提取 Windows 资源管理器 (explorer.exe) 的图标"
    );

    // 空引用返回 None
    assert!(extract_icon_sync("", 32).is_none());

    // 再次提取（独立路径，验证可重复调用）
    assert!(extract_icon_sync(explorer_path, 32).is_some());
}

#[test]
fn test_uwp_icon_extraction() {
    // Windows Calculator UWP
    let calc_path = r"shell:AppsFolder\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App";
    let icon = extract_icon_sync(calc_path, 32);
    assert!(
        icon.is_some(),
        "应能成功提取 UWP 应用 (计算器) 的 32x32 图标"
    );
}

#[test]
fn test_large_size_extraction() {
    // 高 DPI 需要更大尺寸时走 Shell 图像工厂
    let explorer_path = r"C:\Windows\explorer.exe";
    assert!(
        extract_icon_sync(explorer_path, 64).is_some(),
        "64px 档位应能取到图标"
    );
}

#[test]
fn test_preset_icons_decode() {
    for preset in ["folder", "file", "error", "success", "warn", "info"] {
        assert!(
            extract_icon_sync(preset, 32).is_some(),
            "内置预设图标 {preset} 应能解码"
        );
    }
    // 别名归一
    assert!(extract_icon_sync("dir", 32).is_some());
    assert!(extract_icon_sync("ok", 32).is_some());
}
