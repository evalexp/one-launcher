use one_launcher::config::ConfigManager;
use one_launcher::config::template::default_config_content;
use one_launcher::plugin::host_http::set_global_proxy;
use one_launcher::plugin::install::{install_plugin_with_progress};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;

#[test]
fn test_install_plugin_from_local_http_and_register_config() {
    // 本地直连，避免受代理影响
    set_global_proxy(None);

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
                let data = b"MOCK_DLL_BINARY_DATA";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    data.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.write_all(data);
            } else if req.contains("weather_icon.png") {
                let data = b"MOCK_PNG_IMAGE_DATA";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    data.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.write_all(data);
            }
            let _ = stream.flush();
        }
    });

    let dir = std::env::temp_dir().join(format!(
        "one_launcher_plugin_install_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let plugins_base = dir.join("plugins");
    fs::create_dir_all(&plugins_base).unwrap();

    let address = format!("http://127.0.0.1:{}/repo/weather/index.js", port);
    let events: Arc<Mutex<Vec<(u32, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let events_for_cb = events.clone();
    let installed = install_plugin_with_progress(&address, &plugins_base, move |pct, msg| {
        events_for_cb
            .lock()
            .unwrap()
            .push((pct, msg.to_string()));
    })
    .unwrap();
    let events = events.lock().unwrap();
    assert!(
        events.iter().any(|(pct, _)| *pct == 100),
        "进度回调应包含 100% 完成，实际: {:?}",
        *events
    );
    assert!(
        events.iter().any(|(pct, msg)| *pct == 25 && msg.contains("解析")),
        "进度回调应包含解析阶段，实际: {:?}",
        *events
    );
    assert!(
        events.iter().any(|(_, msg)| msg.contains("下载依赖")),
        "进度回调应包含依赖下载阶段，实际: {:?}",
        *events
    );
    assert_eq!(installed.id, "weather");
    assert_eq!(installed.name, "测试天气插件");
    assert_eq!(installed.prefix, "wt:");
    assert_eq!(installed.rel_path, "plugins/weather");

    let dest = plugins_base.join("weather");
    assert!(dest.join("index.js").exists());
    assert!(dest.join("weather.dll").exists());
    assert!(dest.join("weather_icon.png").exists());
    assert_eq!(
        fs::read(dest.join("weather.dll")).unwrap(),
        b"MOCK_DLL_BINARY_DATA"
    );
    assert_eq!(
        fs::read(dest.join("weather_icon.png")).unwrap(),
        b"MOCK_PNG_IMAGE_DATA"
    );

    // 写入配置并验证可解析
    let config_path = dir.join("config.toml");
    fs::write(&config_path, default_config_content()).unwrap();
    let mgr = ConfigManager::init_at(config_path.clone()).unwrap();
    mgr.add_plugin(
        &installed.id,
        &installed.name,
        &installed.prefix,
        &installed.rel_path,
    )
    .unwrap();
    let parsed = ConfigManager::read_config_from_file(&config_path).unwrap();
    assert!(parsed.plugins["weather"].enabled);
    assert_eq!(parsed.plugins["weather"].prefix, "wt:");
    assert_eq!(parsed.plugins["weather"].name, "测试天气插件");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_install_plugin_from_local_index_file() {
    let dir = std::env::temp_dir().join(format!(
        "one_launcher_plugin_local_install_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    let source_dir = dir.join("source_plugin");
    fs::create_dir_all(&source_dir).unwrap();
    let source_index = source_dir.join("index.js");
    fs::write(
        &source_index,
        r#"
        export const metadata = {
            name: "本地测试插件",
            prefix: "loc:",
            dynamic_library: {
                LocalLib: { path: "./local_lib.dll" }
            }
        };
        export function on_setup() { launcher.cache_icon("./local_icon.png"); }
        export function on_query(input) { return []; }
        export function on_select(item) {}
        "#,
    )
    .unwrap();
    fs::write(source_dir.join("local_lib.dll"), b"LOCAL_DLL").unwrap();
    fs::write(source_dir.join("local_icon.png"), b"LOCAL_ICON").unwrap();

    let plugins_base = dir.join("plugins");
    fs::create_dir_all(&plugins_base).unwrap();

    let events: Arc<Mutex<Vec<(u32, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let events_for_cb = events.clone();
    let installed = install_plugin_with_progress(
        &source_index.to_string_lossy(),
        &plugins_base,
        move |pct, msg| {
            events_for_cb
                .lock()
                .unwrap()
                .push((pct, msg.to_string()));
        },
    )
    .unwrap();
    assert_eq!(installed.id, "source_plugin");
    assert_eq!(installed.name, "本地测试插件");
    assert_eq!(installed.prefix, "loc:");
    assert_eq!(installed.rel_path, "plugins/source_plugin");

    let dest = plugins_base.join("source_plugin");
    assert!(dest.join("index.js").exists());
    assert_eq!(fs::read(dest.join("local_lib.dll")).unwrap(), b"LOCAL_DLL");
    assert_eq!(fs::read(dest.join("local_icon.png")).unwrap(), b"LOCAL_ICON");

    let events = events.lock().unwrap();
    assert!(events.iter().any(|(pct, _)| *pct == 100));
    assert!(
        events.iter().any(|(_, msg)| msg.contains("复制依赖")),
        "本地安装应回调复制依赖阶段，实际: {:?}",
        *events
    );

    let _ = fs::remove_dir_all(&dir);
}
