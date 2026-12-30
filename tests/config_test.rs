use one_launcher::config::ConfigManager;
use one_launcher::config::model::AppConfig;
use one_launcher::config::template::default_config_content;
use std::fs;

#[test]
fn test_default_config_template_is_valid() {
    let content = default_config_content();
    let parsed: Result<AppConfig, _> = toml::from_str(content);
    assert!(
        parsed.is_ok(),
        "默认模板必须能够正常解析为 AppConfig: {:?}",
        parsed.err()
    );

    let config = parsed.unwrap();
    assert_eq!(config.general.hotkey, "Alt+Space");
    assert!(config.general.hide_on_blur);
    assert_eq!(config.appearance.width, 680);
    assert!(config.apps.scan_uwp);

    // 验证日志配置
    assert_eq!(config.log.level, "info");
    assert_eq!(config.log.path, "fs:logs/one-launcher.log");

    // 验证默认模板下发时不携带任何插件
    assert!(
        config.plugins.is_empty(),
        "默认配置模板应当不包含任何内置注册的插件"
    );
}

#[test]
fn test_plugin_registration_via_toml() {
    let custom_toml = r#"
    [plugins.everything]
    enabled = true
    prefix = "fs:"
    name = "Everything 全盘搜索"
    path = "plugins/everything"

    [plugins.everything.config]
    max_results = 9

    [plugins.calculator]
    enabled = true
    prefix = "="
    name = "极速计算器"
    path = "plugins/calculator"

    [plugins.calculator.config]
    precision = 6
    "#;
    let config: AppConfig = toml::from_str(custom_toml).unwrap();
    assert!(config.plugins.contains_key("everything"));
    assert_eq!(config.plugins["everything"].prefix, "fs:");
    assert_eq!(
        config.plugins["everything"]
            .config
            .get("max_results")
            .and_then(|v| v.as_integer()),
        Some(9)
    );

    assert!(config.plugins.contains_key("calculator"));
    assert_eq!(config.plugins["calculator"].prefix, "=");
    assert_eq!(
        config.plugins["calculator"]
            .config
            .get("precision")
            .and_then(|v| v.as_integer()),
        Some(6)
    );
}

#[test]
fn test_partial_config_fallback_to_defaults() {
    let partial_toml = r#"
    [general]
    hotkey = "Ctrl+Shift+Space"
    "#;

    let parsed: AppConfig = toml::from_str(partial_toml).expect("应该支持缺省字段回退默认值");
    assert_eq!(parsed.general.hotkey, "Ctrl+Shift+Space");
    // 其他字段应该自动继承默认值
    assert_eq!(parsed.general.max_results, 9);
    assert_eq!(parsed.appearance.width, 680);
    assert!(parsed.plugins.is_empty());
}

#[test]
fn test_manual_reload_config() {
    let temp_dir =
        std::env::temp_dir().join(format!("one_launcher_reload_test_{}", std::process::id()));
    let _ = fs::create_dir_all(&temp_dir);
    let config_path = temp_dir.join("config.toml");

    // 初始写入
    fs::write(&config_path, default_config_content()).unwrap();

    let initial = ConfigManager::read_config_from_file(&config_path).unwrap();
    assert_eq!(initial.general.hotkey, "Alt+Space");

    // 用户在外部编辑器修改后保存
    let modified = r#"
    [general]
    hotkey = "Ctrl+Alt+Space"
    max_results = 12
    "#;
    fs::write(&config_path, modified).unwrap();

    // 手动调用重载
    let reloaded = ConfigManager::read_config_from_file(&config_path).unwrap();
    assert_eq!(reloaded.general.hotkey, "Ctrl+Alt+Space");
    assert_eq!(reloaded.general.max_results, 12);

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_plugin_path_defaults_to_plugins_dir() {
    let toml_str = r#"
    [plugins.my_plugin]
    enabled = true

    [plugins.custom_plugin]
    enabled = true
    path = "custom/path/my_dir"
    "#;

    let config: AppConfig = toml::from_str(toml_str).expect("应当支持省略 path 字段");
    let my_plugin = &config.plugins["my_plugin"];
    assert_eq!(my_plugin.path, None);
    assert_eq!(
        my_plugin.get_path("my_plugin"),
        std::path::PathBuf::from("plugins/my_plugin")
    );

    let custom_plugin = &config.plugins["custom_plugin"];
    assert_eq!(
        custom_plugin.path,
        Some(std::path::PathBuf::from("custom/path/my_dir"))
    );
    assert_eq!(
        custom_plugin.get_path("custom_plugin"),
        std::path::PathBuf::from("custom/path/my_dir")
    );
}

// ============================================================================
// 配置文件版本迁移
// ============================================================================

use one_launcher::config::migration::{self, CONFIG_VERSION};

/// 一份典型的「落后」配置：没有 config_version，没有 auto_start，
/// 缺少 apps/log/network 段，同时带着用户自己的注释、改过的值与自定义插件。
const LEGACY_CONFIG: &str = r#"# 用户自己写的头部注释
[general]
# 用户自定义注释：快捷键
hotkey = "Ctrl+Space"
hide_on_blur = false
clear_on_show = true
max_results = 12
plugin_debounce_ms = 150

[appearance]
width = 720

[plugins.everything]
enabled = true
prefix = "fs:"

[plugins.everything.config]
max_results = 42
"#;

fn migration_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "one_launcher_migration_{}_{}",
        name,
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn test_migration_fills_missing_keys_and_preserves_user_content() {
    let dir = migration_dir("fill");
    let path = dir.join("config.toml");
    fs::write(&path, LEGACY_CONFIG).unwrap();

    let outcome = migration::migrate_if_needed(&path)
        .unwrap()
        .expect("落后的配置应当触发迁移");
    assert!(!outcome.recovered);
    assert!(
        outcome.added.iter().any(|key| key == "general.auto_start"),
        "应当补入 general.auto_start，实际补入: {:?}",
        outcome.added
    );
    assert!(
        outcome
            .added
            .iter()
            .any(|key| key == "network" || key.starts_with("network.")),
        "缺失的整段配置也应补入，实际补入: {:?}",
        outcome.added
    );

    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains(&format!("config_version = \"{CONFIG_VERSION}\"")));
    assert!(text.contains("auto_start = false"));
    assert!(
        text.contains("proxy = \"\""),
        "整段补入时应带上模板里的键值"
    );
    assert!(
        text.contains("HTTP/HTTPS 请求代理地址"),
        "整段补入时应带上模板里的注释"
    );
    assert!(
        text.contains("是否随 Windows 登录自动启动"),
        "补入的配置项应携带模板注释"
    );

    // 用户原有内容一字不动
    assert!(text.contains("# 用户自己写的头部注释"));
    assert!(text.contains("# 用户自定义注释：快捷键"));
    assert!(text.contains("hotkey = \"Ctrl+Space\""));
    assert!(text.contains("width = 720"));
    assert!(text.contains("[plugins.everything]"));
    assert!(text.contains("max_results = 42"));

    // 迁移结果仍然可以正常解析
    let parsed = ConfigManager::read_config_from_file(&path).unwrap();
    assert_eq!(parsed.general.hotkey, "Ctrl+Space");
    assert!(!parsed.general.auto_start);
    assert_eq!(parsed.general.max_results, 12);
    assert_eq!(parsed.appearance.width, 720);
    assert_eq!(
        parsed.plugins["everything"]
            .config
            .get("max_results")
            .and_then(|value| value.as_integer()),
        Some(42)
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_migration_is_idempotent() {
    let dir = migration_dir("idempotent");
    let path = dir.join("config.toml");
    fs::write(&path, LEGACY_CONFIG).unwrap();

    assert!(migration::migrate_if_needed(&path).unwrap().is_some());
    let after_first = fs::read_to_string(&path).unwrap();

    assert!(
        migration::migrate_if_needed(&path).unwrap().is_none(),
        "版本一致后不应再次迁移"
    );
    assert_eq!(
        after_first,
        fs::read_to_string(&path).unwrap(),
        "重复迁移不应改动文件内容"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_migration_skips_newer_config_version() {
    let dir = migration_dir("newer");
    let path = dir.join("config.toml");
    let newer = "config_version = \"99.0.0\"\n\n[general]\nhotkey = \"Alt+Space\"\n";
    fs::write(&path, newer).unwrap();

    assert!(
        migration::migrate_if_needed(&path).unwrap().is_none(),
        "配置版本高于程序时不应降级写回"
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), newer);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_migration_recovers_broken_config() {
    let dir = migration_dir("broken");
    let path = dir.join("config.toml");
    fs::write(&path, "这不是合法的 TOML [[[\n").unwrap();

    let outcome = migration::migrate_if_needed(&path)
        .unwrap()
        .expect("损坏的配置应当触发重建");
    assert!(outcome.recovered);

    let backup = outcome.backup.expect("应当生成备份");
    assert!(backup.exists());
    assert!(
        backup
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.contains(".broken-"))
    );

    // 重建后必须能正常加载
    let parsed = ConfigManager::read_config_from_file(&path).unwrap();
    assert_eq!(parsed.general.hotkey, "Alt+Space");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_template_config_version_matches_package_version() {
    let doc: toml_edit::DocumentMut = default_config_content()
        .parse()
        .expect("默认模板必须是合法 TOML");

    assert_eq!(
        doc.as_table()
            .get("config_version")
            .and_then(|item| item.as_str()),
        Some(CONFIG_VERSION),
        "模板中的 config_version 必须与程序版本（Cargo.toml）保持一致"
    );
}

#[test]
fn test_save_writes_values_and_preserves_comments() {
    let dir = migration_dir("save");
    let path = dir.join("config.toml");
    fs::write(&path, LEGACY_CONFIG).unwrap();

    let mgr = ConfigManager::init_at(path.clone()).unwrap();
    let mut cfg = mgr.get();
    cfg.general.hotkey = "Ctrl+Alt+Space".to_string();
    cfg.general.max_results = 15;
    cfg.appearance.width = 900;
    cfg.network.proxy = "http://127.0.0.1:7890".to_string();
    cfg.plugins.get_mut("everything").unwrap().enabled = false;

    mgr.save(&cfg).unwrap();

    let text = fs::read_to_string(&path).unwrap();
    // 用户注释保留
    assert!(text.contains("# 用户自己写的头部注释"));
    assert!(text.contains("# 用户自定义注释：快捷键"));
    // 值已更新
    assert!(text.contains("hotkey = \"Ctrl+Alt+Space\""));
    assert!(text.contains("max_results = 15"));
    assert!(text.contains("width = 900"));
    assert!(text.contains("proxy = \"http://127.0.0.1:7890\""));
    // 插件原有 config 保留，未改动的用户字段保留
    assert!(text.contains("max_results = 42"));
    assert!(text.contains("plugin_debounce_ms = 150"));

    let parsed = ConfigManager::read_config_from_file(&path).unwrap();
    assert_eq!(parsed.general.hotkey, "Ctrl+Alt+Space");
    assert_eq!(parsed.general.max_results, 15);
    assert_eq!(parsed.appearance.width, 900);
    assert_eq!(parsed.network.proxy, "http://127.0.0.1:7890");
    assert!(!parsed.plugins["everything"].enabled);
    assert_eq!(
        parsed.plugins["everything"]
            .config
            .get("max_results")
            .and_then(|v| v.as_integer()),
        Some(42)
    );

    // 保存后 reload 得到一致结果
    let reloaded = mgr.reload().unwrap();
    assert_eq!(reloaded.general.hotkey, "Ctrl+Alt+Space");
    assert_eq!(reloaded.general.max_results, 15);

    let _ = fs::remove_dir_all(&dir);
}
