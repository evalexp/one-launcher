use one_launcher::cli::{self, CliArgs};

#[test]
fn test_cli_args_parsing() {
    let args = vec![
        "-plugin".to_string(),
        "plugins/system".to_string(),
        "-input".to_string(),
        "sys: quit".to_string(),
        "-select".to_string(),
        "quit".to_string(),
        "-debug".to_string(),
        "-log-out".to_string(),
        "std".to_string(),
        "-format".to_string(),
        "json".to_string(),
    ];

    let cli = CliArgs::parse_from(&args);
    assert_eq!(cli.plugin.as_deref(), Some("plugins/system"));
    assert_eq!(cli.input.as_deref(), Some("sys: quit"));
    assert_eq!(cli.select.as_deref(), Some("quit"));
    assert!(cli.debug);
    assert_eq!(cli.log_out.as_deref(), Some("std"));
    assert_eq!(cli.format, "json");
    assert!(cli.is_cli_mode());
}

#[test]
fn test_cli_isolated_plugin_query_and_select() {
    let dir = std::env::temp_dir().join(format!(
        "one_launcher_cli_isolated_plugin_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("index.js"),
        r#"
        export const metadata = { name: "CLI 隔离测试插件", prefix: "cli:" };
        export function on_query(input) {
            return [{ id: "hello", title: "Hello", subtitle: "", icon: "info", badge: "测试", payload: {} }];
        }
        export function on_select(item) {}
        "#,
    )
    .unwrap();

    let args = vec![
        "-plugin".to_string(),
        dir.to_string_lossy().to_string(),
        "-input".to_string(),
        "cli:".to_string(),
        "-log-level".to_string(),
        "silent".to_string(),
    ];

    let cli = CliArgs::parse_from(&args);
    let code = cli::run_cli(&cli);
    assert_eq!(code, 0);

    let _ = std::fs::remove_dir_all(&dir);
}
