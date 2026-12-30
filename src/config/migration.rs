//! 配置文件版本迁移。
//!
//! `config_version` 与程序版本对齐（取自 `CARGO_PKG_VERSION`）。启动时比较文件内
//! 记录与当前程序版本：
//!
//! - 相等：不做任何改动，也不碰磁盘；
//! - 文件更旧（或缺该键）：备份原文件，把模板中缺失的配置项（连同注释）补写到
//!   对应用户文件里，然后更新 `config_version`；
//! - 文件更新：说明用户在用新版本的配置跑旧程序，只警告、不写回，避免降级覆盖；
//! - 文件无法解析：备份为 `*.broken-<时间戳>` 后用最新模板重建，保证程序仍能启动。

use std::cmp::Ordering;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use toml_edit::{DocumentMut, Item, Table, value};
use tracing::warn;

use super::template;

/// 配置格式版本，直接与程序版本对齐
pub const CONFIG_VERSION: &str = env!("CARGO_PKG_VERSION");

/// 文件缺少 `config_version` 时使用的兜底版本，视作比任何正式版本都旧
const UNVERSIONED: &str = "0.0.0";

/// 普通迁移备份保留份数
const BACKUP_KEEP: usize = 3;

/// 一次迁移的结果，用于日志与测试
#[derive(Debug, Clone)]
pub struct MigrationOutcome {
    /// 迁移前的版本（缺省为 0.0.0）
    pub from: String,
    /// 本次补入的配置项路径，如 `general.auto_start`
    pub added: Vec<String>,
    /// 备份文件路径
    pub backup: Option<PathBuf>,
    /// 原文件无法解析、已被重建
    pub recovered: bool,
}

/// 按需迁移配置文件；无需迁移时返回 `Ok(None)`。
pub fn migrate_if_needed(path: &Path) -> Result<Option<MigrationOutcome>, String> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("读取配置文件失败 ({path:?}): {err}")),
    };

    let mut doc = match text.parse::<DocumentMut>() {
        Ok(doc) => doc,
        Err(err) => {
            warn!("配置文件无法解析，正在备份并重建: {err}");
            let backup = recover_broken(path)?;
            return Ok(Some(MigrationOutcome {
                from: UNVERSIONED.to_string(),
                added: Vec::new(),
                backup: Some(backup),
                recovered: true,
            }));
        }
    };

    let file_version = doc
        .as_table()
        .get("config_version")
        .and_then(Item::as_str)
        .unwrap_or(UNVERSIONED)
        .to_string();

    match compare_versions(&file_version, CONFIG_VERSION) {
        Ordering::Equal => return Ok(None),
        Ordering::Greater => {
            warn!("配置版本 {file_version} 高于程序版本 {CONFIG_VERSION}，跳过迁移以免降级覆盖");
            return Ok(None);
        }
        Ordering::Less => {}
    }

    let backup = backup_file(path, &format!("bak-v{file_version}"))?;
    prune_backups(path, BACKUP_KEEP);

    let template = template::default_config_content()
        .parse::<DocumentMut>()
        .map_err(|err| format!("内嵌默认模板无法解析: {err}"))?;

    let mut added = Vec::new();
    apply_document(doc.as_table_mut(), template.as_table(), &mut added);

    write_atomic(path, &doc.to_string())?;

    Ok(Some(MigrationOutcome {
        from: file_version,
        added,
        backup: Some(backup),
        recovered: false,
    }))
}

/// 备份损坏的配置文件，并用最新模板重建。
pub fn recover_broken(path: &Path) -> Result<PathBuf, String> {
    let backup = backup_file(path, &format!("broken-{}", timestamp()))?;
    fs::write(path, template::default_config_content())
        .map_err(|err| format!("重建配置文件失败 ({path:?}): {err}"))?;
    Ok(backup)
}

/// 把模板中缺失的内容补进用户文档，并写入当前版本号。
fn apply_document(dst: &mut Table, template: &Table, added: &mut Vec<String>) {
    let has_version = dst.get("config_version").is_some();
    // 版本键要占用文档首个位置，先把用户文件头的注释块取下来暂存，避免重复
    let header = if has_version {
        String::new()
    } else {
        take_document_header(dst)
    };

    merge_tables(dst, template, "", added, !has_version);

    if has_version {
        if let Some(item) = dst.get_mut("config_version") {
            *item = value(CONFIG_VERSION);
        }
    } else {
        let version_comment = template
            .get_key_value("config_version")
            .map(|(key, _)| adjacent_comment_block(key_prefix(key)))
            .unwrap_or_default();
        let prefix = compose_version_prefix(&header, &version_comment);

        dst.insert("config_version", value(CONFIG_VERSION));
        if let Some((mut key, _)) = dst.get_key_value_mut("config_version") {
            key.leaf_decor_mut().set_prefix(prefix);
        }
    }

    // TOML 中 `key = value` 只有在所有 table 之前才属于顶层，需要显式排序
    dst.sort_values();
}

/// 递归补齐模板中存在、用户文件缺失的配置项，保留用户原有内容与顺序。
///
/// `skip_root_version` 为真时跳过顶层的 `config_version`，由调用方单独处理。
fn merge_tables(
    dst: &mut Table,
    template: &Table,
    prefix: &str,
    added: &mut Vec<String>,
    skip_root_version: bool,
) {
    for (key, template_item) in template.iter() {
        if skip_root_version && prefix.is_empty() && key == "config_version" {
            continue;
        }

        let path = if prefix.is_empty() {
            key.to_string()
        } else {
            format!("{prefix}.{key}")
        };

        match dst.get_mut(key) {
            Some(dst_item) => {
                if let (Some(dst_table), Some(template_table)) =
                    (dst_item.as_table_mut(), template_item.as_table())
                {
                    merge_tables(dst_table, template_table, &path, added, false);
                }
                // 同名但类型不同的自定义项：保留用户写法，交给 serde 决定是否生效
            }
            None => {
                dst.insert(key, template_item.clone());
                if let Some((template_key, _)) = template.get_key_value(key) {
                    let comment = adjacent_comment_block(key_prefix(template_key));
                    if let Some((mut dst_key, _)) = dst.get_key_value_mut(key) {
                        dst_key.leaf_decor_mut().set_prefix(comment);
                    }
                }
                added.push(path);
            }
        }
    }
}

/// 取走文档第一项前置的注释块（如文件头部说明），改由版本键承载。
fn take_document_header(table: &mut Table) -> String {
    let Some(first_key) = table.iter().next().map(|(key, _)| key.to_string()) else {
        return String::new();
    };

    // 注释装饰的位置随首项类型变化：标量挂在键上，表挂在表自身
    let prefix = {
        let Some((key, item)) = table.get_key_value(&first_key) else {
            return String::new();
        };
        match item.as_table() {
            Some(first_table) => first_table
                .decor()
                .prefix()
                .and_then(|prefix| prefix.as_str())
                .unwrap_or("")
                .to_string(),
            None => key
                .leaf_decor()
                .prefix()
                .and_then(|prefix| prefix.as_str())
                .unwrap_or("")
                .to_string(),
        }
    };

    let (header, rest) = split_leading_block(&prefix);
    if header.is_empty() {
        return header;
    }

    // 表格渲染时自身会补一个换行，这里只需补出原本的空行
    let replacement = if rest.is_empty() {
        "\n".to_string()
    } else {
        format!("\n{rest}\n")
    };

    if let Some((mut key, item)) = table.get_key_value_mut(&first_key) {
        match item.as_table_mut() {
            Some(first_table) => first_table.decor_mut().set_prefix(replacement),
            None => key.leaf_decor_mut().set_prefix(replacement),
        }
    }

    header
}

fn key_prefix(key: &toml_edit::Key) -> &str {
    key.leaf_decor()
        .prefix()
        .and_then(|prefix| prefix.as_str())
        .unwrap_or("")
}

/// 把前置空白拆成「首个注释块」与剩余部分，跳过键前的那一个换行。
fn split_leading_block(prefix: &str) -> (String, String) {
    let lines: Vec<&str> = prefix.split('\n').collect();
    let Some(start) = lines.iter().position(|line| !line.trim().is_empty()) else {
        return (String::new(), String::new());
    };
    let Some(end) = lines[start..]
        .iter()
        .position(|line| line.trim().is_empty())
        .map(|offset| start + offset)
    else {
        return (lines[start..].join("\n"), String::new());
    };

    let header = lines[start..end].join("\n");
    let rest = lines[end + 1..].join("\n");
    (header, rest.trim_matches('\n').to_string())
}

/// 只保留与外层注释段相邻的那一块（模板里版本键上方同时有文件头 banner）。
fn adjacent_comment_block(prefix: &str) -> String {
    let lines: Vec<&str> = prefix.split('\n').collect();

    let mut end = lines.len();
    while end > 0 && lines[end - 1].trim().is_empty() {
        end -= 1;
    }

    let mut start = end;
    while start > 0 && !lines[start - 1].trim().is_empty() {
        start -= 1;
    }

    let block = lines[start..end].join("\n");
    let block = block.trim_end_matches('\n');
    if block.trim().is_empty() {
        String::new()
    } else {
        format!("{block}\n")
    }
}

fn compose_version_prefix(header: &str, comment: &str) -> String {
    let mut prefix = String::new();

    if !header.is_empty() {
        prefix.push_str(header);
        prefix.push('\n');
        if !comment.is_empty() {
            prefix.push('\n');
        }
    }

    prefix.push_str(comment);

    // 既无文件头也无注释时仍需保证键前有换行
    if prefix.is_empty() {
        prefix.push('\n');
    }
    prefix
}

fn compare_versions(a: &str, b: &str) -> Ordering {
    match (parse_version(a), parse_version(b)) {
        (Some(a), Some(b)) => a.cmp(&b),
        // 版本号无法识别时按「更旧」处理，走一次迁移把版本更新为合法值
        _ => Ordering::Less,
    }
}

fn parse_version(version: &str) -> Option<(u64, u64, u64)> {
    let core = version.split(['-', '+']).next()?;
    let mut parts = core.split('.');

    let major = parts.next()?.trim().parse().ok()?;
    let minor = parts.next().unwrap_or("0").trim().parse().ok()?;
    let patch = parts.next().unwrap_or("0").trim().parse().ok()?;

    Some((major, minor, patch))
}

fn backup_file(path: &Path, suffix: &str) -> Result<PathBuf, String> {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("config.toml");
    let backup = path.with_file_name(format!("{file_name}.{suffix}"));

    fs::copy(path, &backup).map_err(|err| format!("备份配置文件失败 ({backup:?}): {err}"))?;
    Ok(backup)
}

/// 只保留最近 `keep` 份迁移备份，避免配置目录持续膨胀。
fn prune_backups(path: &Path, keep: usize) {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("config.toml");
    let prefix = format!("{file_name}.bak-v");

    let Some(dir) = path.parent() else {
        return;
    };
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };

    let mut backups: Vec<(SystemTime, PathBuf)> = entries
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(&prefix))
        })
        .filter_map(|entry| {
            let modified = entry.metadata().ok()?.modified().ok()?;
            Some((modified, entry.path()))
        })
        .collect();

    if backups.len() <= keep {
        return;
    }

    backups.sort_by_key(|backup| std::cmp::Reverse(backup.0));
    for (_, stale) in backups.into_iter().skip(keep) {
        let _ = fs::remove_file(stale);
    }
}

/// 先写临时文件再改名，避免写入中途失败把配置写坏。
pub(crate) fn write_atomic(path: &Path, content: &str) -> Result<(), String> {
    let tmp = path.with_extension("toml.tmp");
    fs::write(&tmp, content).map_err(|err| format!("写入临时配置失败 ({tmp:?}): {err}"))?;

    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("替换配置文件失败 ({path:?}): {err}"));
    }
    Ok(())
}

fn timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_parsing_ignores_pre_release_suffix() {
        assert_eq!(parse_version("0.1.1"), Some((0, 1, 1)));
        assert_eq!(parse_version("1.2"), Some((1, 2, 0)));
        assert_eq!(parse_version("0.2.0-pre"), Some((0, 2, 0)));
        assert_eq!(parse_version("abc"), None);
    }

    #[test]
    fn newer_file_version_is_not_downgraded() {
        assert_eq!(
            compare_versions("99.0.0", CONFIG_VERSION),
            Ordering::Greater
        );
        assert_eq!(compare_versions("0.0.1", CONFIG_VERSION), Ordering::Less);
        assert_eq!(
            compare_versions(CONFIG_VERSION, CONFIG_VERSION),
            Ordering::Equal
        );
    }
}
