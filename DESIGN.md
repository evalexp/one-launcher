# OneLauncher 架构与系统设计规范 (DESIGN.md)

本文档系统性阐述 **OneLauncher** 的核心架构、子系统设计、模块交互契约与分发规范。

---

## 1. 项目定位与核心指标

OneLauncher 是一款面向 Windows 平台打造的原生轻量级快速启动器与插件宿主环境。

| 指标维度 | 目标设计值 | 当前实际测量值 | 架构保障措施 |
| :--- | :--- | :--- | :--- |
| **可执行文件体积** | < 40 MB | **18.8 MB**（Release 构建，含图标与版本资源） | 单窗口 GPUI-Kit 渲染层，无 WebView / Electron；仅静态链接所需 Windows API 与 QuickJS |
| **运行时内存占用** | < 50 MB | **22.9 MB**（私有工作集，常驻就绪）<br>总工作集 73.7 MB（含 GPU 纹理与 D3D 共享内存） | 单窗口 D3D11 渲染 + 图标位图缓存上限 512 条（32 px 档约 4 MB），插件在独立线程按需加载 |
| **全局呼出延迟** | < 25 ms | **15.5 ms**（10 次采样中位数，最小 14.9 / 最大 22.6） | `RegisterHotKey` + 常驻隐藏窗口 + 尺寸预计算，唤出时仅调整窗口位置与可见性 |
| **隐藏空闲 CPU 占用** | 接近 0% | **0%**（隐藏空闲隔离采样，45 秒内最大 100ms 统计桶 0ms） | 无可呈现窗口时暂停 VSync 轮询；失焦检测线程休眠，光标空闲后停止闪烁 |
| **图标就绪延迟** | 不阻塞渲染帧 | 单图标 **~20 ms**（后台线程）<br>150 项全量预热 **~3 s** | 渲染线程只读内存缓存，未命中先画占位并由后台队列补齐 |
| **插件沙箱隔离** | 独立 Context 隔离 | **完全隔离** | 每个插件分配专属独立 QuickJS Context，互不污染全局变量与状态 |

> 测量环境：Windows 11 x64，1920×1080 @ 100% 缩放，Release 构建，启动后空闲 15 秒（图标预热完成）。
> 内存口径：`Private Working Set` 为任务管理器「内存」列显示值；`Total Working Set` 包含与 D3D/DWM 共享的只读页与显存映射。

---

## 2. 系统整体架构

```text
┌────────────────────────────────────────────────────────────────────────┐
│                              OneLauncher                               │
├──────────────────────────────────┬─────────────────────────────────────┤
│            GUI 模式              │               CLI 模式              │
│  GPUI-Kit 窗口 + D3D11 渲染      │  完全无窗体 + 终端隔离运行 + 结果分隔  │
└─────────────────┬────────────────┴──────────────────┬──────────────────┘
                  │                                   │
                  ▼                                   ▼
┌──────────────────────────────────┐ ┌───────────────────────────────────┐
│        src/indexer (检索层)       │ │          src/cli (调试层)        │
│ - 开始菜单快捷方式 (.lnk)         │ │ - -plugin / -input / -select     │
│ - 现代应用 (shell:AppsFolder)     │ │ - -debug / -log-out / -format    │
│ - 拼音全拼 / 首字母模糊加权匹配   │ │ - 结果与日志分界横幅隔离输出     │
│ - 启动时一次性扫描，查询走内存索引 │ │                                   │
└──────────────────────────────────┘ └───────────────────────────────────┘
                  │                                   │
                  └─────────────────┬─────────────────┘
                                    ▼
┌────────────────────────────────────────────────────────────────────────┐
│                        src/plugin (插件宿主系统)                       │
│ - QuickJS (ES2020) 引擎 + 专用 Worker 线程                             │
│ - 每插件独立 Context 隔离: 专属 globalThis，杜绝变量泄漏与跨插件污染   │
│ - 共享 Rust Core API 网关 (launcher.*，无状态纯 API):                  │
│   ├─ launcher.fs: 原生 Win32 同步/二进制文件系统 API                   │
│   ├─ launcher.http & fetch: 基于成熟库 reqwest 的完整网络客户端         │
│   ├─ launcher.shell: exec, batch_exec, spawn, open, UAC 提权/auto_sudo │
│   ├─ launcher.env: 进程环境变量读写与代理                              │
│   ├─ launcher.app: quit, reload, edit_config, message_box 原生弹窗     │
│   ├─ launcher.progress: create, show, update, close 原生双缓冲进度条   │
│   ├─ launcher.clipboard: 系统剪贴板读写                                │
│   └─ launcher.cache_icon: 图标提取与注册入池                           │
│ - 插件私有上下文 (self):                                               │
│   ├─ self.get_config() / self.config: 插件私有合并配置                 │
│   └─ self.id, self.name, self.prefix, self.dir, self.path              │
└───────────────────────────────────┬────────────────────────────────────┘
                                    ▼
┌────────────────────────────────────────────────────────────────────────┐
│                          底层支撑与基础模块                            │
│ - src/ui: GPUI-Kit 窗口与列表渲染、主题、图标提取与异步缓存            │
│ - src/ui/icon_extractor: 后台图标 Worker、尺寸分档、LRU 缓存           │
│ - src/config: TOML 读写、模板生成、版本迁移、动态重载                  │
│ - src/autostart: 当前用户 Run 注册表项同步（开机自启）                 │
│ - src/hotkey: 全局热键注册与解析 (Alt+Space 等)                        │
│ - src/tray: 系统托盘图标、右键菜单与状态联动                           │
│ - src/logger: tracing 封装，支持控制台 (std) 与文件 (fs:<path>) 输出   │
│ - build.rs: 嵌入 exe 图标与 VERSIONINFO 资源                           │
└────────────────────────────────────────────────────────────────────────┘
```

---

## 3. 核心子系统设计

### 3.1 插件系统与上下文隔离架构 (`src/plugin/`)
1. **多 Context 完全隔离与共享 API 分离**：
   - **共享 API 网关 (`launcher`)**：`launcher` 作为纯净的程序能力接口接入点（API Gateway），绑定至共享 Rust 核心，提供文件操作、网络请求、进程与提权命令、剪贴板、系统管理及图标缓存能力。`launcher` 不包含任何插件私有状态或私有 `config`。
   - **插件私有上下文 (`self`)**：每个插件在初始化阶段在 QuickJS Runtime 内获得专属独立的 `Context`。在此 Context 中注入专属于该插件的 `self` 对象，提供 `self.get_config()`、`self.config`、`self.id`、`self.name`、`self.prefix`、`self.dir` 与 `self.path`。全局变量严格限定为 `launcher` 与 `self`（以及宿主 `console`），各插件的全局变量与模块状态物理隔离。
2. **生命周期规范**：
   - `metadata`: 声明插件名、前缀（`prefix`）、默认配置（`default_config`）与动态库 FFI 声明（`dynamic_library`，逐符号给出与 DLL 一致的 `params` / `returns`）。
   - `on_setup()`: **无参调用**，插件首次加载时执行一次。图标通过 `launcher.cache_icon(...)` 注册。
   - `on_query(input)`: 同步响应，剥离前缀匹配过滤，返回包含 `id`, `title`, `subtitle`, `icon`, `badge`, `payload` 的 `SearchResultItem` 数组。
   - `on_select(item)`: 确认触发动作，执行网络、文件或系统管理。
   - `on_rclick(item)`（可选）: 右键条目时返回上下文菜单项。闭包形式的动作由插件 Context 内的注册表持有，宿主只携带可序列化的 `id`，点击时回到同一 Worker 线程按 id 执行，避免跨 FFI 持久化 JS 函数。
   - `on_menu_select(item, actionId)`（可选）: 处理以字符串 / id 声明的菜单动作。
3. **HTTP 网络请求能力与系统级代理控制**：
   - 基于 `reqwest` 客户端，支持完整 HTTPS、系统根证书信任链、智能重定向与代理穿透，提供 `launcher.http.get/post/request` 以及 `launcher.fetch` 全局别名。
   - 代理统一在系统配置层（`config.toml` -> `[network]`）集中控制（支持 HTTP/HTTPS/SOCKS5），未启用或留空时强制直连。插件发起请求无需关心代理，底层自动完成透明路由。
4. **Win32 原生进度条系统 (`src/ui/progress.rs` & `src/plugin/host_progress.rs`)**：
   - 独立 UI 消息循环线程驱动，暗黑风格 `#1E1E1E` + `#0078D4` 强调色与 DWM 圆角窗口。
   - GDI 内存双缓冲防闪烁绘制，支持实时百分比、状态文本、可拖拽移动与 ESC 快速退出，提供面向对象实例（`launcher.progress.create`）与全局单例接口。
   - 该模块独立于主窗口渲染管线，保持 GDI 实现以避免为一次性提示引入额外 GPU 资源。
5. **UAC 提权与批处理执行**：
   - `launcher.shell.exec` 支持 `sudo: true` 单次弹出 UAC 提权窗口；支持 `auto_sudo: true` 在非提权失败后自动提权重试。
   - `launcher.shell.batch_exec` 将多个指令（如批量注册表写入）打包合并为单次提权批处理会话，全局仅触发一次 UAC 授权。
6. **日志前缀自动识别**：
   - 通过线程局部 RAII 上下文 `enter_plugin_context`，插件脚本内的 `console.log` 及宿主代理日志自动附带当前插件名标签（如 `-[Clash 控制器] ...`）。
7. **隔离沙箱与动态模块评估**：
   - 宿主提供 `launcher.create_context()` 创建全新独立 QuickJS 隔离虚拟机。
   - 宿主提供 `launcher.eval_module()`，以原生 ES Module 规范直接评估第三方脚本，安全提取 `metadata` 与导出列表。
8. **通用原生绑定 (`src/plugin/dynamic_lib.rs`)**：
   - 插件在 `metadata.dynamic_library` 中按库名声明 `path` 与 `symbols`，每个符号给出与 DLL 完全一致的 `params` / `returns`；加载阶段解析全部类型并校验符号存在性，任何不支持的类型或缺失的导出都在插件加载时直接报错（fail-fast），不做运行期猜测。
   - 调用在运行期由 `libffi` 按声明动态构造 `Cif`，支持整数（i8~u64 / usize / isize）、浮点（f32 / f64）、`bool`（Win32 `BOOL`）、`void`、裸指针与 UTF-16 字符串，任意参数组合与栈传参均无需特例代码。返回值严格由 `returns` 决定，`string` / `buffer` 不可作为返回类型——裸指针没有长度信息，宿主无法安全读取。
   - 输出缓冲区归插件所有：`launcher.memory.alloc(byteLength)` 返回 `ArrayBuffer`，插件把它作为普通 `ptr` 参数传入原生函数，再用 `read_utf16(buffer, charCount?)` 解码。宿主不定义任何「输出参数」语义，因而对任意第三方 API 都成立。
   - 内存回收依赖 JS 引擎：`ArrayBuffer` 的底层缓冲随 GC 释放，插件在热循环中应复用同一块缓冲区。另设单次分配上限（64 MB）与插件堆上限（256 MB），超限抛出可定位异常，避免失控增长变成难以排查的内存占用。

### 3.2 命令行调试与隔离诊断系统 (`src/cli/`)
专用于终端调试与验证插件逻辑，无需打开 GUI 界面：
- **参数支持**：`-plugin`, `-input`, `-select`, `-debug`, `-log-out`, `-log-level`, `-format`, `-config`, `-help`。
- **无窗体保证**：绕过 GPUI 窗口初始化与绘制流程，以纯控制台方式执行。
- **控制台依附**：在 Windows GUI 子系统模式下，安全检测标准输出类型，未重定向时通过 `AttachConsole(ATTACH_PARENT_PROCESS)` 依附父进程控制台，不破坏重定向管道。
- **结果隔离输出**：使用清晰的横幅块（`=== ONELAUNCHER RESULTS ===`）分隔业务结果与追踪日志，并提供易读纯文本与结构化 JSON 两种格式。

### 3.3 配置管理与版本迁移 (`src/config/`)
- 基于 `config.toml`，支持托盘一键热重载与 `sys: reload` 插件重载；重载路径同样执行版本迁移。
- **路径缺省回退**：`[plugins.<id>]` 下的 `path` 字段为可选配置，默认自动解析至 `"plugins/<id>"`，支持极简注册。
- **严格映射原则**：严格保持配置项与运行时逻辑的一一映射，支持常规配置、外观尺寸、日志等级、网络代理与插件池。
- **格式版本化与就地迁移 (`src/config/migration.rs`)**：
  - 配置文件顶层记录 `config_version`，取值直接对齐 `CARGO_PKG_VERSION`；模板与程序版本由单元测试强制一致，避免漂移。
  - 启动与重载时比较版本：相等则完全不触碰文件；文件更旧则备份为 `config.toml.bak-v<旧版本>`，用 `toml_edit` 就地补齐模板中缺失的配置项（含注释），随后更新版本号；文件更新则只告警、不写回，防止降级覆盖。
  - 迁移保留用户已有取值、键顺序、自定义注释与 `[plugins.*]` 段；文件头部注释块被移动到版本键上方而非重复。
  - 配置文件无法解析时备份为 `config.toml.broken-<时间戳>` 并用最新模板重建，保证程序仍可启动。
  - 写回采用「临时文件 + 重命名」原子替换；迁移备份最多保留 3 份。
- **设置窗口 (`src/ui/settings_window.rs`)**：
  - 托盘右键「设置」打开独立 GPUI 窗口（`WindowKind::Normal`，带系统标题栏与关闭按钮），使用 `gpui-component` 的 `Settings` 组件渲染侧边栏与分组表单。
  - 编辑草稿保存在 `Entity<SettingsModel>` 中，覆盖 `[general]`、`[appearance]`、`[apps]`、`[log]`、`[network]` 全部字段以及 `[plugins.<id>]` 的 `enabled` / `prefix` / `name`；插件私有 `[plugins.<id>.config]` 不在界面中编辑。
  - 全局热键为点击后按键录入控件：点击时把焦点置于根视图（`track_focus` + `capture_key_down`）以接收按键，录制期间临时注销全局热键（`suspend_global_hotkey`）避免当前热键拦截按键，`Esc` 取消，录入完成或关闭窗口时恢复。
  - 额外扫描目录以列表展示并调用系统文件夹选择对话框（`IFileOpenDialog`）添加：对话框在独立 STA 线程执行，结果经 channel 回传 UI 线程更新草稿，避免模态循环阻塞 GPUI 消息循环导致重入崩溃；排除关键词以列表展示并通过输入框逐项添加。
  - 插件按插件显示名分块（`SettingGroup`），每组包含启用开关、触发前缀、显示名称与卸载按钮；插件 metadata 通过隔离 QuickJS Context 执行插件模块获取（`src/plugin/meta.rs`）并与 config 显式配置合并，缺少 metadata 的插件不允许加载；已启用插件显示 Worker 加载结果，禁用/未配置插件通过扫描插件目录解析 metadata 显示。
  - 插件页提供两个安装入口：从云端安装（`src/plugin/install.rs`：URL 解析、下载、metadata 分析、依赖资源落盘）与从本地文件安装（选择本地 `index.js`，读取脚本、解析 metadata 并把同目录依赖资源复制到插件目录）；配置由 UI 线程写入，安装期间在安装区域显示内嵌 `Progress` 进度条，进度由安装线程经 channel 回传 UI 线程；卸载（Worker `unload_plugin` 释放 DLL 句柄后移除配置并删除目录）与本地未配置插件的发现和「添加配置并启用」。
  - `PluginManager` 维护插件 id → DLL 句柄映射表（`HashMap<String, Arc<LoadedDynamicLibraries>>`，`Arc` 共享句柄），`unload_plugin` 先移除插件 Context 再从映射表移除句柄以 `FreeLibrary`；`ConfigManager` 的 `save` / `add_plugin` / `remove_plugin` 由写锁串行化，`toml_edit` 就地修改保留注释与子表。
  - 「保存并应用」调用 `ConfigManager::save`（`toml_edit` 就地更新磁盘文件并保留注释），随后触发 `UiEvent::ReloadConfig` 复用主窗口重载逻辑即时生效；热键在保存前用 `parse_hotkey` 校验格式。
  - 关闭窗口时若草稿与上次加载/保存的配置不一致，弹原生确认框询问是否放弃修改并退出；「恢复默认」保留插件配置、仅重置其余字段。

### 3.4 GPUI-Kit 渲染与图标异步缓存 (`src/ui/`)
- **渲染层**：主窗口基于 `gpui-kit`（GPUI + `gpui-component` + Lucide 图标资源）构建，由 D3D11 后端绘制，取代早期的 Win32 GDI 双缓冲实现。
- **窗口形态**：`WS_POPUP` 无边框窗口，关闭 DWM 圆角（`DWMWCP_DONOTROUND`）、非客户区渲染与边框色，使面板与客户区严格重合；面板本身不做圆角，避免与系统矩形阴影形成色差。
- **主题**：深色渐变卡片（`#1B1B21` → `#121216`）、天青到靛蓝的选中高亮、等宽字距与统一文字列对齐。
- **隐藏态低功耗与 VSync 暂停**：通过 Cargo `[patch.crates-io]` 使用 `vendor/gpui-pre-windows` 本地补丁。VSync 线程先检查是否存在可呈现窗口：全部隐藏、最小化或被 DWM cloak 时不再调用 `DwmFlush()`，也不对隐藏窗口执行 `RedrawWindow()`，而是阻塞等待 `VsyncWake` 条件变量；窗口显示、恢复、新建/销毁以及停止 VSync 时立即唤醒，500ms 兜底超时用于捕获虚拟桌面切换等无窗口消息的 cloak 变化。仅对可呈现窗口请求重绘，可见时保持原有帧节拍，不销毁窗口也不重建 DirectX 设备。
- **输入焦点与后台轮询**：启动时不为尚未显示的窗口聚焦输入框；隐藏时释放 GPUI 逻辑焦点，光标闪烁在 3 秒无活动后停止（重新聚焦或输入时恢复）；失焦检测线程在隐藏或禁用 `hide_on_blur` 时阻塞，显示或重载配置时唤醒。
- **列表渲染**：`uniform_list` 虚拟滚动，默认只渲染 `general.max_results` 条，超出部分通过滚动查看；行高固定，避免尺寸抖动。
- **尺寸自适应**：窗口宽度取 `appearance.width`（下限 500），高度由可见行数与屏幕可用高度共同决定，并缓存显示器高度避免每帧查询。
- **窗口拖动与位置记忆**：卡片顶部 8px 的空白条与底部状态栏都可作为拖动把手（前者位于输入文字上方不遮挡输入，后者本身没有点击/输入语义），通过 `PostMessageW(WM_NCLBUTTONDOWN, HTCAPTION)` 触发系统移动循环，天然支持 Aero Snap；位置在窗口隐藏时记录，唤出时按 `general.remember_position` 决定居中还是回到上次位置，并夹紧到所在显示器工作区。启用拖动必须用异步 `PostMessage`：同步 `SendMessage` 会让移动循环在 UI 线程上重入 GPUI 的消息处理并直接崩溃。
- **Tab 补全**：选中插件条目后按 `Tab`，输入框补成 `<prefix> <item.id>` 并立即重新查询，把候选态一步转为精确命令态。Tab 默认被 GPUI 用于焦点遍历，因此通过 `KeyBinding` 绑定到自定义 Action 后再处理，补全逻辑本身不引入新字段。
- **右键上下文菜单**：插件条目支持右键菜单（仅实现 `on_rclick` 的插件）。菜单由 UI 渲染的浮层承载，贴着鼠标位置并夹在窗口内；`Up` / `Down` 切换、`Enter` 执行、`Esc` 或点击菜单外部关闭。菜单打开时独占键盘输入，不会误触搜索框。
- **图标管线 (`src/ui/icon_extractor.rs`)**：
  - 缓存只保存 `RenderImage`（RGBA 像素），HICON 在 `GetDIBits` 读取像素后立即 `DestroyIcon`，不长期占用 GDI 对象。
  - 渲染线程只读缓存（`try_get_icon`）；未命中时绘制占位图标并投递后台任务（`request_icon`），因此 Shell/GDI 调用不会阻塞帧。
  - 后台单线程 Worker 消费两级优先队列：用户可见结果插队，启动预热排在队尾；已在预热队列中的引用会被提前。
  - 缓存按「引用 + 目标像素尺寸档」分桶（32/40/48/64），需要大于系统大图标的尺寸时走 `IShellItemImageFactory` 按尺寸取图，修复高 DPI 模糊。
  - 启动后预热全部已索引应用的图标（约 20 ms/个），使首次输入时图标基本就绪。
  - LRU 上限 512 条；插件 `cache_icon` 与内置预设固定 32 档。

### 3.5 应用程序检索与脱壳启动体系 (`src/indexer/`)
- **多源索引**：扫描系统与用户开始菜单（`.lnk`、`.exe`、`.url`）以及通过 `shell:AppsFolder` 提取已安装 UWP/MSIX 应用，支持拼音全拼与首字母模糊匹配。
- **索引时机**：仅在启动与「重载配置」时扫描磁盘，查询全部在内存索引上完成，不随输入扫盘。
- **脱壳非子进程启动与前台焦点交接机制**：
  - 启动优先通过 Windows 桌面外壳 Explorer COM 接口（`IShellDispatch2`），由 `explorer.exe` 创建进程，新进程父进程为 `explorer.exe`。
  - 将目标程序所在父目录配置为当前工作目录（CWD）。
  - **前台焦点交接**：在唤起前调用 `AllowSetForegroundWindow(ASFW_ANY)` 并指定 `SW_SHOWNORMAL` 显示状态。
- **后台启动与崩溃隔离**：应用启动投递到**单个常驻 Worker 线程**串行执行（`AppIndexManager::launch_async`），该线程在生命周期内只初始化一次 COM STA；`catch_unwind` 包裹 COM/Shell 调用，UI 在确认后立即隐藏，插件路径保持同步派发。早期实现每次启动新建一个分离线程，连续启动时线程与栈会短暂堆积，现已消除。
- **容错防护与静默兜底**：
  - 主程序全局配置 `SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX)`。
  - 在 COM 唤起不可用时降级调用 `ShellExecuteExW` 并配置 `SEE_MASK_FLAG_NO_UI` 掩码。

### 3.6 开机自启动 (`src/autostart.rs`)
- 配置项 `[general] auto_start`（默认 `false`）为唯一事实来源，启动与「重载配置」时同步一次。
- 写入当前用户 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`，值名 `OneLauncher`，内容为带引号的 exe 绝对路径。
- 条目在「任务管理器 → 启动」中可见、可随时禁用；实现**不触碰** `Explorer\StartupApproved\Run`，因此用户禁用后不会被程序自动恢复。
- 仅在注册表值与期望不一致时才写入或删除，避免无意义磁盘与注册表写入；只操作 HKCU，不涉及 HKLM、服务或计划任务。

### 3.7 可执行文件资源嵌入 (`build.rs`)
- 使用 `winresource` 将 `assets/app.ico`（由 `assets/logo.svg` 渲染，16~256 px 多尺寸、未压缩 DIB 帧以保证 GDI 兼容）写入 `RT_GROUP_ICON`。
- 同时写入 `VERSIONINFO`：`ProductName`、`FileDescription`、`FileVersion`、`ProductVersion`、`OriginalFilename`，版本取自 `Cargo.toml`。
- 资源编译失败（如缺少 Windows SDK 的交叉构建）降级为 `cargo:warning`，不阻断构建。

---

## 4. 插件生态

本仓库不内置任何插件。功能插件由独立仓库 [one-launcher-plugins](https://github.com/evalexp/one-launcher-plugins) 维护，不随本仓库分发；可在托盘设置窗口的「插件」页从云端地址或本地 `index.js` 安装到 `plugins/<id>/`，也可手动放入后在 `config.toml` 中配置 `[plugins.<id>]` 启用。安装、启用/禁用、卸载与本地未配置插件发现均由宿主设置界面直接完成。

宿主只提供通用能力（`launcher.*` API、`dynamic_library` 动态库绑定、`launcher.memory` 缓冲区分配等），不包含任何单个插件的特例逻辑——任何行为都来自插件自身的脚本声明。

| 插件 | 触发前缀 | 核心功能 | 归属 |
| :--- | :--- | :--- | :--- |
| **Clash 控制器** | `clash:` | 订阅自动备份与更新、MetaCubeXD 控制台跳转、系统代理一键启停（`batch_exec` + `auto_sudo`）、配置时间戳查看 | 独立维护 |
| **系统管理** | `sys:` | 快速退出程序、即时重载配置与插件、使用默认编辑器编辑 `config.toml` | 独立维护 |
| **极速计算器** | `=` | 高精度数学表达式快速解析与计算结果一键复制 | 独立维护 |
| **Everything 全盘搜索** | `fs:` | 联动 Everything SDK / 原生接口检索系统文件与路径定位；插件级 `max_results`（默认 50，硬上限 500）独立于 UI 渲染条数 | 独立维护 |
| **TOTP 动态令牌** | `otp:` | 基于标准 HMAC-SHA1 的 2FA 验证码离线实时计算与剪贴板复制 | 独立维护 |
| **调试工具** | `dbg:` | `launcher.debug` 指标读取、minidump 导出与 JSONL 快照 | 独立维护 |

---

## 5. 构建与分发交付体系

### 5.1 构建架构
- **目标平台**：Windows x64 (`x86_64-pc-windows-msvc`)。
- **构建脚本**：`build.rs` 负责嵌入图标与版本资源，依赖 Windows SDK 的 `rc.exe`。
- **发布构建配置**：`opt-level = 3`、`lto = true`、`codegen-units = 1`、`panic = "abort"`、`strip = true`。
- **CI 流水线**：基于 GitHub Actions (`.github/workflows/release.yml`)，严格配置仅在 Release Tag (`push.tags: ['v*']`) 触发自动编译与发布。

### 5.2 分发包体系
发布流程产出一个发行包与一份独立可执行文件：

1. **标准发布版 (`OneLauncher-${tag}-windows-x64.zip`)**：
   - 面向纯粹启动器需求的用户，纯净轻量。
   - 包含主程序 `one-launcher.exe`、默认纯净 `config.toml` 与使用说明，不携带任何预装插件。
2. **单文件直接下载 (`one-launcher-${tag}-windows-x64.exe`)**：
   - 包含版本标签的独立 Release 可执行程序，便于单文件快捷更新或部署。

### 5.3 配置文件兼容性
- 发布包内的 `config.toml` 携带当前 `config_version`；旧版本配置在首次启动时自动备份并就地补齐新增项，无需用户手工迁移。
- 配置版本高于当前程序时不会被降级覆盖，程序按已知字段只读运行并输出告警日志。

---

## 6. 版本更新记录

### v0.4.0
- **设置窗口与动态配置**：托盘右键新增「设置」，独立 GPUI 窗口覆盖通用、外观、应用索引、日志、网络与插件；配置通过 `toml_edit` 就地写回（保留注释）并触发重载即时生效；支持热键按键录入、额外扫描目录系统选择框、排除关键词列表、未保存关闭确认。
- **插件管理内置化**：设置窗口插件页支持从云端地址或本地 `index.js` 安装（内嵌进度条）、启用/禁用、卸载（Worker 释放 DLL 句柄后移除配置并删除目录）以及发现并启用本地未配置插件；插件 metadata 通过隔离 QuickJS Context 解析并与配置合并。
- **移除内置 plugin-manager 脚本**；发布流程仅发布程序（标准 zip 与单文件 exe），不再发布 with-plugin-manager 版本。
- **兼容性**：配置格式兼容，`config_version` 随版本更新为 `0.4.0`。

### v0.3.3
- **修复 VSync 导致的隐藏态 CPU 持续占用**：本地 vendor `gpui-pre-windows 0.3.15` 补丁在无可呈现窗口时暂停 `DwmFlush()` 与隐藏窗口 `RedrawWindow()`，通过 `VsyncWake` 在窗口显示/恢复/重建时立即唤醒，并以 500ms 超时兜底处理 cloak 状态变化；仅对可呈现窗口请求重绘。
- **清理隐藏态其他周期性工作**：取消启动聚焦；隐藏时释放逻辑焦点并启用 3 秒光标空闲停闪；失焦检测线程在隐藏或 `hide_on_blur = false` 时阻塞，配置重载后按需唤醒。
- **兼容性**：窗口生命周期与交互保持不变，不 detach GPU、不重建 DirectX 设备；配置格式兼容，`config_version` 随版本更新为 `0.3.3`。

### v0.3.2
- **仓库拆分**：`calculator` / `clash` / `debug` / `everything` / `system` / `totp` 移出本仓库独立维护，发行版只内置 `plugins/plugin-manager/`。宿主能力不受影响，第三方插件通过 `pm: install` 或手动放置到 `plugins/<id>/` 使用。
- **plugin-manager 条目 id**：`enable-<id>` / `disable-<id>` / `uninstall-<id>` / `install-<pid>` 这类连字符拼接的 id 被 Tab 补全后无法被 `on_query` 还原（切成 `-calculator`）。改为空格分隔的命令形式（`disable calculator`、`install <url>`），引导项 id 直接是子命令本身。

### v0.3.1
- **修复通用 FFI 的悬垂参数指针**：`libffi` 的 `Arg` 只保存地址，v0.3.0 在调用处用 `Arg::new(&(临时 usize))` 传字符串/指针参数，闭包结束即悬垂。debug 构建因栈槽未复用而侥幸正确，release 构建下调用任何带字符串或指针参数的动态库函数都会段错误（如 Everything 插件查询 `fs: l` 闪退）。现在 `CValue` 自身持有参数值（`Ptr` 存地址、`Wide` 构造时物化缓冲区指针），`as_arg` 返回指向其内部字段的引用，`cif.call` 期间稳定。
- **返回值按声明宽度读取**：`void` 返回不再读未初始化的 `rvalue`；窄整数与 `f32` 改用对应类型接收，消除同类未定义行为。
- **兼容性**：插件声明与配置无需改动，替换可执行文件即可。v0.3.0 因该缺陷不应继续使用。

### v0.3.0
- **通用 FFI 动态绑定**：`dynamic_library` 移除按签名硬编码的分支，改为运行期用 `libffi` 按插件声明构造调用，任意 DLL / 任意导出符号均可绑定；类型覆盖整数、浮点、`bool`、`void`、裸指针与 UTF-16 字符串，支持任意参数组合与栈传参。类型与符号在加载阶段校验，失败即报错。
- **`launcher.memory`**：新增 `alloc(byteLength)` / `read_utf16(buffer, charCount?)`。原生函数需要输出缓冲区时，插件自行分配 `ArrayBuffer` 并以普通 `ptr` 参数传入，宿主不再为「输出参数」定义特殊语义；缓冲区由 JS GC 回收，并有 64 MB 单次分配与 256 MB 插件堆上限兜底。
- **Everything 插件**：查询前用 `Everything_SetMax` 限制 SDK 结果集，宽泛查询的进程峰值从约 200 MB 降到 4 MB 以内；路径读取改为复用单块缓冲区 + `read_utf16` 解码。
- **测试基建**：新增 `tests/fixtures/ffi_lib` 测试 DLL，覆盖整数/浮点/布尔/零参/混合参数/六参数栈传参/字符串输出缓冲，配合 `test_dynamic_library_arbitrary_signatures` 与 GC 回收测试。

### v0.2.3
- **插件右键菜单**：新增可选生命周期 `on_rclick(item)` 与 `on_menu_select(item, actionId)`。菜单项的闭包由插件 Context 内的注册表持有，宿主只传 `id` 回查执行，避免跨 FFI 持久化 JS 函数；菜单关闭（点外部/Esc/隐藏/执行后）立即释放本次登记的闭包。未实现 `on_rclick` 的旧插件完全兼容。
- **右键菜单 UI**：浮层锚定鼠标、`Up`/`Down` 切换、`Enter` 执行、`Esc` 或点击外部关闭；遮罩层 `occlude` 阻止点击穿透到下层结果行。
- **Tab 补全**：选中插件条目按 `Tab`，查询补成 `<prefix> <item.id>` 并立即重新查询；Tab 通过 `KeyBinding` 绑定到自定义 Action（GPUI 默认用它做焦点遍历）。
- **窗口拖动与位置记忆**：顶部 8px 空白条与底部状态栏可拖动窗口，走系统移动循环（Aero Snap）；`general.remember_position` 控制唤出时居中或沿用上次位置，位置按显示器工作区夹紧。
- **插件调试接口**：`launcher.debug` 提供内存/句柄/线程/QuickJS 运行时统计，以及 minidump（`dump()`）与 JSONL（`export()`）导出；配套 `dbg:` 插件。全部为主动调用，宿主不做后台采样。
- **性能**：应用启动改投递到常驻 Worker（COM 只初始化一次）；`cache_icon` 按内容哈希去重，相同像素共享同一 `RenderImage`；结果列表改用 `Arc` 快照，输入路径不再克隆整份配置。

### v0.2.2
- **plugin-manager 配置写入**：`pm: install` 改用逐行表头扫描定位 `[plugins.<id>]`（跳过注释与字符串内容），修复此前正则命中模板注释示例、把配置写进注释区的问题；`enable` / `disable` / `uninstall` 复用同一套段落定位逻辑。

### v0.2.1
- **图标管线重构**：
  - 图标提取移出渲染线程，改为后台 Worker + 高/低优先级队列，渲染路径只读内存缓存。
  - 缓存仅保留 `RenderImage`，HICON 提取后立即销毁；缓存 150 个图标后 GDI 句柄稳定在 56 个。
  - 启动预热全部应用图标；用户可见结果插队，预热中的引用可被提前。
  - 缓存按目标像素尺寸分档（32/40/48/64），高 DPI 走 `IShellItemImageFactory` 按尺寸取图。
  - 图标缓存引入 LRU 上限（512 条）。
- **热路径减负**：结果列表改 `Arc` 快照、配置按需读取、显示器高度缓存、窗口尺寸未变时不再重复 `resize`。

### v0.2.0
- **GPUI-Kit 界面重构**：基于 `gpui-kit` 重写主窗口，深色现代风格，`uniform_list` 虚拟滚动，默认只渲染 `general.max_results` 条。
- **窗口形态调整**：移除 caption 边框与 DWM 圆角/阴影/边框，面板与客户区严格重合。
- **应用启动后台化**：独立线程 + `catch_unwind` 隔离 COM/Shell 异常，确认后 UI 立即隐藏。
- **Everything 插件结果上限**：插件级 `max_results`，与 UI 渲染条数解耦。
- **开机自启动**：新增 `general.auto_start`，写入当前用户 Run 注册表项。
- **exe 图标与版本信息**：新增 `build.rs`，嵌入多尺寸图标与 `VERSIONINFO`。
- **配置文件版本化与迁移**：顶层 `config_version` + 就地迁移 + 损坏重建。

### v0.1.1-pre
- **应用程序启动架构升级**：
  - 接入 Windows 桌面外壳 Explorer COM 接口（`IShellDispatch2`），由 `explorer.exe` 代理创建应用程序进程。
  - 启动目标程序时注入父目录作为当前工作目录（CWD）。
  - 保留 `ShellExecuteExW`（携带 `SEE_MASK_FLAG_NO_UI`）作为降级兜底路径。
- **系统错误模式与焦点管理**：
  - 主程序全局启用 `SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX)`。
  - 在唤起程序与调用 `open_system_path` 时调用 `AllowSetForegroundWindow(ASFW_ANY)` 并指定 `SW_SHOWNORMAL` 状态。
- **依赖特性配置**：
  - `Cargo.toml` 中 `windows` 依赖引入 `Win32_System_Diagnostics_Debug` 特性。

### v0.1.0-pre
- 初始架构设计与双发布构建流水线建立。
- 极速计算器、Clash 控制器、系统管理、TOTP 与插件管理器就绪。
