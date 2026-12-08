use one_launcher::config::model::PluginConfig;
use one_launcher::plugin::PluginManager;
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::thread;

#[test]
fn test_plugin_manager_queries_and_uninstall() {
    let temp_dir = std::env::temp_dir().join("one_launcher_pm_test");
    let _ = fs::create_dir_all(&temp_dir);
    let mock_config = temp_dir.join("config.toml");
    // 插件以「配置文件同级 plugins/」为安装基目录，隔离到各自的临时目录，
    // 否则并行测试会把产物写进仓库 plugins/ 并互相干扰
    let _ = fs::create_dir_all(temp_dir.join("plugins"));

    let initial_toml = r#"
[general]
hotkey = "Alt+Space"

[plugins.calc_mock]
enabled = true
prefix = "="
name = "计算器模拟"
path = "plugins/calc_mock"

[plugins.demo_plugin]
enabled = true
prefix = "demo:"
name = "演示插件"
path = "plugins/demo_plugin"
"#;
    fs::write(&mock_config, initial_toml).unwrap();

    let mut configs = HashMap::new();
    configs.insert(
        "pm".to_string(),
        PluginConfig {
            enabled: true,
            prefix: "pm:".to_string(),
            name: "插件管理器".to_string(),
            path: Some(PathBuf::from("plugins/plugin-manager")),
            entry: "index.js".to_string(),
            config: toml::Table::new(),
        },
    );

    // 绑定 mock 配置文件路径初始化
    let pm = PluginManager::init_with_host(&configs, 0, Some(mock_config.clone()));

    // 1. 空输入测试: 返回四大管理向导 (install, enable, disable, uninstall)
    let empty_items = pm.query("pm", "");
    assert_eq!(empty_items.len(), 4);
    let ids: Vec<String> = empty_items.iter().map(|i| i.id.clone()).collect();
    assert!(ids.contains(&"install".to_string()));
    assert!(ids.contains(&"enable".to_string()));
    assert!(ids.contains(&"disable".to_string()));
    assert!(ids.contains(&"uninstall".to_string()));

    // 2. 测试 install 解析 GitHub index.js 地址
    let install_items = pm.query(
        "pm",
        "install github.com/evalexp/one-launcher-plugins/weather/index.js",
    );
    assert_eq!(install_items.len(), 1);
    assert!(
        install_items[0]
            .id
            .starts_with("install https://raw.githubusercontent.com/evalexp/one-launcher-plugins/"),
        "install 条目的 id 应为可直接执行的完整地址，实际为 {}",
        install_items[0].id
    );
    assert!(install_items[0].id.ends_with("/weather/index.js"));
    assert_eq!(install_items[0].badge, "安装");
    assert!(install_items[0].subtitle.contains("weather/index.js"));

    // 3. 测试 uninstall 列出所有可卸载插件
    let un_all = pm.query("pm", "uninstall");
    assert!(un_all.len() >= 2);
    let un_ids: Vec<String> = un_all.iter().map(|i| i.id.clone()).collect();
    assert!(un_ids.contains(&"uninstall calc_mock".to_string()));
    assert!(un_ids.contains(&"uninstall demo_plugin".to_string()));

    // 4. 测试 uninstall 按前缀匹配名字与 ID
    let un_calc = pm.query("pm", "uninstall calc_mock");
    assert_eq!(un_calc.len(), 1);
    assert_eq!(un_calc[0].id, "uninstall calc_mock");

    let un_demo = pm.query("pm", "uninstall 演示");
    assert_eq!(un_demo.len(), 1);
    assert_eq!(un_demo[0].id, "uninstall demo_plugin");

    // 5. 测试 uninstall 命中不存在的前缀
    let un_none = pm.query("pm", "uninstall non_existent_prefix");
    assert_eq!(un_none.len(), 1);
    assert_eq!(un_none[0].id, "uninstall");

    // 6. 测试执行卸载动作 (模拟回车选中 uninstall-calc_mock)
    let payload =
        r#"{"action":"uninstall","pluginId":"calc_mock","pluginPath":"plugins/calc_mock"}"#;
    pm.select("pm", "uninstall calc_mock", payload);

    // 验证 config.toml 中的 [plugins.calc_mock] 已被移除
    let updated_toml = fs::read_to_string(&mock_config).unwrap();
    assert!(
        !updated_toml.contains("[plugins.calc_mock]"),
        "卸载后配置文件中不应再包含该插件段"
    );
    assert!(
        updated_toml.contains("[plugins.demo_plugin]"),
        "未卸载的插件仍应保留"
    );

    // 7. 测试 disable 与 enable 过滤规则
    // demo_plugin 处于启用状态：应出现在 disable 列表中，不得出现在 enable 列表中
    let dis_list = pm.query("pm", "disable");
    let dis_ids: Vec<String> = dis_list.iter().map(|i| i.id.clone()).collect();
    assert!(
        dis_ids.contains(&"disable demo_plugin".to_string()),
        "已启用的插件必须出现在 disable 列表中"
    );

    let en_list = pm.query("pm", "enable");
    let en_ids: Vec<String> = en_list.iter().map(|i| i.id.clone()).collect();
    assert!(
        !en_ids.contains(&"enable demo_plugin".to_string()),
        "已启用的插件不得出现在 enable 列表中"
    );

    // 禁用 demo_plugin
    let dis_payload = r#"{"action":"disable","pluginId":"demo_plugin","pluginName":"演示插件"}"#;
    pm.select("pm", "disable demo_plugin", dis_payload);
    let disabled_toml = fs::read_to_string(&mock_config).unwrap();
    assert!(disabled_toml.contains("enabled = false"));

    // 禁用后查询：enable 列表中应出现 demo_plugin，disable 列表中不再出现
    let en_list_after = pm.query("pm", "enable");
    let en_ids_after: Vec<String> = en_list_after.iter().map(|i| i.id.clone()).collect();
    assert!(
        en_ids_after.contains(&"enable demo_plugin".to_string()),
        "被禁用的插件必须出现在 enable 列表中"
    );

    let dis_list_after = pm.query("pm", "disable");
    let dis_ids_after: Vec<String> = dis_list_after.iter().map(|i| i.id.clone()).collect();
    assert!(
        !dis_ids_after.contains(&"disable demo_plugin".to_string()),
        "已被禁用的插件不得出现在 disable 列表中"
    );

    // uninstall 列表中全部插件都要有 (无论是启用还是禁用)
    let un_all_after = pm.query("pm", "uninstall");
    let un_ids_after: Vec<String> = un_all_after.iter().map(|i| i.id.clone()).collect();
    assert!(
        un_ids_after.contains(&"uninstall demo_plugin".to_string()),
        "uninstall 必须包含所有插件"
    );

    // 重新启用 demo_plugin
    let en_payload = r#"{"action":"enable","pluginId":"demo_plugin","pluginName":"演示插件"}"#;
    pm.select("pm", "enable demo_plugin", en_payload);
    let enabled_toml = fs::read_to_string(&mock_config).unwrap();
    assert!(enabled_toml.contains("enabled = true"));

    // 引导项与提示项 id 都是子命令本身：Tab 补全后回到该子命令的提示/列表态
    assert_eq!(pm.query("pm", "install")[0].id, "install");

    // Tab 补全闭环：具体条目把 item.id 原样拼进输入框，回传后必须仍能命中同一条目
    for input in ["enable", "disable", "uninstall"] {
        for item in pm.query("pm", input) {
            if item.id.starts_with("no-")
                || item.id == "prompt-install-url"
                || item.id == "invalid-url"
            {
                continue;
            }
            let again = pm.query("pm", &item.id);
            assert!(
                again.iter().any(|i| i.id == item.id),
                "Tab 补全回传 \"{}\" 后未命中该条目（输入 {}）",
                item.id,
                input
            );
        }
    }

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_plugin_manager_install_with_dependencies_and_on_setup() {
    // 搭建测试本地 HTTP 服务器，模拟 GitHub 托管的远程插件仓库
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();

    thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 2048];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);

            if req.contains("index.js") {
                let code = r#"
export const metadata = {
  name: "测试天气插件",
  prefix: "wt:",
  dynamic_library: {
    WeatherLib: { path: "./weather.dll" }
  }
};

export function on_setup() {
  launcher.cache_icon("./weather_icon.png");
}

export function on_query(input) { return []; }
export function on_select(item) {}
"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/javascript\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    code.len(),
                    code
                );
                let _ = stream.write_all(resp.as_bytes());
            } else if req.contains("weather.dll") {
                let dll_data = b"MOCK_DLL_BINARY_DATA";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    dll_data.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.write_all(dll_data);
            } else if req.contains("weather_icon.png") {
                let png_data = b"MOCK_PNG_IMAGE_DATA";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    png_data.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.write_all(png_data);
            }
            let _ = stream.flush();
        }
    });

    let temp_dir = std::env::temp_dir().join("one_launcher_pm_install_test");
    let _ = fs::create_dir_all(&temp_dir);
    let mock_config = temp_dir.join("config.toml");
    // 插件以「配置文件同级 plugins/」为安装基目录，隔离到各自的临时目录，
    // 否则并行测试会把产物写进仓库 plugins/ 并互相干扰
    let _ = fs::create_dir_all(temp_dir.join("plugins"));
    fs::write(&mock_config, "[general]\nhotkey = \"Alt+Space\"\n").unwrap();

    let mut configs = HashMap::new();
    configs.insert(
        "pm".to_string(),
        PluginConfig {
            enabled: true,
            prefix: "pm:".to_string(),
            name: "插件管理器".to_string(),
            path: Some(PathBuf::from("plugins/plugin-manager")),
            entry: "index.js".to_string(),
            config: toml::Table::new(),
        },
    );

    let pm = PluginManager::init_with_host(&configs, 0, Some(mock_config.clone()));

    // 触发安装流程，传入由本地测试服务器托管的 index.js
    let raw_url = format!("http://127.0.0.1:{}/repo/weather/index.js", port);
    let base_url = format!("http://127.0.0.1:{}/repo/weather/", port);

    let payload = format!(
        r#"{{
        "action": "install",
        "parsed": {{
            "owner": "test_owner",
            "repo": "test_repo",
            "pluginId": "weather_test",
            "rawUrl": "{}",
            "baseUrl": "{}"
        }}
    }}"#,
        raw_url, base_url
    );

    pm.select("pm", "install-weather_test", &payload);

    // 验证安装结果:
    // 1. config.toml 中成功注册 [plugins.weather_test]
    let updated_toml = fs::read_to_string(&mock_config).unwrap();
    assert!(updated_toml.contains("[plugins.weather_test]"));
    assert!(updated_toml.contains(r#"prefix = "wt:""#));
    assert!(updated_toml.contains(r#"name = "测试天气插件""#));

    // 2. 本地 plugins/weather_test 目录下载完整：index.js, weather.dll, weather_icon.png
    let dest_dir = temp_dir.join("plugins/weather_test");
    assert!(dest_dir.join("index.js").exists(), "index.js 必须存在");
    assert!(
        dest_dir.join("weather.dll").exists(),
        "metadata.dynamic_library 中的 dll 必须成功下载"
    );
    assert!(
        dest_dir.join("weather_icon.png").exists(),
        "on_setup(context.cache_icon) 下载的图标必须成功保存"
    );

    // 验证文件内容
    assert_eq!(
        fs::read(dest_dir.join("weather.dll")).unwrap(),
        b"MOCK_DLL_BINARY_DATA"
    );
    assert_eq!(
        fs::read(dest_dir.join("weather_icon.png")).unwrap(),
        b"MOCK_PNG_IMAGE_DATA"
    );

    // 清理创建的测试产物
    let _ = fs::remove_dir_all(&dest_dir);
    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_plugin_manager_url_resolver_and_native_metadata_download() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();

    thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 2048];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);

            if req.contains("index.js") {
                let code = r#"
export const metadata = {
  name: "测试原生插件",
  prefix: "np:",
  native: {
    Core: { path: "./native_core.dll" }
  }
};

export function on_setup() {
  launcher.cache_icon("./logo.png");
}

export function on_query(input) { return []; }
export function on_select(item) {}
"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/javascript\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    code.len(),
                    code
                );
                let _ = stream.write_all(resp.as_bytes());
            } else if req.contains("native_core.dll") {
                let dll_data = b"MOCK_NATIVE_DLL_DATA";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    dll_data.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.write_all(dll_data);
            } else if req.contains("logo.png") {
                let logo_data = b"MOCK_LOGO_PNG_DATA";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    logo_data.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.write_all(logo_data);
            }
            let _ = stream.flush();
        }
    });

    let temp_dir = std::env::temp_dir().join("one_launcher_pm_resolver_test");
    let _ = fs::create_dir_all(&temp_dir);
    let mock_config = temp_dir.join("config.toml");
    // 插件以「配置文件同级 plugins/」为安装基目录，隔离到各自的临时目录，
    // 否则并行测试会把产物写进仓库 plugins/ 并互相干扰
    let _ = fs::create_dir_all(temp_dir.join("plugins"));
    fs::write(&mock_config, "[general]\nhotkey = \"Alt+Space\"\n").unwrap();

    let mut configs = HashMap::new();
    configs.insert(
        "pm".to_string(),
        PluginConfig {
            enabled: true,
            prefix: "pm:".to_string(),
            name: "插件管理器".to_string(),
            path: Some(PathBuf::from("plugins/plugin-manager")),
            entry: "index.js".to_string(),
            config: toml::Table::new(),
        },
    );

    let pm = PluginManager::init_with_host(&configs, 0, Some(mock_config.clone()));

    // 1. 测试 Gitee URL 解析查询
    let gitee_items = pm.query(
        "pm",
        "install gitee.com/evalexp/my-tool/raw/master/index.js",
    );
    assert_eq!(gitee_items.len(), 1);
    assert!(
        gitee_items[0]
            .id
            .starts_with("install https://gitee.com/evalexp/my-tool/"),
        "install 条目的 id 应为可直接执行的完整地址，实际为 {}",
        gitee_items[0].id
    );
    assert!(
        gitee_items[0]
            .subtitle
            .contains("gitee.com/evalexp/my-tool/raw/master/index.js")
    );

    // 2. 测试 Direct HTTP URL 解析查询
    let direct_url = format!("http://127.0.0.1:{}/native_plugin/index.js", port);
    let direct_items = pm.query("pm", &format!("install {}", direct_url));
    assert_eq!(direct_items.len(), 1);
    assert_eq!(direct_items[0].id, format!("install {}", direct_url));

    // 3. 执行安装Direct HTTP URL插件（包含 metadata.native 与 parameterless launcher.cache_icon）
    let raw_url = format!("http://127.0.0.1:{}/native_plugin/index.js", port);
    let base_url = format!("http://127.0.0.1:{}/native_plugin/", port);
    let payload = format!(
        r#"{{
        "action": "install",
        "parsed": {{
            "pluginId": "native_test",
            "rawUrl": "{}",
            "baseUrl": "{}"
        }}
    }}"#,
        raw_url, base_url
    );

    pm.select("pm", "install-native_test", &payload);

    // 4. 验证安装产物与配置
    let updated_toml = fs::read_to_string(&mock_config).unwrap();
    assert!(updated_toml.contains("[plugins.native_test]"));
    assert!(updated_toml.contains(r#"prefix = "np:""#));
    assert!(updated_toml.contains(r#"name = "测试原生插件""#));

    let dest_dir = temp_dir.join("plugins/native_test");
    assert!(dest_dir.join("index.js").exists(), "index.js 必须存在");
    assert!(
        dest_dir.join("native_core.dll").exists(),
        "metadata.native 中的 dll 必须成功下载"
    );
    assert!(
        dest_dir.join("logo.png").exists(),
        "on_setup(launcher.cache_icon) 拦截的图标必须成功保存"
    );

    assert_eq!(
        fs::read(dest_dir.join("native_core.dll")).unwrap(),
        b"MOCK_NATIVE_DLL_DATA"
    );
    assert_eq!(
        fs::read(dest_dir.join("logo.png")).unwrap(),
        b"MOCK_LOGO_PNG_DATA"
    );

    let _ = fs::remove_dir_all(&dest_dir);
    let _ = fs::remove_dir_all(&temp_dir);
}
