//! 插件在线安装：URL 解析、下载、metadata 分析与依赖资源落盘。
//!
//! 安装线程只负责下载、解析与写文件；配置写入由 UI 线程通过 `ConfigManager::add_plugin`
//! 完成，随后触发重载生效。

use crate::plugin::host_http::perform_http_request;
use crate::plugin::meta::PluginMetadata;
use rquickjs::{Context, Function, Module, Object, Runtime};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct PluginSource {
    pub plugin_id: String,
    pub raw_url: String,
    pub base_url: String,
    /// GitHub main 分支失败时的 master 回退 (raw_url, base_url)
    pub github_fallback: Option<(String, String)>,
}

#[derive(Debug, Clone)]
pub struct InstalledPlugin {
    pub id: String,
    pub name: String,
    pub prefix: String,
    pub rel_path: String,
}

const PRESET_ICONS: &[&str] = &[
    "folder", "dir", "file", "doc", "error", "success", "warn", "warning", "info", "calc",
    "terminal", "cmd", "settings", "gear", "notepad", "shield", "key",
];

fn is_preset_icon(name: &str) -> bool {
    PRESET_ICONS.contains(&name.trim().to_lowercase().as_str())
}

fn sanitize_plugin_id(raw: &str) -> String {
    let id: String = raw
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if id.is_empty() {
        "plugin".to_string()
    } else {
        id
    }
}

fn strip_host<'a>(input: &'a str, host_with_slash: &str) -> Option<&'a str> {
    let lower = input.to_lowercase();
    let host_lower = host_with_slash.to_lowercase();
    for prefix in [
        format!("https://{}", host_lower),
        format!("http://{}", host_lower),
        host_lower.clone(),
    ] {
        if lower.starts_with(&prefix) {
            return Some(&input[prefix.len()..]);
        }
    }
    None
}

fn split_parts(rest: &str) -> Vec<&str> {
    rest.split('/').filter(|p| !p.is_empty()).collect()
}

fn plugin_id_from_path(repo: &str, base_dir: &str) -> String {
    if base_dir.is_empty() {
        sanitize_plugin_id(repo)
    } else {
        sanitize_plugin_id(base_dir.rsplit('/').next().unwrap_or(repo))
    }
}

fn normalize_js_path(mut path_parts: Vec<String>) -> (String, String) {
    if path_parts.is_empty() || !path_parts.last().is_some_and(|p| p.ends_with(".js")) {
        path_parts.push("index.js".to_string());
    }
    let full_path = path_parts.join("/");
    let base_dir = match full_path.rfind('/') {
        Some(idx) => full_path[..idx].to_string(),
        None => String::new(),
    };
    (full_path, base_dir)
}

/// 解析插件地址（GitHub / Gitee / GitLab / 直链）。
pub fn resolve_plugin_url(raw: &str) -> Option<PluginSource> {
    let cleaned = raw.trim();
    if cleaned.is_empty() {
        return None;
    }
    let lower = cleaned.to_lowercase();

    // 1. raw.githubusercontent.com
    if let Some(rest) = strip_host(cleaned, "raw.githubusercontent.com/") {
        let parts = split_parts(rest);
        if parts.len() < 3 {
            return None;
        }
        let (owner, repo, branch) = (parts[0], parts[1], parts[2]);
        let path_parts: Vec<String> = parts[3..].iter().map(|s| s.to_string()).collect();
        let (full_path, base_dir) = normalize_js_path(path_parts);
        let plugin_id = plugin_id_from_path(repo, &base_dir);
        let raw_url = format!(
            "https://raw.githubusercontent.com/{}/{}/{}/{}",
            owner, repo, branch, full_path
        );
        let base_url = if base_dir.is_empty() {
            format!(
                "https://raw.githubusercontent.com/{}/{}/{}/",
                owner, repo, branch
            )
        } else {
            format!(
                "https://raw.githubusercontent.com/{}/{}/{}/{}/",
                owner, repo, branch, base_dir
            )
        };
        let github_fallback = if branch.eq_ignore_ascii_case("main") {
            let fallback_raw = format!(
                "https://raw.githubusercontent.com/{}/{}/master/{}",
                owner, repo, full_path
            );
            let fallback_base = if base_dir.is_empty() {
                format!("https://raw.githubusercontent.com/{}/{}/master/", owner, repo)
            } else {
                format!(
                    "https://raw.githubusercontent.com/{}/{}/master/{}/",
                    owner, repo, base_dir
                )
            };
            Some((fallback_raw, fallback_base))
        } else {
            None
        };
        return Some(PluginSource {
            plugin_id,
            raw_url,
            base_url,
            github_fallback,
        });
    }

    // 2. github.com
    if let Some(rest) = strip_host(cleaned, "github.com/") {
        let parts = split_parts(rest);
        if parts.len() < 2 {
            return None;
        }
        let owner = parts[0];
        let repo = parts[1].trim_end_matches(".git");
        let mut branch = "main".to_string();
        let mut path_parts: Vec<String> = parts[2..].iter().map(|s| s.to_string()).collect();
        if path_parts.len() >= 2 && (path_parts[0] == "blob" || path_parts[0] == "raw") {
            branch = path_parts[1].clone();
            path_parts = path_parts[2..].to_vec();
        }
        let (full_path, base_dir) = normalize_js_path(path_parts);
        let plugin_id = plugin_id_from_path(repo, &base_dir);
        let raw_url = format!(
            "https://raw.githubusercontent.com/{}/{}/{}/{}",
            owner, repo, branch, full_path
        );
        let base_url = if base_dir.is_empty() {
            format!(
                "https://raw.githubusercontent.com/{}/{}/{}/",
                owner, repo, branch
            )
        } else {
            format!(
                "https://raw.githubusercontent.com/{}/{}/{}/{}/",
                owner, repo, branch, base_dir
            )
        };
        let github_fallback = if branch.eq_ignore_ascii_case("main") {
            let fallback_raw = format!(
                "https://raw.githubusercontent.com/{}/{}/master/{}",
                owner, repo, full_path
            );
            let fallback_base = if base_dir.is_empty() {
                format!("https://raw.githubusercontent.com/{}/{}/master/", owner, repo)
            } else {
                format!(
                    "https://raw.githubusercontent.com/{}/{}/master/{}/",
                    owner, repo, base_dir
                )
            };
            Some((fallback_raw, fallback_base))
        } else {
            None
        };
        return Some(PluginSource {
            plugin_id,
            raw_url,
            base_url,
            github_fallback,
        });
    }

    // 3. gitee.com
    if let Some(rest) = strip_host(cleaned, "gitee.com/") {
        let parts = split_parts(rest);
        if parts.len() < 2 {
            return None;
        }
        let owner = parts[0];
        let repo = parts[1].trim_end_matches(".git");
        let mut branch = "master".to_string();
        let mut path_parts: Vec<String> = parts[2..].iter().map(|s| s.to_string()).collect();
        if path_parts.len() >= 2 && (path_parts[0] == "raw" || path_parts[0] == "blob") {
            branch = path_parts[1].clone();
            path_parts = path_parts[2..].to_vec();
        }
        let (full_path, base_dir) = normalize_js_path(path_parts);
        let plugin_id = plugin_id_from_path(repo, &base_dir);
        let raw_url = format!(
            "https://gitee.com/{}/{}/raw/{}/{}",
            owner, repo, branch, full_path
        );
        let base_url = if base_dir.is_empty() {
            format!("https://gitee.com/{}/{}/raw/{}/", owner, repo, branch)
        } else {
            format!(
                "https://gitee.com/{}/{}/raw/{}/{}/",
                owner, repo, branch, base_dir
            )
        };
        return Some(PluginSource {
            plugin_id,
            raw_url,
            base_url,
            github_fallback: None,
        });
    }

    // 4. gitlab.com
    if let Some(rest) = strip_host(cleaned, "gitlab.com/") {
        let parts = split_parts(rest);
        if parts.len() < 2 {
            return None;
        }
        let owner = parts[0];
        let repo = parts[1].trim_end_matches(".git");
        let mut branch = "main".to_string();
        let mut path_parts: Vec<String> = parts[2..].iter().map(|s| s.to_string()).collect();
        if path_parts.first().map(|s| s.as_str()) == Some("-") {
            path_parts.remove(0);
        }
        if path_parts.len() >= 2 && path_parts[0] == "raw" {
            branch = path_parts[1].clone();
            path_parts = path_parts[2..].to_vec();
        }
        let (full_path, base_dir) = normalize_js_path(path_parts);
        let plugin_id = plugin_id_from_path(repo, &base_dir);
        let raw_url = format!(
            "https://gitlab.com/{}/{}/-/raw/{}/{}",
            owner, repo, branch, full_path
        );
        let base_url = if base_dir.is_empty() {
            format!(
                "https://gitlab.com/{}/{}/-/raw/{}/",
                owner, repo, branch
            )
        } else {
            format!(
                "https://gitlab.com/{}/{}/-/raw/{}/{}/",
                owner, repo, branch, base_dir
            )
        };
        return Some(PluginSource {
            plugin_id,
            raw_url,
            base_url,
            github_fallback: None,
        });
    }

    // 5. 直链
    if lower.starts_with("http://") || lower.starts_with("https://") {
        let last_slash = cleaned.rfind('/')?;
        let base_url = cleaned[..=last_slash].to_string();
        let path_without_slash = &cleaned[..last_slash];
        let candidate_name = path_without_slash
            .rsplit('/')
            .next()
            .unwrap_or("plugin");
        return Some(PluginSource {
            plugin_id: sanitize_plugin_id(candidate_name),
            raw_url: cleaned.to_string(),
            base_url,
            github_fallback: None,
        });
    }

    None
}

fn resolve_url(base_url: &str, rel_path: &str) -> String {
    let trimmed = rel_path
        .trim()
        .trim_start_matches("./")
        .trim_start_matches('/');
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        return trimmed.to_string();
    }
    let base = if base_url.ends_with('/') {
        base_url.to_string()
    } else {
        format!("{}/", base_url)
    };
    format!("{}{}", base, trimmed)
}

fn http_get_bytes(url: &str, timeout_ms: u32) -> Result<Option<Vec<u8>>, String> {
    let (status, status_text, _headers, bytes) =
        perform_http_request(url, "GET", &HashMap::new(), &[], timeout_ms)?;
    if status == 200 && !bytes.is_empty() {
        Ok(Some(bytes))
    } else {
        if status != 200 {
            tracing::debug!("下载失败 HTTP {} {}: {}", status, status_text, url);
        }
        Ok(None)
    }
}

fn download_index_js(source: &PluginSource) -> Result<(String, String), String> {
    if let Some(bytes) = http_get_bytes(&source.raw_url, 15000)? {
        return Ok((
            String::from_utf8_lossy(&bytes).to_string(),
            source.base_url.clone(),
        ));
    }
    if let Some((fallback_raw, fallback_base)) = &source.github_fallback {
        tracing::info!("main 分支未命中，尝试 master 分支: {}", fallback_raw);
        if let Some(bytes) = http_get_bytes(fallback_raw, 15000)? {
            return Ok((
                String::from_utf8_lossy(&bytes).to_string(),
                fallback_base.clone(),
            ));
        }
    }
    Err(format!("下载插件脚本失败: {}", source.raw_url))
}

fn collect_resource_paths(meta: &Value, captured: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut push = |path: &str| {
        let path = path.trim();
        if path.is_empty() || is_preset_icon(path) {
            return;
        }
        if seen.insert(path.to_string()) {
            out.push(path.to_string());
        }
    };

    if let Some(obj) = meta.as_object() {
        if let Some(dyn_lib) = obj.get("dynamic_library") {
            if let Some(map) = dyn_lib.as_object() {
                for value in map.values() {
                    if let Some(s) = value.as_str() {
                        push(s);
                    } else if let Some(lib) = value.as_object() {
                        if let Some(p) = lib.get("path").and_then(|v| v.as_str()) {
                            push(p);
                        }
                        if let Some(p) = lib.get("lib_path").and_then(|v| v.as_str()) {
                            push(p);
                        }
                    }
                }
                if let Some(p) = map.get("lib_path").and_then(|v| v.as_str()) {
                    push(p);
                }
            }
        }
        if let Some(native) = obj.get("native") {
            match native {
                Value::String(s) => push(s),
                Value::Array(arr) => {
                    for item in arr {
                        if let Some(s) = item.as_str() {
                            push(s);
                        } else if let Some(p) = item.get("path").and_then(|v| v.as_str()) {
                            push(p);
                        }
                    }
                }
                Value::Object(map) => {
                    for value in map.values() {
                        if let Some(s) = value.as_str() {
                            push(s);
                        } else if let Some(p) = value.get("path").and_then(|v| v.as_str()) {
                            push(p);
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(icon) = obj.get("icon").and_then(|v| v.as_str()) {
            push(icon);
        }
        for key in ["assets", "resources", "files"] {
            if let Some(arr) = obj.get(key).and_then(|v| v.as_array()) {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        push(s);
                    }
                }
            }
        }
    }
    for path in captured {
        push(path);
    }
    out
}

struct AnalyzedModule {
    meta: PluginMetadata,
    resources: Vec<String>,
}

fn analyze_plugin_module(code: &str) -> Result<AnalyzedModule, String> {
    let rt = Runtime::new().map_err(|err| format!("创建 QuickJS Runtime 失败: {}", err))?;
    let ctx = Context::full(&rt).map_err(|err| format!("创建 QuickJS Context 失败: {}", err))?;

    ctx.with(|ctx| -> Result<AnalyzedModule, String> {
        let _ = ctx.eval::<(), _>(
            r#"
            globalThis.__captured_icons = [];
            globalThis.launcher = {
              cache_icon: function (p) { globalThis.__captured_icons.push(String(p)); return p; },
              log: { info: function () {}, warn: function () {}, error: function () {}, debug: function () {} }
            };
            globalThis.self = {
              get_config: function () { return {}; },
              cache_icon: function (p) { globalThis.__captured_icons.push(String(p)); return p; }
            };
            globalThis.console = { log: function () {}, info: function () {}, warn: function () {}, error: function () {}, debug: function () {} };
            "#,
        );

        let module = Module::declare(ctx.clone(), "plugin_install", code.to_string())
            .map_err(|err| format!("插件模块声明失败: {}", err))?;
        let (module, _) = module
            .eval()
            .map_err(|err| format!("插件模块执行失败: {}", err))?;

        let meta_obj = module
            .get::<_, Object>("metadata")
            .map_err(|_| "插件缺少 metadata 导出".to_string())?;
        let name = meta_obj.get::<_, String>("name").unwrap_or_default();
        let prefix = meta_obj.get::<_, String>("prefix").unwrap_or_default();

        let meta_json = ctx
            .json_stringify(meta_obj.into_value())
            .ok()
            .flatten()
            .and_then(|s| s.to_string().ok())
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .unwrap_or(Value::Null);

        // 执行 on_setup 收集 cache_icon 资源路径（失败忽略）
        if let Ok(setup_fn) = module.get::<_, Function>("on_setup") {
            let _ = setup_fn.call::<_, ()>(());
        }

        let captured: Vec<String> = ctx
            .eval::<String, _>("JSON.stringify(globalThis.__captured_icons || [])")
            .ok()
            .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
            .unwrap_or_default();

        let resources = collect_resource_paths(&meta_json, &captured);
        Ok(AnalyzedModule {
            meta: PluginMetadata { name, prefix },
            resources,
        })
    })
}

/// 下载并安装插件到 `base_dir/<plugin_id>`，返回插件元信息（配置写入由调用方完成）。
pub fn install_plugin(address: &str, base_dir: &Path) -> Result<InstalledPlugin, String> {
    install_plugin_with_progress(address, base_dir, |_, _| {})
}

/// 解析本地 index.js 文件路径（支持 file:// 前缀）；不是本地文件时返回 None。
fn local_index_path(address: &str) -> Option<PathBuf> {
    let trimmed = address.trim();
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        return None;
    }
    let path_str = if let Some(rest) = trimmed.strip_prefix("file://") {
        rest.strip_prefix('/').unwrap_or(rest)
    } else {
        trimmed
    };
    let path = PathBuf::from(path_str);
    if path.is_file() { Some(path) } else { None }
}

fn install_plugin_from_local<F: Fn(u32, &str)>(
    index_path: &Path,
    base_dir: &Path,
    progress: &F,
) -> Result<InstalledPlugin, String> {
    progress(5, "正在读取本地插件脚本...");
    let code = std::fs::read_to_string(index_path)
        .map_err(|err| format!("读取本地插件脚本失败 ({:?}): {}", index_path, err))?;
    progress(25, "正在解析插件模块...");
    let analyzed = analyze_plugin_module(&code)?;
    progress(35, "正在准备插件目录...");

    let source_dir = index_path.parent().unwrap_or_else(|| Path::new("."));
    let dir_name = source_dir
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("plugin");
    let plugin_id = sanitize_plugin_id(dir_name);
    let target_dir = base_dir.join(&plugin_id);
    let existed = target_dir.exists();
    std::fs::create_dir_all(&target_dir)
        .map_err(|err| format!("创建插件目录失败 ({:?}): {}", target_dir, err))?;

    let result = (|| -> Result<InstalledPlugin, String> {
        let total = analyzed.resources.len();
        for (idx, rel_path) in analyzed.resources.iter().enumerate() {
            let filename = Path::new(rel_path)
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("");
            if filename.is_empty() || filename == ".." || filename == "." {
                continue;
            }
            let pct = if total > 0 {
                40 + ((idx + 1) as u32 * 45 / total as u32)
            } else {
                85
            };
            progress(
                pct.min(85),
                &format!("正在复制依赖 ({}/{}): {}", idx + 1, total, filename),
            );
            let dest = target_dir.join(filename);
            let trimmed_path = rel_path.trim();
            if trimmed_path.starts_with("http://") || trimmed_path.starts_with("https://") {
                match http_get_bytes(trimmed_path, 30000) {
                    Ok(Some(bytes)) => {
                        if let Err(err) = std::fs::write(&dest, &bytes) {
                            tracing::warn!("写入插件资源失败 ({:?}): {}", dest, err);
                        }
                    }
                    Ok(None) => tracing::warn!("下载插件资源失败: {}", trimmed_path),
                    Err(err) => tracing::warn!("下载插件资源失败: {} ({})", trimmed_path, err),
                }
                continue;
            }
            let src = if Path::new(rel_path).is_absolute() {
                PathBuf::from(rel_path)
            } else {
                source_dir.join(rel_path)
            };
            if src == dest {
                continue;
            }
            if src.is_file() {
                if let Err(err) = std::fs::copy(&src, &dest) {
                    tracing::warn!("复制插件资源失败 ({:?} -> {:?}): {}", src, dest, err);
                }
            } else {
                tracing::warn!("本地插件资源不存在: {:?}", src);
            }
        }

        progress(90, "正在写入插件文件...");
        let index_dest = target_dir.join("index.js");
        if index_dest != index_path {
            std::fs::write(&index_dest, code.as_bytes())
                .map_err(|err| format!("写入插件脚本失败 ({:?}): {}", index_dest, err))?;
        }

        let name = if analyzed.meta.name.is_empty() {
            plugin_id.clone()
        } else {
            analyzed.meta.name.clone()
        };
        progress(100, "安装完成");
        Ok(InstalledPlugin {
            id: plugin_id.clone(),
            name,
            prefix: analyzed.meta.prefix.clone(),
            rel_path: format!("plugins/{}", plugin_id),
        })
    })();

    if result.is_err() && !existed {
        let _ = std::fs::remove_dir_all(&target_dir);
    }
    result
}

/// 带进度回调的安装流程。回调参数为 (百分比 0..=100, 阶段描述)。
///
/// `address` 支持 GitHub / Gitee / GitLab / 直链 index.js 地址，也支持本地 index.js 文件路径
/// （含 `file://` 前缀）；本地安装时会把同目录下的依赖资源复制到插件目录。
pub fn install_plugin_with_progress<F: Fn(u32, &str)>(
    address: &str,
    base_dir: &Path,
    progress: F,
) -> Result<InstalledPlugin, String> {
    let trimmed = address.trim();
    if let Some(local) = local_index_path(trimmed) {
        return install_plugin_from_local(&local, base_dir, &progress);
    }
    progress(5, "正在下载插件脚本...");
    let source =
        resolve_plugin_url(trimmed).ok_or_else(|| format!("无效的插件地址: {}", address))?;
    let (code, base_url) = download_index_js(&source)?;
    progress(25, "正在解析插件模块...");
    let analyzed = analyze_plugin_module(&code)?;
    progress(35, "正在准备插件目录...");

    let plugin_id = source.plugin_id.clone();
    let target_dir = base_dir.join(&plugin_id);
    let existed = target_dir.exists();
    std::fs::create_dir_all(&target_dir)
        .map_err(|err| format!("创建插件目录失败 ({:?}): {}", target_dir, err))?;

    let result = (|| -> Result<InstalledPlugin, String> {
        let total = analyzed.resources.len();
        for (idx, rel_path) in analyzed.resources.iter().enumerate() {
            let filename = Path::new(rel_path)
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("");
            if filename.is_empty() || filename == ".." || filename == "." {
                continue;
            }
            let pct = if total > 0 {
                40 + ((idx + 1) as u32 * 45 / total as u32)
            } else {
                85
            };
            progress(
                pct.min(85),
                &format!("正在下载依赖 ({}/{}): {}", idx + 1, total, filename),
            );
            let file_url = resolve_url(&base_url, rel_path);
            match http_get_bytes(&file_url, 30000) {
                Ok(Some(bytes)) => {
                    let dest = target_dir.join(filename);
                    if let Err(err) = std::fs::write(&dest, &bytes) {
                        tracing::warn!("写入插件资源失败 ({:?}): {}", dest, err);
                    }
                }
                Ok(None) => tracing::warn!("下载插件资源失败: {}", file_url),
                Err(err) => tracing::warn!("下载插件资源失败: {} ({})", file_url, err),
            }
        }

        progress(90, "正在写入插件文件...");
        let index_path = target_dir.join("index.js");
        std::fs::write(&index_path, code.as_bytes())
            .map_err(|err| format!("写入插件脚本失败 ({:?}): {}", index_path, err))?;

        let name = if analyzed.meta.name.is_empty() {
            plugin_id.clone()
        } else {
            analyzed.meta.name.clone()
        };
        progress(100, "安装完成");
        Ok(InstalledPlugin {
            id: plugin_id.clone(),
            name,
            prefix: analyzed.meta.prefix.clone(),
            rel_path: format!("plugins/{}", plugin_id),
        })
    })();

    if result.is_err() && !existed {
        let _ = std::fs::remove_dir_all(&target_dir);
    }
    result
}
