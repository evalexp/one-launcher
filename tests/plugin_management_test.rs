use one_launcher::config::ConfigManager;
use one_launcher::config::template::default_config_content;
use one_launcher::plugin::PluginManager;
use one_launcher::plugin::install::resolve_plugin_url;
use one_launcher::plugin::meta::{parse_metadata_from_code, scan_plugin_dirs};
use std::fs;
use std::path::PathBuf;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "one_launcher_plugin_mgmt_{}_{}",
        name,
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn test_parse_metadata_from_isolated_context() {
    let meta = parse_metadata_from_code(
        r#"export const metadata = { name: "测试插件", prefix: "tst:" };"#,
    )
    .unwrap();
    assert_eq!(meta.name, "测试插件");
    assert_eq!(meta.prefix, "tst:");

    // 缺少 metadata 的插件不允许加载
    assert!(parse_metadata_from_code("export const x = 1;").is_err());
    // 语法错误
    assert!(parse_metadata_from_code("export const metadata = {").is_err());
}

#[test]
fn test_scan_plugin_dirs() {
    let dir = temp_dir("scan");
    let base = dir.join("plugins");
    fs::create_dir_all(base.join("good")).unwrap();
    fs::write(
        base.join("good/index.js"),
        r#"export const metadata = { name: "好插件", prefix: "good:" };"#,
    )
    .unwrap();
    fs::create_dir_all(base.join("bad")).unwrap();
    fs::write(base.join("bad/index.js"), "export const x = 1;").unwrap();
    fs::create_dir_all(base.join("empty")).unwrap();

    let list = scan_plugin_dirs(&base);
    assert_eq!(list.len(), 2);
    let good = list.iter().find(|d| d.id == "good").unwrap();
    assert!(good.valid);
    assert_eq!(good.name, "好插件");
    assert_eq!(good.prefix, "good:");
    let bad = list.iter().find(|d| d.id == "bad").unwrap();
    assert!(!bad.valid);
    assert!(bad.error.is_some());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_resolve_plugin_url() {
    let gh = resolve_plugin_url("github.com/evalexp/one-launcher-plugins/weather/index.js").unwrap();
    assert_eq!(gh.plugin_id, "weather");
    assert_eq!(
        gh.raw_url,
        "https://raw.githubusercontent.com/evalexp/one-launcher-plugins/main/weather/index.js"
    );
    assert_eq!(
        gh.base_url,
        "https://raw.githubusercontent.com/evalexp/one-launcher-plugins/main/weather/"
    );
    assert!(gh.github_fallback.is_some());

    let raw = resolve_plugin_url(
        "https://raw.githubusercontent.com/evalexp/one-launcher-plugins/main/weather/index.js",
    )
    .unwrap();
    assert_eq!(raw.plugin_id, "weather");
    assert_eq!(
        raw.raw_url,
        "https://raw.githubusercontent.com/evalexp/one-launcher-plugins/main/weather/index.js"
    );

    let gitee = resolve_plugin_url("gitee.com/evalexp/my-tool/raw/master/index.js").unwrap();
    assert_eq!(gitee.plugin_id, "my-tool");
    assert_eq!(
        gitee.raw_url,
        "https://gitee.com/evalexp/my-tool/raw/master/index.js"
    );
    assert!(gitee.github_fallback.is_none());

    let gitlab = resolve_plugin_url("gitlab.com/group/tool/-/raw/main/index.js").unwrap();
    assert_eq!(gitlab.raw_url, "https://gitlab.com/group/tool/-/raw/main/index.js");

    let direct = resolve_plugin_url("http://127.0.0.1:8080/repo/weather/index.js").unwrap();
    assert_eq!(direct.plugin_id, "weather");
    assert_eq!(
        direct.base_url,
        "http://127.0.0.1:8080/repo/weather/"
    );
    assert!(direct.github_fallback.is_none());

    assert!(resolve_plugin_url("not a url").is_none());
    assert!(resolve_plugin_url("").is_none());
}

#[test]
fn test_config_add_and_remove_plugin_preserves_comments() {
    let dir = temp_dir("config");
    let path = dir.join("config.toml");
    let content = format!(
        "{}\n[plugins.everything]\nenabled = true\nprefix = \"fs:\"\n\n[plugins.everything.config]\nmax_results = 42\n",
        default_config_content()
    );
    fs::write(&path, content).unwrap();

    let mgr = ConfigManager::init_at(path.clone()).unwrap();
    mgr.add_plugin("weather", "天气插件", "wt:", "plugins/weather")
        .unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("[plugins.weather]"));
    assert!(text.contains("enabled = true"));
    assert!(text.contains("prefix = \"wt:\""));
    assert!(text.contains("name = \"天气插件\""));
    assert!(text.contains("path = \"plugins/weather\""));
    assert!(text.contains("[plugins.everything]"));
    assert!(text.contains("max_results = 42"));
    assert!(text.contains("OneLauncher 配置文件"));

    let parsed = ConfigManager::read_config_from_file(&path).unwrap();
    assert!(parsed.plugins["weather"].enabled);
    assert_eq!(parsed.plugins["weather"].prefix, "wt:");

    mgr.remove_plugin("weather").unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert!(!text.contains("[plugins.weather]"));
    assert!(text.contains("[plugins.everything]"));

    // 移除插件时同时移除其 config 子表（模板注释中的示例段不算）
    mgr.remove_plugin("everything").unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert!(!text.lines().any(|line| line.trim() == "[plugins.everything]"));
    assert!(!text.contains("max_results = 42"));
    assert!(text.contains("OneLauncher 配置文件"));
    let parsed = ConfigManager::read_config_from_file(&path).unwrap();
    assert!(!parsed.plugins.contains_key("everything"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_plugin_manager_unload_releases_dll_handle() {
    let fixture =
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ffi_lib");
    let dll = fixture.join("target/debug/ffi_test_lib.dll");
    if !dll.exists() {
        let status = std::process::Command::new(env!("CARGO"))
            .args(["build", "--manifest-path"])
            .arg(fixture.join("Cargo.toml"))
            .status()
            .expect("构建 ffi_test_lib 失败");
        assert!(status.success(), "构建 ffi_test_lib 返回非零");
    }

    let dir = temp_dir("unload");
    let plugin_dir = dir.join("plugins/unload_test");
    fs::create_dir_all(&plugin_dir).unwrap();
    let dll_path = plugin_dir.join("ffi_test_lib.dll");
    fs::copy(&dll, &dll_path).unwrap();
    fs::write(
        plugin_dir.join("index.js"),
        r#"
        export const metadata = {
            name: "卸载测试",
            prefix: "un:",
            dynamic_library: {
                testlib: {
                    path: "./ffi_test_lib.dll",
                    symbols: [
                        { name: "add_i32", params: ["i32", "i32"], returns: "i32" }
                    ]
                }
            }
        };
        export function on_query(input) { return []; }
        export function on_select(item) {}
        "#,
    )
    .unwrap();

    let mut configs = std::collections::HashMap::new();
    configs.insert(
        "unload_test".to_string(),
        one_launcher::config::PluginConfig {
            enabled: true,
            prefix: "un:".to_string(),
            name: "卸载测试".to_string(),
            path: Some(plugin_dir.clone()),
            entry: "index.js".to_string(),
            config: toml::Table::new(),
        },
    );
    // 传入不存在的 config 路径，避免读取用户配置
    let mut manager = PluginManager::init_with_host(&configs, 0, Some(dir.join("missing.toml")));
    assert_eq!(manager.plugins.len(), 1);
    assert_eq!(manager.plugins[0].id, "unload_test");

    manager.unload_plugin("unload_test").unwrap();
    assert!(manager.plugins.is_empty());

    // DLL 句柄释放后文件应可重命名（仍被加载时 Windows 会拒绝）
    let renamed = plugin_dir.join("ffi_test_lib_renamed.dll");
    fs::rename(&dll_path, &renamed).expect("卸载后 DLL 句柄应已释放，文件应可重命名");

    assert!(manager.unload_plugin("unload_test").is_err());

    let _ = fs::remove_dir_all(&dir);
}
