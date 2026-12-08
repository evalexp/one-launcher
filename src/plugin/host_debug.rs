//! 插件调试能力：进程内存 / 句柄 / 线程 / QuickJS 运行时统计，以及 minidump 导出。
//!
//! 全部接口都是「主动调用才执行」，宿主不会在后台周期性采样或写盘。
//!
//! minidump 用于事后分析难以复现的内存异常：`dump()` 通过 `MiniDumpWriteDump`
//! 把当前进程的完整内存与句柄表写入 `.dmp` 文件，可直接交给 WinDbg / Visual
//! Studio 打开。注意 full dump 会包含进程内存中的敏感数据，仅本地分析使用。

use std::fs::File;
use std::io::Write;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rquickjs::function::Opt;
use rquickjs::{Ctx, Function, Object};
use serde_json::{Value, json};

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Diagnostics::Debug::{
    MINIDUMP_TYPE, MiniDumpWithFullMemory, MiniDumpWithHandleData, MiniDumpWriteDump,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::Threading::{GR_GDIOBJECTS, GR_USEROBJECTS, GetGuiResources};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, GetProcessHandleCount,
};

/// 采样一次进程内存（字节）
fn memory_stats() -> Value {
    unsafe {
        let mut counters = PROCESS_MEMORY_COUNTERS_EX::default();
        let result = GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut counters as *mut _ as *mut PROCESS_MEMORY_COUNTERS,
            std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        );

        if result.is_err() {
            return json!({ "error": "GetProcessMemoryInfo 调用失败" });
        }

        json!({
            "private_bytes": counters.PrivateUsage as u64,
            "working_set_bytes": counters.WorkingSetSize as u64,
            "peak_working_set_bytes": counters.PeakWorkingSetSize as u64,
            "pagefile_bytes": counters.PagefileUsage as u64,
            "peak_pagefile_bytes": counters.PeakPagefileUsage as u64,
            "page_faults": counters.PageFaultCount as u64,
        })
    }
}

/// 采样一次句柄占用：内核句柄 / GDI 对象 / USER 对象
fn handle_stats() -> Value {
    unsafe {
        let mut kernel = 0u32;
        let _ = GetProcessHandleCount(GetCurrentProcess(), &mut kernel);
        let gdi = GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS);
        let user = GetGuiResources(GetCurrentProcess(), GR_USEROBJECTS);
        json!({ "kernel": kernel, "gdi": gdi, "user": user })
    }
}

/// 当前进程的线程总数与线程 ID 列表
fn thread_stats() -> Value {
    let mut ids: Vec<u32> = Vec::new();

    unsafe {
        if let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) {
            let pid = GetCurrentProcessId();
            let mut entry = THREADENTRY32 {
                dwSize: std::mem::size_of::<THREADENTRY32>() as u32,
                ..Default::default()
            };

            if Thread32First(snapshot, &mut entry).is_ok() {
                loop {
                    if entry.th32OwnerProcessID == pid {
                        ids.push(entry.th32ThreadID);
                    }
                    if Thread32Next(snapshot, &mut entry).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snapshot);
        }
    }

    json!({ "count": ids.len(), "ids": ids })
}

/// QuickJS 运行时内存统计
///
/// `Ctx` 本身没有暴露 `Runtime`，这里通过 raw 指针取回关联运行时后统计，
/// 不需要把 `Runtime` 引用带进闭包（它不满足 `'static`）。
fn runtime_stats(ctx: &Ctx<'_>) -> Value {
    let usage = unsafe {
        let runtime = rquickjs_sys::JS_GetRuntime(ctx.as_raw().as_ptr());
        let mut usage = std::mem::MaybeUninit::<rquickjs_sys::JSMemoryUsage>::uninit();
        rquickjs_sys::JS_ComputeMemoryUsage(runtime, usage.as_mut_ptr());
        usage.assume_init()
    };
    json!({
        "malloc_size": usage.malloc_size,
        "malloc_count": usage.malloc_count,
        "memory_used_size": usage.memory_used_size,
        "memory_used_count": usage.memory_used_count,
        "atom_count": usage.atom_count,
        "str_count": usage.str_count,
        "str_size": usage.str_size,
        "obj_count": usage.obj_count,
        "obj_size": usage.obj_size,
        "prop_count": usage.prop_count,
        "shape_count": usage.shape_count,
        "js_func_count": usage.js_func_count,
        "array_count": usage.array_count,
    })
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

/// 一次性汇总所有指标
fn snapshot(ctx: &Ctx<'_>) -> Value {
    json!({
        "timestamp_ms": now_ms(),
        "pid": std::process::id(),
        "memory": memory_stats(),
        "handles": handle_stats(),
        "threads": thread_stats(),
        "runtime": runtime_stats(ctx),
    })
}

/// 把 serde_json 的值转换为 QuickJS 值
fn json_to_js<'js>(ctx: &Ctx<'js>, value: &Value) -> rquickjs::Result<rquickjs::Value<'js>> {
    match value {
        Value::Null => Ok(rquickjs::Value::new_null(ctx.clone())),
        Value::Bool(b) => Ok(rquickjs::Value::new_bool(ctx.clone(), *b)),
        Value::Number(number) => {
            // JS 只有 f64 数值类型，字节级数值也在精确范围内
            let as_float = number.as_f64().unwrap_or(0.0);
            Ok(rquickjs::Value::new_float(ctx.clone(), as_float))
        }
        Value::String(text) => Ok(rquickjs::Value::from_string(rquickjs::String::from_str(
            ctx.clone(),
            text,
        )?)),
        Value::Array(items) => {
            let array = rquickjs::Array::new(ctx.clone())?;
            for (index, item) in items.iter().enumerate() {
                array.set(index, json_to_js(ctx, item)?)?;
            }
            Ok(array.into_value())
        }
        Value::Object(map) => {
            let object = Object::new(ctx.clone())?;
            for (key, item) in map {
                object.set(key.as_str(), json_to_js(ctx, item)?)?;
            }
            Ok(object.into_value())
        }
    }
}

/// 解析输出路径：相对路径基于插件目录，绝对路径原样使用
fn resolve_output(plugin_dir: &Path, path: &str) -> PathBuf {
    let candidate = Path::new(path);
    if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        plugin_dir.join(candidate)
    }
}

/// 写一份完整内存转储（含句柄表），返回 (路径, 字节数)
fn write_dump(path: &Path) -> Result<u64, String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|err| format!("创建导出目录失败 ({parent:?}): {err}"))?;
    }

    let file = File::create(path).map_err(|err| format!("创建转储文件失败 ({path:?}): {err}"))?;
    let handle = HANDLE(file.as_raw_handle() as _);
    let dump_type = MINIDUMP_TYPE(MiniDumpWithFullMemory.0 | MiniDumpWithHandleData.0);

    unsafe {
        MiniDumpWriteDump(
            GetCurrentProcess(),
            GetCurrentProcessId(),
            handle,
            dump_type,
            None,
            None,
            None,
        )
        .map_err(|err| format!("MiniDumpWriteDump 失败: {err}"))?;
    }

    file.sync_all()
        .map_err(|err| format!("刷新转储文件失败: {err}"))?;
    Ok(file.metadata().map(|meta| meta.len()).unwrap_or(0))
}

/// 注册 `launcher.debug` 命名空间
pub fn register_debug<'js>(
    ctx: &Ctx<'js>,
    debug: &Object<'js>,
    plugin_dir: &Path,
) -> rquickjs::Result<()> {
    let output: Arc<Mutex<Option<PathBuf>>> = Arc::new(Mutex::new(None));

    let memory_fn = Function::new(
        ctx.clone(),
        |ctx: Ctx<'js>| -> rquickjs::Result<rquickjs::Value<'js>> {
            json_to_js(&ctx, &memory_stats())
        },
    )?;
    debug.set("memory", memory_fn)?;

    let handles_fn = Function::new(
        ctx.clone(),
        |ctx: Ctx<'js>| -> rquickjs::Result<rquickjs::Value<'js>> {
            json_to_js(&ctx, &handle_stats())
        },
    )?;
    debug.set("handles", handles_fn)?;

    let threads_fn = Function::new(
        ctx.clone(),
        |ctx: Ctx<'js>| -> rquickjs::Result<rquickjs::Value<'js>> {
            json_to_js(&ctx, &thread_stats())
        },
    )?;
    debug.set("threads", threads_fn)?;

    let runtime_fn = Function::new(
        ctx.clone(),
        |ctx: Ctx<'js>| -> rquickjs::Result<rquickjs::Value<'js>> {
            json_to_js(&ctx, &runtime_stats(&ctx))
        },
    )?;
    debug.set("runtime", runtime_fn)?;

    let snapshot_fn = Function::new(
        ctx.clone(),
        |ctx: Ctx<'js>| -> rquickjs::Result<rquickjs::Value<'js>> {
            json_to_js(&ctx, &snapshot(&ctx))
        },
    )?;
    debug.set("snapshot", snapshot_fn)?;

    // 设置输出目录（dump 与统计文件都放在这里）
    let set_output_state = output.clone();
    let plugin_dir_buf = plugin_dir.to_path_buf();
    let set_output_fn = Function::new(
        ctx.clone(),
        move |path: String| -> rquickjs::Result<String> {
            let resolved = resolve_output(&plugin_dir_buf, &path);
            *set_output_state.lock().unwrap() = Some(resolved.clone());
            Ok(resolved.to_string_lossy().to_string())
        },
    )?;
    debug.set("set_output", set_output_fn)?;

    let get_output_state = output.clone();
    let get_output_fn = Function::new(ctx.clone(), move || -> rquickjs::Result<String> {
        let state = get_output_state.lock().unwrap();
        Ok(state
            .as_ref()
            .map(|path| path.to_string_lossy().to_string())
            .unwrap_or_default())
    })?;
    debug.set("get_output", get_output_fn)?;

    // 生成 minidump：文件名可指定，缺省用 dump-<时间戳>.dmp
    let dump_state = output.clone();
    let dump_dir = plugin_dir.to_path_buf();
    let dump_fn = Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>, name: Opt<String>| -> rquickjs::Result<rquickjs::Value<'js>> {
            let dir = dump_state
                .lock()
                .unwrap()
                .clone()
                .unwrap_or_else(|| dump_dir.clone());

            let file_name = name
                .0
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| format!("dump-{}.dmp", now_ms()));
            let path = if Path::new(&file_name).is_absolute() {
                PathBuf::from(&file_name)
            } else {
                dir.join(&file_name)
            };

            let result = write_dump(&path);
            let payload = match result {
                Ok(size) => json!({
                    "path": path.to_string_lossy(),
                    "bytes": size,
                    "ok": true,
                }),
                Err(err) => json!({ "path": path.to_string_lossy(), "ok": false, "error": err }),
            };
            json_to_js(&ctx, &payload)
        },
    )?;
    debug.set("dump", dump_fn)?;

    // 追加一行统计快照到 JSONL，便于观察长期趋势（不写内存映像）
    let export_state = output.clone();
    let export_dir = plugin_dir.to_path_buf();
    let export_fn = Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>, label: Opt<String>| -> rquickjs::Result<rquickjs::Value<'js>> {
            let dir = export_state
                .lock()
                .unwrap()
                .clone()
                .unwrap_or_else(|| export_dir.clone());

            let mut record = snapshot(&ctx);
            if let (Some(label), Some(map)) = (label.0, record.as_object_mut())
                && !label.trim().is_empty()
            {
                map.insert("label".to_string(), Value::String(label));
            }

            let line = match serde_json::to_string(&record) {
                Ok(line) => line,
                Err(err) => {
                    let payload = json!({ "ok": false, "error": format!("序列化失败: {err}") });
                    return json_to_js(&ctx, &payload);
                }
            };

            let path = dir.join("stats.jsonl");
            let result = (|| -> Result<u64, String> {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|err| format!("创建目录失败 ({parent:?}): {err}"))?;
                }
                let mut file = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&path)
                    .map_err(|err| format!("打开文件失败 ({path:?}): {err}"))?;
                file.write_all(line.as_bytes())
                    .and_then(|_| file.write_all(b"\n"))
                    .map_err(|err| format!("写入失败: {err}"))?;
                Ok(file.metadata().map(|meta| meta.len()).unwrap_or(0))
            })();

            let payload = match result {
                Ok(size) => json!({ "path": path.to_string_lossy(), "bytes": size, "ok": true }),
                Err(err) => json!({ "path": path.to_string_lossy(), "ok": false, "error": err }),
            };
            json_to_js(&ctx, &payload)
        },
    )?;
    debug.set("export", export_fn)?;

    Ok(())
}
