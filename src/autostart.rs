//! 开机自启动支持。
//!
//! 启动项写入 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`：这是 Windows
//! 最标准的用户级自启动方式，会出现在「任务管理器 → 启动」中，用户可直接禁用或
//! 删除，不需要管理员权限，也不涉及服务或计划任务。
//!
//! 设计上以配置文件为准、但不覆盖用户意图：只在注册表项缺失或指向旧路径时才写
//! 入，绝不清理 `Explorer\StartupApproved\Run` 下的禁用标记，因此用户在任务管理
//! 器中禁用本程序后不会被自动恢复。

use std::path::PathBuf;

use tracing::debug;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, WIN32_ERROR};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE,
    REG_SAM_FLAGS, REG_SZ, REG_VALUE_TYPE, RegCloseKey, RegCreateKeyExW, RegDeleteValueW,
    RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows::core::{HSTRING, PCWSTR};

/// 用户级自启动注册表键
pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// 「任务管理器 → 启动」中显示的项名称
pub const VALUE_NAME: &str = "OneLauncher";

/// 同步结果，便于调用方按需记录日志
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncOutcome {
    /// 本次新建或更新了启动项
    Registered,
    /// 本次移除了启动项
    Removed,
    /// 注册表已与配置一致，未做任何改动
    Unchanged,
}

/// 让注册表启动项与配置保持一致。
pub fn sync(enabled: bool) -> Result<SyncOutcome, String> {
    let existing = read_value(VALUE_NAME)?;

    if enabled {
        let command = command_line(&current_exe()?);
        if existing.as_deref() == Some(command.as_str()) {
            return Ok(SyncOutcome::Unchanged);
        }

        write_value(VALUE_NAME, &command)?;
        Ok(SyncOutcome::Registered)
    } else if existing.is_some() {
        delete_value(VALUE_NAME)?;
        Ok(SyncOutcome::Removed)
    } else {
        Ok(SyncOutcome::Unchanged)
    }
}

/// 当前可执行文件的绝对路径
fn current_exe() -> Result<PathBuf, String> {
    std::env::current_exe().map_err(|err| format!("获取程序路径失败: {err}"))
}

/// 启动命令行：带引号的绝对路径，避免安装目录含空格时启动失败。
fn command_line(exe: &std::path::Path) -> String {
    format!("\"{}\"", exe.display())
}

fn open_key(access: REG_SAM_FLAGS) -> Result<Option<HKEY>, String> {
    let subkey = HSTRING::from(RUN_KEY);
    let mut hkey = HKEY::default();
    let status = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, &subkey, 0, access, &mut hkey) };
    // Run 键在所有用户配置中都存在；缺失说明系统状态异常，按「无启动项」处理。
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    check(status, "打开自启动注册表失败")?;
    Ok(Some(hkey))
}

fn check(status: WIN32_ERROR, context: &str) -> Result<(), String> {
    status
        .ok()
        .map_err(|err| format!("{context}: {err} (0x{:08X})", status.0))
}

fn read_value(name: &str) -> Result<Option<String>, String> {
    let Some(hkey) = open_key(KEY_QUERY_VALUE)? else {
        return Ok(None);
    };

    let result = read_value_of(hkey, name);
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    result
}

fn read_value_of(hkey: HKEY, name: &str) -> Result<Option<String>, String> {
    let value_name = HSTRING::from(name);
    let mut value_type = REG_VALUE_TYPE::default();
    let mut size = 0u32;

    let status = unsafe {
        RegQueryValueExW(
            hkey,
            &value_name,
            None,
            Some(&mut value_type),
            None,
            Some(&mut size),
        )
    };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    check(status, "读取自启动注册表失败")?;

    if value_type != REG_SZ || size == 0 {
        debug!(
            "自启动注册表项类型异常（{:?}，{} 字节），忽略",
            value_type, size
        );
        return Ok(None);
    }

    let mut buffer = vec![0u8; size as usize];
    let status = unsafe {
        RegQueryValueExW(
            hkey,
            &value_name,
            None,
            Some(&mut value_type),
            Some(buffer.as_mut_ptr()),
            Some(&mut size),
        )
    };
    check(status, "读取自启动注册表失败")?;

    let units: Vec<u16> = buffer[..size as usize]
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    let end = units
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(units.len());
    Ok(Some(String::from_utf16_lossy(&units[..end])))
}

fn write_value(name: &str, command: &str) -> Result<(), String> {
    let subkey = HSTRING::from(RUN_KEY);
    let mut hkey = HKEY::default();
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            &subkey,
            0,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut hkey,
            None,
        )
    };
    check(status, "创建自启动注册表项失败")?;

    let data: Vec<u8> = command
        .encode_utf16()
        .chain(std::iter::once(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    let value_name = HSTRING::from(name);
    let status = unsafe { RegSetValueExW(hkey, &value_name, 0, REG_SZ, Some(&data)) };
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    check(status, "写入自启动注册表失败")
}

fn delete_value(name: &str) -> Result<(), String> {
    let Some(hkey) = open_key(KEY_SET_VALUE)? else {
        return Ok(());
    };

    let value_name = HSTRING::from(name);
    let status = unsafe { RegDeleteValueW(hkey, &value_name) };
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    check(status, "删除自启动注册表项失败")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_value_name() -> String {
        format!("OneLauncherTest_{}", std::process::id())
    }

    #[test]
    fn command_line_quotes_path_with_spaces() {
        let exe = std::path::Path::new(r"C:\Program Files\One Launcher\one-launcher.exe");
        assert_eq!(
            command_line(exe),
            "\"C:\\Program Files\\One Launcher\\one-launcher.exe\""
        );
    }

    #[test]
    fn registry_value_roundtrip() {
        let name = test_value_name();
        let _ = delete_value(&name);

        assert_eq!(read_value(&name).unwrap(), None);

        let command = "\"C:\\Tools\\one-launcher.exe\"";
        write_value(&name, command).unwrap();
        assert_eq!(read_value(&name).unwrap().as_deref(), Some(command));

        delete_value(&name).unwrap();
        assert_eq!(read_value(&name).unwrap(), None);

        // 重复删除应保持幂等
        delete_value(&name).unwrap();
    }
}
