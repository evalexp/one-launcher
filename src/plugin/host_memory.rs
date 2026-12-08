//! 插件内存工具：分配可传给原生函数的缓冲区。
//!
//! 原生函数需要 `char*` / `wchar_t*` 输出参数时，插件先在这里分配一块 ArrayBuffer，
//! 把它作为普通指针参数传给 DLL，再用 `read_utf16` 读取内容。缓冲区由 JS 引擎管理
//! 生命周期，宿主不需要为「输出参数」定义任何特殊语义。

use std::mem::MaybeUninit;

use rquickjs::function::Opt;
use rquickjs::{ArrayBuffer, Ctx, Exception, Function, Object};

/// 单次分配上限（64 MB），避免误传巨大值瞬间耗尽内存
const MAX_ALLOC_BYTES: usize = 64 * 1024 * 1024;

/// 单个插件 Context 的堆上限（256 MB）。
///
/// ArrayBuffer 由 JS GC 负责释放，但 GC 不是即时的；插件如果忘记复用缓冲区、
/// 在热循环里反复分配，堆会持续上涨。这里在分配前检查 QuickJS 堆占用，
/// 超过上限直接抛错，把「悄悄涨到几个 GB」变成可定位的异常。
const MAX_PLUGIN_HEAP_BYTES: i64 = 256 * 1024 * 1024;

/// 当前 Context 所属 QuickJS 运行时的堆占用（字节）
fn quickjs_heap_bytes(ctx: &Ctx<'_>) -> i64 {
    unsafe {
        let runtime = rquickjs_sys::JS_GetRuntime(ctx.as_raw().as_ptr());
        let mut usage = MaybeUninit::<rquickjs_sys::JSMemoryUsage>::uninit();
        rquickjs_sys::JS_ComputeMemoryUsage(runtime, usage.as_mut_ptr());
        usage.assume_init().malloc_size
    }
}

pub fn register_memory<'js>(ctx: &Ctx<'js>, launcher: &Object<'js>) -> rquickjs::Result<()> {
    let memory = Object::new(ctx.clone())?;

    // launcher.memory.alloc(byteLength) -> ArrayBuffer
    let alloc = Function::new(
        ctx.clone(),
        |ctx: Ctx<'js>, byte_len: usize| -> rquickjs::Result<ArrayBuffer<'js>> {
            let size = byte_len.min(MAX_ALLOC_BYTES);

            let heap = quickjs_heap_bytes(&ctx);
            if heap.saturating_add(size as i64) > MAX_PLUGIN_HEAP_BYTES {
                return Err(Exception::throw_message(
                    &ctx,
                    "launcher.memory.alloc: 插件堆占用已达上限（256 MB），请复用缓冲区或释放不再使用的引用",
                ));
            }

            ArrayBuffer::new(ctx, vec![0u8; size])
        },
    )?;
    memory.set("alloc", alloc)?;

    // launcher.memory.read_utf16(buffer, charCount?) -> string
    // 按 UTF-16LE 解释缓冲区，遇到 NUL 或达到 charCount 时截断。
    let read_utf16 = Function::new(
        ctx.clone(),
        |buffer: ArrayBuffer<'_>, char_count: Opt<usize>| -> rquickjs::Result<String> {
            let Some(raw) = buffer.as_raw() else {
                // 已被 detach（transfer 到别处），没有可读数据
                return Ok(String::new());
            };
            // SAFETY: ArrayBuffer 保证在未被 detach 时指向有效的堆内存，
            // 且 rquickjs 在借用期间不会移动或释放它。
            let bytes: &[u8] = unsafe { raw.as_ref() };

            let units: Vec<u16> = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_le_bytes(*pair))
                .collect();

            let limit = char_count.0.unwrap_or(units.len()).min(units.len());
            let end = units[..limit]
                .iter()
                .position(|&unit| unit == 0)
                .unwrap_or(limit);
            Ok(String::from_utf16_lossy(&units[..end]))
        },
    )?;
    memory.set("read_utf16", read_utf16)?;

    launcher.set("memory", memory)?;
    Ok(())
}
