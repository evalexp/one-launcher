//! 声明式动态库绑定。
//!
//! 插件在 `metadata.dynamic_library` 中声明库路径与符号签名，宿主在加载阶段完成
//! DLL 载入与符号解析，运行期通过 `libffi` 按**任意** `params` / `returns` 组合
//! 动态构造调用，不再为每种签名手写分支。
//!
//! 支持的参数与返回类型见 [`FfiKind`]；`buffer` 是特殊的输出参数，由宿主分配
//! UTF-16 缓冲区，紧随其后的整数参数在调用方未显式提供时自动填成缓冲区长度。

use std::ffi::c_void;
use std::path::Path;
use std::sync::Arc;

use libffi::middle::{Arg, Cif, CodePtr, Type};
use rquickjs::function::Rest;
use rquickjs::{Ctx, FromJs, Function, Object, Value};
use tracing::{info, warn};

/// 单个导出符号的解析结果
struct SymbolSpec {
    name: String,
    params: Vec<FfiKind>,
    returns: FfiKind,
}

pub struct LoadedDynamicLibraries {
    // 保持已加载 DLL 的引用计数，确保插件在整个生命周期内不被卸载
    pub _libs: std::collections::HashMap<String, Arc<libloading::Library>>,
}

/// 符号签名中出现的 C 类型
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FfiKind {
    Void,
    Bool,
    I8,
    U8,
    I16,
    U16,
    I32,
    U32,
    I64,
    U64,
    Usize,
    Isize,
    F32,
    F64,
    /// 裸指针：JS 传 number（地址）或 null
    Ptr,
    /// 入参字符串：宿主转成以 NUL 结尾的 UTF-16 并传指针
    Str,
}

impl FfiKind {
    fn parse(name: &str) -> Option<Self> {
        Some(match name.trim().to_ascii_lowercase().as_str() {
            "void" => Self::Void,
            "bool" => Self::Bool,
            "i8" | "int8" => Self::I8,
            "u8" | "uint8" | "byte" => Self::U8,
            "i16" | "int16" => Self::I16,
            "u16" | "uint16" | "word" => Self::U16,
            "i32" | "int" | "int32" | "long" => Self::I32,
            "u32" | "uint" | "uint32" | "dword" | "ulong" => Self::U32,
            "i64" | "int64" | "longlong" => Self::I64,
            "u64" | "uint64" | "ulonglong" | "qword" => Self::U64,
            "usize" | "size_t" => Self::Usize,
            "isize" | "ssize_t" => Self::Isize,
            "f32" | "float" => Self::F32,
            "f64" | "double" => Self::F64,
            "ptr" | "pointer" | "handle" => Self::Ptr,
            "string" | "str" | "lpcwstr" | "wstr" => Self::Str,
            _ => return None,
        })
    }

    fn ffi_type(self) -> Type {
        match self {
            Self::Void => Type::void(),
            // Win32 的 BOOL 是 32 位有符号整数
            Self::Bool => Type::i32(),
            Self::I8 => Type::i8(),
            Self::U8 => Type::u8(),
            Self::I16 => Type::i16(),
            Self::U16 => Type::u16(),
            Self::I32 => Type::i32(),
            Self::U32 => Type::u32(),
            Self::I64 => Type::i64(),
            Self::U64 => Type::u64(),
            Self::Usize => Type::usize(),
            Self::Isize => Type::isize(),
            Self::F32 => Type::f32(),
            Self::F64 => Type::f64(),
            Self::Ptr | Self::Str => Type::pointer(),
        }
    }
}

/// 一次调用中实际持有的 C 值，负责保证指针参数在调用期间有效
enum CValue {
    Bool(i32),
    I8(i8),
    U8(u8),
    I16(i16),
    U16(u16),
    I32(i32),
    U32(u32),
    I64(i64),
    U64(u64),
    Usize(usize),
    Isize(isize),
    F32(f32),
    F64(f64),
    /// 裸指针参数，存地址值本身
    Ptr(usize),
    /// 以 NUL 结尾的 UTF-16 缓冲区（字符串入参）
    ///
    /// `ptr` 在构造时物化为缓冲区地址：libffi 只保存参数地址，若在调用处
    /// 临时计算 `as_ptr()`，临时值随闭包结束销毁，参数会变成悬垂指针。
    Wide {
        /// 持有缓冲区所有权，保证 `ptr` 在调用期间有效
        #[allow(dead_code)]
        data: Vec<u16>,
        ptr: usize,
    },
}

impl CValue {
    fn as_arg(&self) -> Arg {
        match self {
            Self::Bool(v) => Arg::new(v),
            Self::I8(v) => Arg::new(v),
            Self::U8(v) => Arg::new(v),
            Self::I16(v) => Arg::new(v),
            Self::U16(v) => Arg::new(v),
            Self::I32(v) => Arg::new(v),
            Self::U32(v) => Arg::new(v),
            Self::I64(v) => Arg::new(v),
            Self::U64(v) => Arg::new(v),
            Self::Usize(v) => Arg::new(v),
            Self::Isize(v) => Arg::new(v),
            Self::F32(v) => Arg::new(v),
            Self::F64(v) => Arg::new(v),
            Self::Ptr(v) => Arg::new(v),
            Self::Wide { ptr, .. } => Arg::new(ptr),
        }
    }
}

fn js_to_cvalue<'js>(
    ctx: &Ctx<'js>,
    kind: FfiKind,
    value: Option<&Value<'js>>,
) -> rquickjs::Result<CValue> {
    let int64 = |value: Option<&Value<'js>>| -> i64 {
        value
            .and_then(|v| v.as_number())
            .map(|n| n as i64)
            .or_else(|| value.and_then(|v| v.as_bool()).map(i64::from))
            .unwrap_or(0)
    };

    Ok(match kind {
        FfiKind::Bool => CValue::Bool(i32::from(int64(value) != 0)),
        FfiKind::I8 => CValue::I8(int64(value) as i8),
        FfiKind::U8 => CValue::U8(int64(value) as u8),
        FfiKind::I16 => CValue::I16(int64(value) as i16),
        FfiKind::U16 => CValue::U16(int64(value) as u16),
        FfiKind::I32 => CValue::I32(int64(value) as i32),
        FfiKind::U32 => CValue::U32(int64(value) as u32),
        FfiKind::I64 => CValue::I64(int64(value)),
        FfiKind::U64 => CValue::U64(int64(value) as u64),
        FfiKind::Usize => CValue::Usize(int64(value) as usize),
        FfiKind::Isize => CValue::Isize(int64(value) as isize),
        FfiKind::F32 => CValue::F32(
            value
                .and_then(|v| v.as_number())
                .map(|n| n as f32)
                .unwrap_or(0.0),
        ),
        FfiKind::F64 => CValue::F64(value.and_then(|v| v.as_number()).unwrap_or(0.0)),
        FfiKind::Ptr => {
            // 指针参数接受：地址数值、ArrayBuffer（取底层数据指针）或 null
            let address = match value {
                Some(v) => {
                    if let Ok(buffer) = rquickjs::ArrayBuffer::from_js(ctx, v.clone()) {
                        buffer
                            .as_raw()
                            .map(|raw| raw.as_ptr() as *const u8 as usize)
                            .unwrap_or(0)
                    } else if v.is_null() || v.is_undefined() {
                        0
                    } else {
                        v.as_number().map(|n| n as usize).unwrap_or(0)
                    }
                }
                None => 0,
            };
            CValue::Ptr(address)
        }
        FfiKind::Str => {
            let text = value
                .and_then(|v| v.as_string())
                .and_then(|s| s.to_string().ok())
                .unwrap_or_default();
            let mut data: Vec<u16> = text.encode_utf16().collect();
            data.push(0);
            let ptr = data.as_ptr() as usize;
            CValue::Wide { data, ptr }
        }
        FfiKind::Void => CValue::I32(0),
    })
}

/// 把调用结果转换为 JS 值
fn cvalue_to_js<'js>(ctx: &Ctx<'js>, kind: FfiKind, raw: u64) -> rquickjs::Result<Value<'js>> {
    Ok(match kind {
        FfiKind::Void => Value::new_undefined(ctx.clone()),
        FfiKind::Bool => Value::new_bool(ctx.clone(), raw as i32 != 0),
        FfiKind::F32 => Value::new_float(ctx.clone(), f32::from_bits(raw as u32) as f64),
        FfiKind::F64 => Value::new_float(ctx.clone(), f64::from_bits(raw)),
        FfiKind::I8 => Value::new_float(ctx.clone(), raw as i8 as f64),
        FfiKind::U8 => Value::new_float(ctx.clone(), raw as u8 as f64),
        FfiKind::I16 => Value::new_float(ctx.clone(), raw as i16 as f64),
        FfiKind::U16 => Value::new_float(ctx.clone(), raw as u16 as f64),
        FfiKind::I32 => Value::new_float(ctx.clone(), raw as i32 as f64),
        FfiKind::U32 => Value::new_float(ctx.clone(), raw as u32 as f64),
        FfiKind::I64 | FfiKind::Isize => Value::new_float(ctx.clone(), raw as i64 as f64),
        FfiKind::U64 | FfiKind::Usize | FfiKind::Ptr => Value::new_float(ctx.clone(), raw as f64),
        // 加载阶段已禁止 string 作为返回类型
        FfiKind::Str => Value::new_undefined(ctx.clone()),
    })
}

/// 解析 JS metadata 中的 dynamic_library 声明，并在插件加载阶段完成 DLL 载入与符号绑定
pub fn bind_dynamic_libraries<'js>(
    ctx: &Ctx<'js>,
    meta_obj: &Object<'js>,
    plugin_dir: &Path,
) -> Result<LoadedDynamicLibraries, String> {
    let mut loaded_libs = std::collections::HashMap::new();

    let dyn_libs_val = match meta_obj.get::<_, Value>("dynamic_library") {
        Ok(v) => v,
        Err(_) => return Ok(LoadedDynamicLibraries { _libs: loaded_libs }),
    };
    if !dyn_libs_val.is_object() {
        return Ok(LoadedDynamicLibraries { _libs: loaded_libs });
    }

    let dyn_libs = dyn_libs_val.into_object().unwrap();
    let native_obj = Object::new(ctx.clone()).map_err(|e| e.to_string())?;

    for key_res in dyn_libs.keys::<String>() {
        let lib_name = key_res.map_err(|e| format!("解析动态库名称键失败: {}", e))?;
        let lib_spec: Object = dyn_libs
            .get(&lib_name)
            .map_err(|e| format!("读取动态库 {} 配置失败: {}", lib_name, e))?;

        let path_str: String = lib_spec
            .get("path")
            .map_err(|e| format!("动态库 {} 缺少 path 路径声明: {}", lib_name, e))?;

        let dll_path = if Path::new(&path_str).is_absolute() {
            std::path::PathBuf::from(&path_str)
        } else {
            plugin_dir.join(&path_str)
        };

        if !dll_path.exists() {
            let err_msg = format!(
                "动态链接库不存在: {} (插件: {})",
                dll_path.display(),
                plugin_dir.display()
            );
            warn!("{}", err_msg);
            return Err(err_msg);
        }

        let lib = unsafe {
            libloading::Library::new(&dll_path).map_err(|e| {
                let err_msg = format!("加载动态链接库 {} 失败: {}", dll_path.display(), e);
                warn!("{}", err_msg);
                err_msg
            })?
        };
        let lib = Arc::new(lib);
        loaded_libs.insert(lib_name.clone(), lib.clone());

        let lib_obj = Object::new(ctx.clone()).map_err(|e| e.to_string())?;
        let symbols: rquickjs::Array = lib_spec
            .get("symbols")
            .map_err(|e| format!("动态库 {} 缺少 symbols 列表声明: {}", lib_name, e))?;

        for i in 0..symbols.len() {
            let sym_obj: Object = symbols
                .get(i)
                .map_err(|e| format!("读取符号索引 {} 失败: {}", i, e))?;

            let sym_name: String = sym_obj
                .get("name")
                .map_err(|e| format!("符号定义缺少 name: {}", e))?;

            let params: rquickjs::Array = sym_obj
                .get("params")
                .map_err(|e| format!("符号 {} 缺少 params 列表: {}", sym_name, e))?;

            let returns: String = sym_obj
                .get("returns")
                .unwrap_or_else(|_| "void".to_string());

            let mut param_kinds = Vec::with_capacity(params.len());
            for j in 0..params.len() {
                let raw: String = params
                    .get(j)
                    .map_err(|e| format!("解析符号参数类型失败: {}", e))?;
                let kind = FfiKind::parse(&raw).ok_or_else(|| {
                    let hint = if raw.to_ascii_lowercase().contains("buffer")
                        || raw.eq_ignore_ascii_case("out")
                    {
                        "；需要输出缓冲区时，请改用 launcher.memory.alloc 分配 ArrayBuffer，并以 'ptr' 类型传入"
                    } else {
                        "；支持的类型: void/bool/i8..u64/usize/isize/f32/f64/ptr/string"
                    };
                    format!("符号 {} 的参数类型 '{}' 不受支持{}", sym_name, raw, hint)
                })?;
                param_kinds.push(kind);
            }

            let return_kind = FfiKind::parse(&returns).ok_or_else(|| {
                format!(
                    "符号 {} 的返回类型 '{}' 不受支持；请写 DLL 中的真实返回类型，输出缓冲区请通过 launcher.memory.alloc 以参数形式传入",
                    sym_name, returns
                )
            })?;
            if return_kind == FfiKind::Str {
                return Err(format!(
                    "符号 {} 不能以 string 作为返回类型：请声明真实返回类型；需要文本输出时用 launcher.memory.alloc 传入缓冲区，再用 read_utf16 读取",
                    sym_name
                ));
            }

            let spec = Arc::new(SymbolSpec {
                name: sym_name.clone(),
                params: param_kinds,
                returns: return_kind,
            });

            // 加载期 Fail-Fast：符号必须存在
            let sym_bytes = format!("{}\0", sym_name);
            let fn_ptr: *const c_void = unsafe {
                let symbol: libloading::Symbol<*const c_void> =
                    lib.get(sym_bytes.as_bytes()).map_err(|e| {
                        let err_msg = format!(
                            "动态库 {} 中未找到导出符号 '{}': {}",
                            dll_path.display(),
                            sym_name,
                            e
                        );
                        warn!("{}", err_msg);
                        err_msg
                    })?;
                *symbol
            };

            let arg_types: Vec<Type> = spec.params.iter().map(|k| k.ffi_type()).collect();
            let cif = Cif::new(arg_types, spec.returns.ffi_type());
            let name_for_log = spec.name.clone();

            let func = Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, rest: Rest<Value<'js>>| -> rquickjs::Result<Value<'js>> {
                    // 按声明顺序消费 JS 参数，缺失的参数使用类型零值
                    let mut values: Vec<CValue> = Vec::with_capacity(spec.params.len());
                    let mut next_js = 0usize;

                    for kind in spec.params.iter() {
                        let provided = rest.0.get(next_js);
                        if provided.is_some() {
                            next_js += 1;
                        }
                        values.push(js_to_cvalue(&ctx, *kind, provided)?);
                    }

                    // 每个参数都取 values 内部字段的地址，保证在 cif.call 期间有效
                    let args: Vec<Arg> = values.iter().map(CValue::as_arg).collect();

                    // 按返回类型的真实宽度读取：libffi 只写对应的字节数，
                    // 用 u64 统一接收会让窄类型的高位保持未初始化（UB）。
                    let raw: u64 = unsafe {
                        let fun = CodePtr(fn_ptr as *mut c_void);
                        match spec.returns {
                            FfiKind::Void => {
                                cif.call::<()>(fun, &args);
                                0
                            }
                            FfiKind::Bool => cif.call::<i32>(fun, &args) as u64,
                            FfiKind::I8 => cif.call::<i8>(fun, &args) as u64,
                            FfiKind::U8 => cif.call::<u8>(fun, &args) as u64,
                            FfiKind::I16 => cif.call::<i16>(fun, &args) as u64,
                            FfiKind::U16 => cif.call::<u16>(fun, &args) as u64,
                            FfiKind::I32 => cif.call::<i32>(fun, &args) as u64,
                            FfiKind::U32 => cif.call::<u32>(fun, &args) as u64,
                            FfiKind::I64 | FfiKind::Isize => cif.call::<i64>(fun, &args) as u64,
                            FfiKind::U64 | FfiKind::Usize | FfiKind::Ptr => {
                                cif.call::<u64>(fun, &args)
                            }
                            FfiKind::F32 => cif.call::<f32>(fun, &args).to_bits() as u64,
                            FfiKind::F64 => cif.call::<f64>(fun, &args).to_bits(),
                            // 加载阶段已禁止 string 作为返回类型
                            FfiKind::Str => 0,
                        }
                    };

                    if std::env::var_os("ONELAUNCHER_FFI_TRACE").is_some() {
                        info!("FFI 调用 {} -> 返回类型 {:?}", name_for_log, spec.returns);
                    }

                    cvalue_to_js(&ctx, spec.returns, raw)
                },
            )
            .map_err(|e| format!("注入符号 {} 失败: {}", sym_name, e))?;

            lib_obj
                .set(&sym_name, func)
                .map_err(|e| format!("注入符号 {} 失败: {}", sym_name, e))?;
        }

        native_obj
            .set(lib_name, lib_obj)
            .map_err(|e| format!("挂载 native 动态库对象失败: {}", e))?;
    }

    ctx.globals()
        .set("native", native_obj)
        .map_err(|e| format!("设置全局 native 对象失败: {}", e))?;

    info!("动态库加载成功");
    Ok(LoadedDynamicLibraries { _libs: loaded_libs })
}
