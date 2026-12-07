//! 图标提取与缓存。
//!
//! 设计要点：
//!
//! - 缓存里只保留 `RenderImage`（RGBA 像素），HICON 在提取完成后立即销毁，不再常驻
//!   GDI 对象；渲染走 D3D11 纹理，不需要 GDI。
//! - 渲染线程只做纯内存读取（[`try_get_icon`]），未命中时画占位并投递后台任务
//!   （[`request_icon`]），因此 Shell / GDI 调用不会阻塞帧。
//! - 后台单线程消费队列：用户可见的高优先级任务插队，启动预热任务排在队尾。
//! - 缓存按「引用 + 目标像素尺寸档」分桶，并按 LRU 限制条目数，避免自定义扫描
//!   目录过大时无界增长。

use parking_lot::{Condvar, Mutex};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits,
    GetObjectW, HBITMAP, ReleaseDC,
};
use windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::UI::Shell::{
    IShellItem, IShellItemImageFactory, SHCreateItemFromParsingName, SHFILEINFOW, SHGFI_ICON,
    SHGFI_LARGEICON, SHGetFileInfoW, SIIGBF_RESIZETOFIT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, DestroyIcon, GetIconInfo, GetSystemMetrics, HICON, ICONINFO,
    IDI_SHIELD, LR_DEFAULTCOLOR, LoadIconW, SM_CXICON,
};
use windows::core::{HSTRING, Interface, PCWSTR};

const ICON_PNG_FOLDER: &[u8] = include_bytes!("../../assets/icons/folder.png");
const ICON_PNG_FILE: &[u8] = include_bytes!("../../assets/icons/file.png");
const ICON_PNG_ERROR: &[u8] = include_bytes!("../../assets/icons/error.png");
const ICON_PNG_SUCCESS: &[u8] = include_bytes!("../../assets/icons/success.png");
const ICON_PNG_WARN: &[u8] = include_bytes!("../../assets/icons/warn.png");
const ICON_PNG_INFO: &[u8] = include_bytes!("../../assets/icons/info.png");

/// 可用尺寸档位，按目标物理像素就近向上取整
const SIZE_BUCKETS: [u32; 4] = [32, 40, 48, 64];

/// 缓存条目上限，防止自定义扫描目录过大时无界增长
const MAX_CACHE_ENTRIES: usize = 512;

/// 图标缓存的键：引用字符串 + 目标像素尺寸档
#[derive(Clone, PartialEq, Eq, Hash)]
struct IconKey {
    ref_id: String,
    size: u32,
}

struct CacheEntry {
    image: Option<Arc<gpui_kit::RenderImage>>,
    last_used: u64,
}

static ICON_CACHE: OnceLock<Mutex<HashMap<IconKey, CacheEntry>>> = OnceLock::new();
/// 像素内容哈希 -> 已解码图像（弱引用）。
///
/// 多个快捷方式指向同一个程序、或插件对同一张图重复注册时，ref_id 不同但像素
/// 完全一致；这里让它们复用同一个 `Arc<RenderImage>`，图像数据只保留一份。
/// 表内只存弱引用，图像仍由 `ICON_CACHE` 条目持有，淘汰后自动失效。
static CONTENT_CACHE: OnceLock<Mutex<HashMap<u64, std::sync::Weak<gpui_kit::RenderImage>>>> =
    OnceLock::new();
static CACHE_TICK: AtomicU64 = AtomicU64::new(1);

struct IconQueue {
    high: VecDeque<IconKey>,
    low: VecDeque<IconKey>,
    queued: HashSet<IconKey>,
}

static ICON_QUEUE: OnceLock<(Mutex<IconQueue>, Condvar)> = OnceLock::new();
static ICON_EVENTS: OnceLock<(async_channel::Sender<()>, async_channel::Receiver<()>)> =
    OnceLock::new();

fn cache() -> &'static Mutex<HashMap<IconKey, CacheEntry>> {
    ICON_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn queue() -> &'static (Mutex<IconQueue>, Condvar) {
    ICON_QUEUE.get_or_init(|| {
        (
            Mutex::new(IconQueue {
                high: VecDeque::new(),
                low: VecDeque::new(),
                queued: HashSet::new(),
            }),
            Condvar::new(),
        )
    })
}

fn icon_events() -> &'static (async_channel::Sender<()>, async_channel::Receiver<()>) {
    ICON_EVENTS.get_or_init(async_channel::unbounded)
}

/// 订阅「图标已就绪」事件，UI 侧收到后重绘即可。
pub fn icon_event_receiver() -> async_channel::Receiver<()> {
    ensure_worker();
    icon_events().1.clone()
}

/// 把内置预设图标（PNG）同步解码进缓存，避免首批结果出现占位闪烁。
fn ensure_worker() {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        for name in ["folder", "file", "error", "success", "warn", "info"] {
            if let Some(png) = preset_png(name) {
                let key = IconKey {
                    ref_id: name.to_string(),
                    size: 32,
                };
                store(key, png_to_render_image(png));
            }
        }

        let _ = std::thread::Builder::new()
            .name("OneLauncher-IconWorker".to_string())
            .spawn(|| {
                // Shell 图像工厂（IShellItemImageFactory）依赖 COM，线程内初始化一次
                unsafe {
                    let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                }
                loop {
                    let key = next_task();
                    let started = std::time::Instant::now();
                    let image = extract_icon(&key.ref_id, key.size);
                    tracing::debug!(
                        "图标提取: {} @{}px 耗时 {:?}",
                        key.ref_id,
                        key.size,
                        started.elapsed()
                    );
                    store(key, image);
                    // 队列里已有待处理事件时 try_send 失败即可，无需重复通知
                    let _ = icon_events().0.try_send(());
                }
            });
    });
}

fn next_task() -> IconKey {
    let (lock, cvar) = queue();
    let mut guard = lock.lock();
    loop {
        let key = guard.high.pop_front().or_else(|| guard.low.pop_front());
        if let Some(key) = key {
            guard.queued.remove(&key);
            return key;
        }
        cvar.wait(&mut guard);
    }
}

/// 只读缓存：渲染线程可安全调用，绝不做 IO。
pub fn try_get_icon(ref_id: &str, size: u32) -> Option<Arc<gpui_kit::RenderImage>> {
    if ref_id.is_empty() {
        return None;
    }

    let key = IconKey {
        ref_id: canonical_ref(ref_id).to_string(),
        size: bucket_size(ref_id, size),
    };

    let mut map = cache().lock();
    match map.get_mut(&key) {
        Some(entry) => {
            entry.last_used = CACHE_TICK.fetch_add(1, Ordering::Relaxed);
            entry.image.clone()
        }
        None => None,
    }
}

/// 请求图标：缓存已有记录时直接返回；否则投递后台任务（同一引用只入队一次）。
///
/// `priority` 为 true 时插到队首，用于当前可见结果；启动预热传 false。
pub fn request_icon(ref_id: &str, size: u32, priority: bool) {
    if ref_id.is_empty() {
        return;
    }
    ensure_worker();

    let key = IconKey {
        ref_id: canonical_ref(ref_id).to_string(),
        size: bucket_size(ref_id, size),
    };

    // 已有缓存（含提取失败的空值）则不再重复提取
    if cache().lock().contains_key(&key) {
        return;
    }

    let (lock, cvar) = queue();
    let mut guard = lock.lock();

    if priority {
        // 已在预热队列中时提前到高优先级，避免用户可见结果排在 100+ 个预热任务之后
        if guard.queued.contains(&key) {
            if let Some(position) = guard.low.iter().position(|queued| queued == &key) {
                guard.low.remove(position);
                guard.high.push_back(key);
                cvar.notify_one();
            }
            return;
        }
        guard.queued.insert(key.clone());
        guard.high.push_back(key);
    } else {
        if !guard.queued.insert(key.clone()) {
            return;
        }
        guard.low.push_back(key);
    }
    cvar.notify_one();
}

/// 同步提取图标，供测试与需要立即拿到结果的场景使用。
pub fn extract_icon_sync(ref_id: &str, size: u32) -> Option<Arc<gpui_kit::RenderImage>> {
    if ref_id.is_empty() {
        return None;
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    extract_icon(canonical_ref(ref_id), bucket_size(ref_id, size))
}

/// 解析图标字节并写入内部缓存，返回其对应的 ref_id。
///
/// ref_id 由字节内容的哈希生成：插件重复注册同一张图（例如误在 `on_query` 中调用
/// `cache_icon`）只会命中同一份缓存，不会每次新增一条。
pub fn cache_icon_from_bytes(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() {
        return None;
    }

    let ref_id = content_ref_id(bytes);
    let key = IconKey {
        ref_id: ref_id.clone(),
        size: 32,
    };

    // 已有相同内容直接复用，连解码都省掉
    if cache().lock().contains_key(&key) {
        return Some(ref_id);
    }

    let image = unsafe { decode_icon_bytes(bytes) }?;
    store(key, Some(image));
    Some(ref_id)
}

/// 由图标字节内容生成稳定的引用 ID（长度参与计算以降低碰撞概率）
fn content_ref_id(bytes: &[u8]) -> String {
    use std::hash::{Hash, Hasher};

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    format!("icon_h_{:016x}_{}", hasher.finish(), bytes.len())
}

fn store(key: IconKey, image: Option<Arc<gpui_kit::RenderImage>>) {
    let mut map = cache().lock();
    let entry = CacheEntry {
        image,
        last_used: CACHE_TICK.fetch_add(1, Ordering::Relaxed),
    };
    map.insert(key, entry);

    if map.len() > MAX_CACHE_ENTRIES {
        evict(&mut map);
    }
}

/// 按最近使用时间淘汰，一次清到上限的 75%，避免频繁淘汰。
fn evict(map: &mut HashMap<IconKey, CacheEntry>) {
    let target = MAX_CACHE_ENTRIES * 3 / 4;
    if map.len() <= target {
        return;
    }

    let mut entries: Vec<(u64, IconKey)> = map
        .iter()
        .map(|(key, entry)| (entry.last_used, key.clone()))
        .collect();
    entries.sort_by_key(|(tick, _)| *tick);

    for (_, key) in entries.into_iter().take(map.len() - target) {
        map.remove(&key);
    }
}

/// 把预设别名归一到规范名，保证缓存命中
fn canonical_ref(ref_id: &str) -> &str {
    if ref_id.eq_ignore_ascii_case("dir") || ref_id.eq_ignore_ascii_case("directory") {
        return "folder";
    }
    if ref_id.eq_ignore_ascii_case("doc") || ref_id.eq_ignore_ascii_case("document") {
        return "file";
    }
    if ref_id.eq_ignore_ascii_case("fail") || ref_id.eq_ignore_ascii_case("failed") {
        return "error";
    }
    if ref_id.eq_ignore_ascii_case("ok") || ref_id.eq_ignore_ascii_case("done") {
        return "success";
    }
    if ref_id.eq_ignore_ascii_case("warning") || ref_id.eq_ignore_ascii_case("alert") {
        return "warn";
    }
    if ref_id.eq_ignore_ascii_case("hint") || ref_id.eq_ignore_ascii_case("tip") {
        return "info";
    }
    if ref_id.eq_ignore_ascii_case("gear") {
        return "settings";
    }
    ref_id
}

/// 插件缓存图标与内置预设固定 32×32，不参与尺寸分档
fn bucket_size(ref_id: &str, size: u32) -> u32 {
    if ref_id.starts_with("icon_h_") || ref_id.starts_with("icon_ref_") || is_preset(ref_id) {
        return 32;
    }
    let size = size.max(16);
    SIZE_BUCKETS
        .iter()
        .copied()
        .find(|&bucket| bucket >= size)
        .unwrap_or(SIZE_BUCKETS[SIZE_BUCKETS.len() - 1])
}

fn is_preset(ref_id: &str) -> bool {
    matches!(
        canonical_ref(ref_id).to_lowercase().as_str(),
        "folder"
            | "file"
            | "error"
            | "success"
            | "warn"
            | "info"
            | "shield"
            | "calc"
            | "calculator"
            | "terminal"
            | "cmd"
            | "console"
            | "settings"
            | "notepad"
            | "text"
            | "edit"
    )
}

fn preset_png(ref_id: &str) -> Option<&'static [u8]> {
    match canonical_ref(ref_id).to_lowercase().as_str() {
        "folder" => Some(ICON_PNG_FOLDER),
        "file" => Some(ICON_PNG_FILE),
        "error" => Some(ICON_PNG_ERROR),
        "success" => Some(ICON_PNG_SUCCESS),
        "warn" => Some(ICON_PNG_WARN),
        "info" => Some(ICON_PNG_INFO),
        _ => None,
    }
}

/// 预设名对应的系统可执行文件，用于借系统图标
fn preset_system_path(ref_id: &str) -> Option<&'static str> {
    match canonical_ref(ref_id).to_lowercase().as_str() {
        "calc" | "calculator" => Some(r"C:\Windows\System32\calc.exe"),
        "terminal" | "cmd" | "console" => Some(r"C:\Windows\System32\cmd.exe"),
        "settings" => Some(r"C:\Windows\System32\control.exe"),
        "notepad" | "text" | "edit" => Some(r"C:\Windows\System32\notepad.exe"),
        _ => None,
    }
}

fn extract_icon(ref_id: &str, size: u32) -> Option<Arc<gpui_kit::RenderImage>> {
    if let Some(png) = preset_png(ref_id) {
        return png_to_render_image(png);
    }

    if ref_id.eq_ignore_ascii_case("shield") {
        // 系统共享图标，不能 DestroyIcon
        return unsafe {
            let hicon = LoadIconW(None, IDI_SHIELD).ok()?;
            hicon_to_bgra(hicon).and_then(|(w, h, px)| pixels_to_render_image(w, h, px))
        };
    }

    let target = preset_system_path(ref_id).unwrap_or(ref_id);
    if target.is_empty() {
        return None;
    }

    unsafe { extract_pixels(target, size) }
        .and_then(|(width, height, pixels)| pixels_to_render_image(width, height, pixels))
}

/// 优先走快速路径；只有需要比系统大图标更大的尺寸，或目标是 UWP 虚拟路径时，
/// 才使用 Shell 图像工厂按尺寸渲染。
unsafe fn extract_pixels(path: &str, size: u32) -> Option<(u32, u32, Vec<u8>)> {
    unsafe {
        let system_size = GetSystemMetrics(SM_CXICON).max(16) as u32;
        let prefer_factory = path.starts_with("shell:") || size > system_size;

        if prefer_factory {
            extract_via_image_factory(path, size).or_else(|| extract_via_shell_info(path))
        } else {
            extract_via_shell_info(path).or_else(|| extract_via_image_factory(path, size))
        }
    }
}

/// SHGetFileInfoW 快速路径：返回系统大图标尺寸的位图
unsafe fn extract_via_shell_info(path: &str) -> Option<(u32, u32, Vec<u8>)> {
    unsafe {
        let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        let mut info = SHFILEINFOW::default();

        let result = SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut info),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        );

        if result == 0 || info.hIcon.is_invalid() {
            return None;
        }

        let pixels = hicon_to_bgra(info.hIcon);
        let _ = DestroyIcon(info.hIcon);
        pixels
    }
}

/// IShellItemImageFactory：可按任意尺寸取图，UWP 应用只能走这条路径
unsafe fn extract_via_image_factory(path: &str, size: u32) -> Option<(u32, u32, Vec<u8>)> {
    unsafe {
        let hpath = HSTRING::from(path);
        let item: IShellItem = SHCreateItemFromParsingName(&hpath, None).ok()?;
        let factory: IShellItemImageFactory = item.cast().ok()?;
        let bitmap = factory
            .GetImage(
                SIZE {
                    cx: size as i32,
                    cy: size as i32,
                },
                SIIGBF_RESIZETOFIT,
            )
            .ok()?;

        let pixels = hbitmap_to_bgra(bitmap, None);
        let _ = DeleteObject(bitmap);
        pixels
    }
}

fn pixels_to_render_image(
    width: u32,
    height: u32,
    pixels: Vec<u8>,
) -> Option<Arc<gpui_kit::RenderImage>> {
    let hash = content_hash(width, height, &pixels);
    let cache = CONTENT_CACHE.get_or_init(|| Mutex::new(HashMap::new()));

    {
        let mut map = cache.lock();
        if let Some(existing) = map.get(&hash).and_then(std::sync::Weak::upgrade) {
            return Some(existing);
        }
        // 顺手清理已被淘汰的弱引用，避免表无限增长
        map.retain(|_, weak| weak.strong_count() > 0);

        let buffer = image::ImageBuffer::<image::Rgba<u8>, _>::from_raw(width, height, pixels)?;
        let image = Arc::new(gpui_kit::RenderImage::new([image::Frame::new(buffer)]));
        map.insert(hash, Arc::downgrade(&image));
        Some(image)
    }
}

/// 把尺寸与像素一起哈希，不同尺寸的相同图形不会互相串用
fn content_hash(width: u32, height: u32, pixels: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    width.hash(&mut hasher);
    height.hash(&mut hasher);
    pixels.hash(&mut hasher);
    hasher.finish()
}

fn png_to_render_image(bytes: &[u8]) -> Option<Arc<gpui_kit::RenderImage>> {
    let decoded = image::load_from_memory_with_format(bytes, image::ImageFormat::Png).ok()?;
    let rgba = decoded.to_rgba8();
    let (width, height) = rgba.dimensions();
    pixels_to_render_image(width, height, rgba.into_raw())
}

/// 解析插件传入的图标字节（.ico 容器、PNG 或原生图标资源）
unsafe fn decode_icon_bytes(bytes: &[u8]) -> Option<Arc<gpui_kit::RenderImage>> {
    unsafe {
        if bytes.len() >= 22 && bytes[0..4] == [0, 0, 1, 0] {
            let count = u16::from_le_bytes([bytes[4], bytes[5]]) as usize;
            let mut best: Option<(&[u8], u8)> = None;

            for index in 0..count {
                let entry = 6 + index * 16;
                if entry + 16 > bytes.len() {
                    break;
                }
                let width = bytes[entry];
                let size_in_res = u32::from_le_bytes([
                    bytes[entry + 8],
                    bytes[entry + 9],
                    bytes[entry + 10],
                    bytes[entry + 11],
                ]) as usize;
                let offset = u32::from_le_bytes([
                    bytes[entry + 12],
                    bytes[entry + 13],
                    bytes[entry + 14],
                    bytes[entry + 15],
                ]) as usize;

                if offset + size_in_res > bytes.len() {
                    continue;
                }
                let slice = &bytes[offset..offset + size_in_res];

                // 优先 32×32，其次取首个可用帧
                best = match best {
                    Some((_, 32)) => best,
                    Some((_, best_width)) if width == 32 || width > best_width => {
                        Some((slice, width))
                    }
                    Some(existing) => Some(existing),
                    None => Some((slice, width)),
                };
            }

            if let Some((slice, _)) = best {
                let hicon =
                    CreateIconFromResourceEx(slice, true, 0x00030000, 32, 32, LR_DEFAULTCOLOR)
                        .ok()?;
                let pixels = hicon_to_bgra(hicon);
                let _ = DestroyIcon(hicon);
                return pixels.and_then(|(w, h, px)| pixels_to_render_image(w, h, px));
            }
        }

        if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
            return png_to_render_image(bytes);
        }

        let hicon =
            CreateIconFromResourceEx(bytes, true, 0x00030000, 32, 32, LR_DEFAULTCOLOR).ok()?;
        let pixels = hicon_to_bgra(hicon);
        let _ = DestroyIcon(hicon);
        pixels.and_then(|(w, h, px)| pixels_to_render_image(w, h, px))
    }
}

/// 把 HICON 拆成像素后释放其附属位图；HICON 本身由调用方负责 DestroyIcon。
unsafe fn hicon_to_bgra(hicon: HICON) -> Option<(u32, u32, Vec<u8>)> {
    unsafe {
        let mut info = ICONINFO::default();
        GetIconInfo(hicon, &mut info).ok()?;

        let result = if info.hbmColor.is_invalid() {
            None
        } else {
            hbitmap_to_bgra(info.hbmColor, Some(info.hbmMask))
        };

        if !info.hbmColor.is_invalid() {
            let _ = DeleteObject(info.hbmColor);
        }
        if !info.hbmMask.is_invalid() {
            let _ = DeleteObject(info.hbmMask);
        }

        result
    }
}

unsafe fn hbitmap_to_bgra(
    hbm_color: HBITMAP,
    hbm_mask: Option<HBITMAP>,
) -> Option<(u32, u32, Vec<u8>)> {
    unsafe {
        let mut bitmap = BITMAP::default();
        if GetObjectW(
            hbm_color,
            std::mem::size_of::<BITMAP>() as i32,
            Some(&mut bitmap as *mut _ as *mut _),
        ) == 0
        {
            return None;
        }

        let width = bitmap.bmWidth.max(1) as u32;
        let height = bitmap.bmHeight.max(1) as u32;
        let hdc = GetDC(None);

        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut pixels = vec![0u8; (width * height * 4) as usize];
        let lines = GetDIBits(
            hdc,
            hbm_color,
            0,
            height,
            Some(pixels.as_mut_ptr() as *mut _),
            &mut bmi,
            DIB_RGB_COLORS,
        );
        if lines == 0 {
            let _ = ReleaseDC(None, hdc);
            return None;
        }

        // 部分旧版图标不带 Alpha 通道，此时借助 1bpp AND 掩码恢复透明区域。
        let lacks_alpha = !pixels.as_chunks::<4>().0.iter().any(|pixel| pixel[3] != 0);
        if lacks_alpha
            && let Some(bits) = hbm_mask.and_then(|mask| read_mask_bits(hdc, mask, width, height))
        {
            for (index, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                pixel[3] = if bits[index] { 0 } else { 255 };
            }
        }

        let _ = ReleaseDC(None, hdc);
        Some((width, height, pixels))
    }
}

unsafe fn read_mask_bits(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    hbm_mask: HBITMAP,
    width: u32,
    height: u32,
) -> Option<Vec<bool>> {
    unsafe {
        if hbm_mask.is_invalid() {
            return None;
        }

        let stride = (width as usize).div_ceil(32) * 4;
        let mut bits = vec![0u8; stride * height as usize];
        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 1,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let lines = GetDIBits(
            hdc,
            hbm_mask,
            0,
            height,
            Some(bits.as_mut_ptr() as *mut _),
            &mut bmi,
            DIB_RGB_COLORS,
        );
        if lines == 0 {
            return None;
        }

        let mut mask = Vec::with_capacity((width * height) as usize);
        for y in 0..height as usize {
            for x in 0..width as usize {
                let byte = bits[y * stride + x / 8];
                let transparent = (byte >> (7 - (x % 8))) & 1 == 1;
                mask.push(transparent);
            }
        }
        Some(mask)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_aliases_resolve_to_canonical_names() {
        assert_eq!(canonical_ref("dir"), "folder");
        assert_eq!(canonical_ref("Directory"), "folder");
        assert_eq!(canonical_ref("doc"), "file");
        assert_eq!(canonical_ref("failed"), "error");
        assert_eq!(canonical_ref("done"), "success");
        assert_eq!(canonical_ref("warning"), "warn");
        assert_eq!(canonical_ref("tip"), "info");
        assert_eq!(canonical_ref("gear"), "settings");
        assert_eq!(
            canonical_ref(r"C:\Windows\explorer.exe"),
            r"C:\Windows\explorer.exe"
        );
    }

    #[test]
    fn size_buckets_round_up_and_pin_presets() {
        assert_eq!(bucket_size(r"C:\a.lnk", 30), 32);
        assert_eq!(bucket_size(r"C:\a.lnk", 33), 40);
        assert_eq!(bucket_size(r"C:\a.lnk", 45), 48);
        assert_eq!(bucket_size(r"C:\a.lnk", 60), 64);
        assert_eq!(bucket_size(r"C:\a.lnk", 96), 64);
        // 插件缓存与内置预设固定 32，避免尺寸档位错位导致永远取不到图
        assert_eq!(bucket_size("icon_ref_7", 64), 32);
        assert_eq!(bucket_size("folder", 64), 32);
        assert_eq!(bucket_size("calculator", 64), 32);
    }

    #[test]
    fn identical_icon_bytes_reuse_one_cache_entry() {
        // 用内置预设 PNG 作为稳定的图标字节
        let bytes = ICON_PNG_FOLDER;
        let first = cache_icon_from_bytes(bytes).expect("应能解析内置 PNG");
        let second = cache_icon_from_bytes(bytes).expect("重复注册应成功");

        assert_eq!(first, second, "相同内容必须复用同一 ref_id");

        let key = IconKey {
            ref_id: first.clone(),
            size: 32,
        };
        assert!(cache().lock().contains_key(&key), "缓存中应存在该条目");
    }

    #[test]
    fn identical_pixels_share_one_render_image() {
        // 同一张内置图两次解码，应共享同一个 Arc（不同 ref 也能共享）
        let first = extract_icon_sync("folder", 32).expect("预设图标应可解码");
        let second = extract_icon_sync("folder", 32).expect("预设图标应可解码");
        assert!(
            std::sync::Arc::ptr_eq(&first, &second),
            "相同像素必须复用同一个 RenderImage"
        );

        // 不同图标不应被误合并
        let other = extract_icon_sync("file", 32).expect("预设图标应可解码");
        assert!(!std::sync::Arc::ptr_eq(&first, &other));
    }

    #[test]
    fn content_ref_id_differs_for_different_bytes() {
        assert_ne!(
            content_ref_id(ICON_PNG_FOLDER),
            content_ref_id(ICON_PNG_FILE)
        );
        assert_eq!(
            content_ref_id(ICON_PNG_FOLDER),
            content_ref_id(ICON_PNG_FOLDER)
        );
    }

    #[test]
    fn cache_evicts_beyond_limit() {
        let mut map: HashMap<IconKey, CacheEntry> = HashMap::new();
        for index in 0..MAX_CACHE_ENTRIES + 40 {
            map.insert(
                IconKey {
                    ref_id: format!("ref_{index}"),
                    size: 32,
                },
                CacheEntry {
                    image: None,
                    last_used: index as u64,
                },
            );
        }

        evict(&mut map);

        assert_eq!(map.len(), MAX_CACHE_ENTRIES * 3 / 4);
        // 最近使用的条目应保留，最旧的被淘汰
        assert!(map.contains_key(&IconKey {
            ref_id: format!("ref_{}", MAX_CACHE_ENTRIES + 39),
            size: 32,
        }));
        assert!(!map.contains_key(&IconKey {
            ref_id: "ref_0".to_string(),
            size: 32,
        }));
    }
}
