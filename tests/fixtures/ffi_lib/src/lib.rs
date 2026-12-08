//! 用于验证 dynamic_library 通用绑定的测试 DLL，覆盖整数、浮点、字符串、
//! 输出缓冲区、多参数（超出寄存器数量，走栈）等签名。

#[no_mangle]
pub extern "C" fn add_i32(a: i32, b: i32) -> i32 {
    a + b
}

#[no_mangle]
pub extern "C" fn add_f64(a: f64, b: f64) -> f64 {
    a + b
}

#[no_mangle]
pub extern "C" fn mul_f32(a: f32, b: f32) -> f32 {
    a * b
}

#[no_mangle]
pub extern "C" fn echo_u16(v: u16) -> u16 {
    v
}

#[no_mangle]
pub extern "C" fn echo_i8(v: i8) -> i8 {
    v
}

#[no_mangle]
pub extern "C" fn no_args() -> u32 {
    42
}

#[no_mangle]
pub extern "C" fn bool_fn(v: i32) -> i32 {
    i32::from(v != 0)
}

#[no_mangle]
pub extern "C" fn void_fn(_text: *const u16) {}

#[no_mangle]
pub extern "C" fn mix_args(a: i32, b: f64, c: i64) -> i64 {
    a as i64 + b as i64 + c
}

#[no_mangle]
pub extern "C" fn many_args(a: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> u64 {
    a + b + c + d + e + f
}

#[no_mangle]
pub extern "C" fn ptr_roundtrip(p: *const u16) -> usize {
    p as usize
}

/// 向输出缓冲区写入固定文本，返回写入的字符数（不含 NUL）
#[no_mangle]
pub extern "C" fn write_wide(buf: *mut u16, capacity: u32) -> u32 {
    let text: Vec<u16> = "hello-ffi\0".encode_utf16().collect();
    if !buf.is_null() && (capacity as usize) >= text.len() {
        unsafe {
            std::ptr::copy_nonoverlapping(text.as_ptr(), buf, text.len());
        }
        (text.len() - 1) as u32
    } else {
        0
    }
}
