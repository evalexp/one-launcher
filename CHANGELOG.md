# Changelog

All notable changes to this project will be documented in this file.

## [v0.4.0] - 2026-12-30

### Features
- **托盘设置窗口**：托盘右键新增「设置」项，打开独立 GPUI 设置窗口，覆盖通用、外观、应用索引、日志、网络与插件页；保存后写回 `config.toml`（保留注释与格式）并触发重载即时生效；关闭时若有未保存修改弹窗确认。
- **全局热键录入**：点击后直接按下组合键录入，录制期间临时注销全局热键，`Esc` 取消。
- **列表与选择器**：额外扫描目录改为列表 + 系统文件夹选择对话框；排除关键词改为列表 + 输入框逐项添加。
- **插件管理内置化**：设置窗口插件页支持从云端地址（GitHub / Gitee / GitLab / 直链）或本地 `index.js` 文件安装（内嵌进度条）、启用/禁用、卸载（Worker 释放 DLL 句柄后移除配置并删除目录），并自动发现 `plugins/` 中未配置的本地插件；插件 metadata 通过隔离 QuickJS Context 启动时解析并与 config 合并，禁用插件也能正确显示名称与前缀。

### Changed
- **移除内置 plugin-manager 脚本**（`plugins/plugin-manager/`）；插件管理能力由设置窗口承接。
- **发布产物精简**：GitHub Actions 仅发布标准 zip 与单文件 exe，不再提供 with-plugin-manager 版本。
- 配置 `config_version` 更新为 `0.4.0`。

## [v0.3.3] - 2026-12-24

### Fixes
- **隐藏状态下的 CPU 持续占用（VSync 空转）**：修复 GPUI Windows 后端的 `VSyncProvider` 在窗口隐藏、最小化或不可呈现时仍以屏幕刷新率调用 `DwmFlush()` 并无效化窗口的问题。通过本地 `vendor/gpui-pre-windows` 补丁增加 `VsyncWake` 条件变量：没有可呈现窗口时暂停 VSync 轮询与隐藏窗口的 `RedrawWindow()`，窗口显示、恢复或重新创建时立即唤醒；保留 500ms 兜底以捕获虚拟桌面切换等 cloak 状态变化。
- **隐藏态输入焦点与轮询清理**：取消启动时对尚未显示窗口的输入框聚焦；隐藏时释放 GPUI 逻辑焦点，并将光标闪烁配置为 3 秒无活动后停止（重新聚焦或输入时恢复）；失焦检测线程在窗口隐藏或禁用 `hide_on_blur` 时阻塞，不再每 80ms 唤醒。
- 修复后隐藏空闲期间 VSync 线程不再产生周期性 CPU 占用，显示后的渲染节拍与窗口交互保持不变。

## [v0.3.2] - 2026-12-08

### Changed
- **仓库只保留插件管理器**：`calculator` / `clash` / `debug` / `everything` / `system` / `totp` 移出本仓库，独立维护在 <https://github.com/evalexp/one-launcher-plugins>。发行版只内置 `plugins/plugin-manager/`（`pm:`），作为在线安装、启用/禁用与卸载的统一入口；宿主能力不因此收窄——`launcher.*`、`dynamic_library`、`launcher.memory` 等通用接口全部保留，且不含任何单个插件的特例逻辑。
- 随之移除上述插件的集成测试；`cli_test` 改用 `plugin-manager` 作为隔离查询目标。

### Fixes
- **plugin-manager 条目 id 无法被 Tab 补全复用**：`enable-<id>` / `disable-<id>` / `uninstall-<id>` / `install-<pid>` 这类连字符拼接的 id 被 Tab 补全成 `pm: disable-calculator` 后，`on_query` 按子命令切分只会得到 `-calculator`，匹配不到任何插件，补全反而丢失结果。现在 id 改用空格分隔的命令形式（`disable calculator`、`install <url>`），引导项与提示项（「请输入地址」「当前没有已禁用的插件」等）的 id 统一为子命令本身（`install` / `enable` / `disable` / `uninstall`），Tab 后输入即为可回传的精确命令，补全闭环成立。

## [v0.3.1] - 2026-12-08

> [!WARNING]
> **强烈建议不要使用 v0.3.0，必须迁移至 v0.3.1。**
> v0.3.0 的通用 FFI 绑定存在未定义行为：字符串与指针参数传给 `libffi` 时引用了已被销毁的临时值。debug 构建因栈槽未被复用而侥幸正常，release 构建下调用任何带字符串或指针参数的动态库函数都会读到野指针并崩溃——表现为插件查询（如 `fs: l`）时进程直接闪退。v0.3.1 已修复，插件声明与配置完全兼容，**直接替换可执行文件即可**。

### Fixes
- **动态库调用段错误（v0.3.0 的高危缺陷）**：libffi 参数只保存地址，此前字符串与指针参数在调用处临时计算 `usize` 后取引用，闭包返回时临时值销毁，参数变成悬垂指针。未优化的 debug 构建里栈槽未被复用而侥幸正确，release 下读到野指针，Everything 插件查询 `fs: l` 时进程直接闪退。现在参数值物化在 `CValue` 内部，`cif.call` 期间地址稳定。
- **返回值按真实宽度读取**：`void` 返回的函数不再读取未初始化的 `rvalue`；窄整数与 `f32` 返回值改为按各自类型读取，消除同类未定义行为。

## [v0.3.0] - 2026-12-08

### Features
- **通用 FFI 动态绑定**：`dynamic_library` 不再依赖硬编码的签名分支，改为在运行期通过 `libffi` 按任意 `params` / `returns` 组合构造调用，支持整数（i8~u64 / usize / isize）、浮点（f32 / f64）、`bool`、`void`、裸指针、UTF-16 字符串与 `ArrayBuffer`。插件作者可以自由声明任意 DLL 的任意导出符号，多库同时声明互不影响；不支持的参数类型在加载阶段直接报错。
  - 符号声明必须与 DLL 真实签名一致，宿主不做任何针对具体 API 的推断；返回值严格由 `returns` 决定，`string` / `buffer` 不能作为返回类型。
  - 新增 `launcher.memory.alloc(byteLength)` / `read_utf16(buffer, charCount?)`：原生函数需要输出缓冲区时，插件自己分配 `ArrayBuffer` 并作为普通 `ptr` 参数传入，调用后解码读取。缓冲区由 JS GC 管理，另有 64 MB 单次分配与 256 MB 插件堆上限，超限抛出可定位异常。

## [v0.2.3] - 2026-12-08

### Performance
- **应用启动线程模型**：启动请求改投递到单个常驻 Worker 串行执行，不再每次新建并分离一个线程；Worker 线程生命周期内只初始化一次 COM STA，避免重复 `CoInitializeEx`/`CoUninitialize`。移除 `launch` 中每次重复设置的进程级 `SetErrorMode`。
- 实测：连续启动 200 次后进程内存 / 句柄 / 线程数完全平稳（无泄漏）；UI 路径连续启动 40 次亦稳定。
- **右键菜单闭包生命周期**：菜单关闭（点外部、Esc、窗口隐藏、执行动作后）会通知插件清空本次登记的闭包注册表，使闭包与该次菜单同生共死；实测连续 100 次打开/关闭或执行动作后内存、句柄、线程数完全平稳。
- **图标缓存去重**：
  - `launcher.cache_icon` 改为按字节内容哈希生成引用 ID，相同图片重复注册只保留一份缓存（此前每次调用都会新建一条 `icon_ref_N` 并重复解码）。
  - 解码后的 RGBA 像素按内容哈希共享同一个 `RenderImage`：多个快捷方式指向同一程序、或插件重复注册同一张图时，即使引用路径不同也只占一份图像内存。内容表仅存弱引用，随缓存淘汰自动失效。

### Fixes
- **Everything 插件内存占用**：插件此前未调用 `Everything_SetMax`，SDK 会把全盘匹配结果（宽泛关键词可达 70~80 万条）的完整路径拉进本进程，实测单个查询占据 130~200 MB 私有内存。现在查询前按 `max_results`（上限 500）限制 SDK 结果集，宽泛查询的进程峰值从约 200 MB 降到 4 MB 以内。为此给动态库绑定补上 `u32 -> void` 的调用约定。
- **右键菜单点击穿透**：菜单打开时给遮罩层加上鼠标遮挡（`occlude`），点击菜单项或菜单外部都只作用于菜单本身，不再连带触发位于同一坐标的结果行 `on_select`。

### Features
- **窗口拖动与位置记忆**：卡片顶部 8px 空白条与底部状态栏都可拖动窗口（悬停显示抓手光标，走系统移动循环，支持 Aero Snap）；新增 `general.remember_position`（默认 `false`）。默认每次唤出都居中；设为 `true` 时沿用本次运行中最后一次拖动的位置，并夹紧到该位置所在显示器的工作区，避免拖出屏幕后找不回。
- **Tab 补全**：选中插件条目后按 `Tab`，输入框自动补成 `<prefix> <item.id>` 并立即重新查询（如 `dbg: th` 选中「线程统计」后按 Tab 变为 `dbg: threads`）。重复按 Tab 幂等；应用条目与菜单打开时不触发。
- **插件调试接口 `launcher.debug`**：提供 `memory()` / `handles()` / `threads()` / `runtime()` / `snapshot()` 实时指标读取，以及 `dump()`（minidump，含完整内存与句柄表）与 `export()`（JSONL 追加）两种落盘方式；`set_output()` 可指定输出目录。全部接口仅在插件主动调用时执行，宿主不做后台采样。
- **debug 插件**：`dbg:` 前缀，查询即显示内存/句柄/线程/QuickJS 运行时数值，回车复制 JSON；`dbg: dump` 导出内存转储、`dbg: export` 追加统计快照、`dbg: output <dir>` 设置输出目录。
- **插件右键菜单**：新增可选生命周期 `on_rclick(item)`，插件可为结果条目返回上下文菜单；菜单项支持闭包动作（`action: () => {}`）、字符串动作与显式 `id`。闭包由插件 Context 内的注册表持有，宿主只传递可序列化的 `id`，点击时在同一 Worker 线程按 id 执行，避免跨 FFI 持久化 JS 函数。
- **`on_menu_select(item, actionId)`**：处理以字符串 / id 声明的菜单动作，需与 `on_rclick` 配合使用。
- **右键菜单 UI**：右键插件条目弹出浮层菜单，支持 `Up` / `Down` 切换、`Enter` 执行、`Esc` 或点击外部关闭；菜单打开期间独占键盘输入。未实现 `on_rclick` 的旧插件完全兼容，右键不显示菜单。
- **Everything 插件示例**：新增右键菜单（打开文件/文件夹、复制完整路径、打开所在目录）。

## [v0.2.2] - 2026-12-07

### Fixes
- **plugin-manager 配置写入位置**：修复 `pm: install` 把插件配置写进 `config.toml` 注释示例区的问题。此前使用正则定位 `[plugins.<id>]`，会命中模板中注释掉的示例行，导致注释块被真实配置覆盖。现改为逐行表头扫描（跳过注释与字符串内容），存在时只替换主段并保留 `[plugins.<id>.config]` 子表，不存在时追加到文件末尾；`enable` / `disable` / `uninstall` 复用同一套段落定位逻辑。

## [v0.2.1] - 2026-12-07

### Performance
- **图标提取移出渲染线程**：图标提取改由独立后台线程消费队列，渲染路径只读内存缓存；未命中时先画占位图标并在后台提取完成后重绘，避免首次输入时 Shell/GDI 调用阻塞帧。
- **消除 HICON 常驻**：缓存只保留 `RenderImage`（RGBA 像素），HICON 在读取像素后立即销毁。缓存 150 个图标后进程 GDI 句柄稳定在 56 个（此前每图标约 2 个常驻 GDI 对象）。
- **启动预热与优先级队列**：启动后按索引顺序在后台预热全部应用图标（约 20 ms/个）；用户可见结果的图标请求会插队，已排队中的预热任务也会被提前。
- **高 DPI 图标清晰度**：缓存按目标像素尺寸分档（32/40/48/64），需要大于系统大图标的尺寸时改走 `IShellItemImageFactory` 按尺寸取图，UWP 应用不再固定 32×32。
- **缓存上限**：图标缓存引入 LRU 上限（512 条），防止自定义扫描目录过大时无界增长；插件 `cache_icon` 与内置预设固定 32 档。
- **热路径减负**：
  - 结果列表改用 `Arc` 快照，渲染不再每帧深拷贝全部结果。
  - 输入处理不再每字符克隆完整配置，仅读取所需字段。
  - 缓存显示器可用高度，避免每帧查询显示器信息。
  - 窗口尺寸未变化时不再重复 `resize` 与 `SetWindowPos`。

### Measurements
- Release 构建：可执行文件 18.7 MB，私有工作集 22.9 MB（总工作集 73.7 MB，含 GPU 纹理），GDI 对象 56 个。
- 全局呼出延迟 15.5 ms（10 次采样中位数）；单图标提取约 20 ms（后台线程），150 项预热约 3 秒。

## [v0.2.0] - 2026-12-04

### Features
- **GPUI-Kit 界面重构**：
  - 基于 `gpui-kit` 重写启动器窗口，深色现代风格，并针对不同分辨率做自适应布局。
  - 列表默认只渲染 `general.max_results` 条，超出部分通过滚动查看；移除放大镜图标与占位提示，输入文字与结果标题对齐。
  - 应用启动改由后台线程委托（优先 `IShellDispatch2`，失败降级 `ShellExecuteExW`），并对 COM/Shell 调用做 panic 隔离，确认后 UI 立即隐藏。
- **Everything 插件结果上限**：新增插件级 `max_results`（默认 50，硬上限 500），与 `general.max_results` 独立，避免一次性构造超大结果集。
- **开机自启动**：新增 `general.auto_start`，写入当前用户 `Run` 注册表项，可在「任务管理器 → 启动」中看到并随时禁用；不会清除用户在任务管理器中的禁用标记。
- **exe 图标与版本信息**：新增 `build.rs`，将多尺寸图标与 `VERSIONINFO`（产品名、描述、版本）嵌入可执行文件。
- **配置文件版本化与迁移**：配置文件新增顶层 `config_version`（与程序版本对齐）。旧配置启动时自动备份并就地补齐模板新增项（保留注释、用户自定义值与 `[plugins.*]` 段）；无法解析的配置会备份后重建，不再导致程序无法启动。

### Fixes
- 移除窗口 caption 边框与系统圆角/阴影，面板与客户区严格重合，消除圆角外侧的方框色差。

## [v0.1.1-pre] - 2026-10-30

### Features
- **脱壳非子进程启动机制**：
  - 应用程序检索与启动模块（`AppIndexManager::launch`）接入 Windows 桌面外壳 Explorer COM 接口（`IShellDispatch2`），委托 `explorer.exe` 创建进程，新进程父进程为 `explorer.exe`。
  - 启动目标程序时将程序所在父目录注入为当前工作目录（CWD）。
  - Explorer COM 不可用时降级使用 `ShellExecuteExW` 并配置 `SEE_MASK_FLAG_NO_UI` 掩码。
- **系统错误模式配置**：
  - 主程序入口配置全局 `SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX)`。
- **前台焦点交接机制**：
  - 在唤起程序与调用 `open_system_path` 时调用 `AllowSetForegroundWindow(ASFW_ANY)` 并指定 `SW_SHOWNORMAL` 状态。
- **依赖更新**：
  - `Cargo.toml` 中 `windows` 依赖启用 `Win32_System_Diagnostics_Debug` 特性。

## [v0.1.0-pre] - 2026-10-29

### Features
- 基础启动器架构与 Win32 原生 GDI 界面。
- 多源应用程序索引（开始菜单快捷方式、UWP 现代应用）。
- QuickJS 插件系统与沙箱隔离。
- 内置插件：极速计算器、Clash 控制器、系统管理、TOTP 动态令牌、插件管理器。
- GitHub Actions 双发行包构建流水线。
