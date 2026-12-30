# OneLauncher

Windows 原生启动器：GPUI-Kit 渲染的现代界面 + QuickJS 插件体系。

## 核心指标

| 指标 | 实测值 |
| :--- | :--- |
| 可执行文件体积 | 18.8 MB（Release，含图标与版本资源） |
| 常驻内存 | 22.9 MB 私有工作集（总工作集 73.7 MB，含 GPU 纹理） |
| 全局呼出延迟 | 15.5 ms 中位数 |
| 隐藏空闲 CPU | 约 0%（隐藏期间暂停 VSync 轮询，无持续 CPU 占用） |
| 图标就绪 | 单图标约 20 ms（后台线程），启动后自动预热 |

> Windows 11 x64 / 1920×1080 @ 100% / Release 构建 / 空闲 15 秒后测量。

## 特性

- **现代界面**：基于 [GPUI-Kit](https://github.com/longbridge/gpui-kit) 的单窗口渲染（D3D11），深色主题、虚拟滚动、无边框面板，适配不同分辨率与 DPI。
- **低空闲占用**：隐藏或最小化时暂停 VSync 轮询与隐藏窗口重绘，失焦检测线程休眠，输入框光标在空闲后停止闪烁；常驻托盘不持续占用 CPU。
- **全局唤出**：默认快捷键 `Alt + Space`，`RegisterHotKey` 常驻监听。
- **应用搜索**：自动索引开始菜单与 UWP 应用，支持中文拼音全拼与首字母模糊检索；查询全部在内存索引上完成，不随输入扫盘。
- **后台启动**：应用启动委托独立线程并经 Explorer COM（`IShellDispatch2`）创建进程，失败降级 `ShellExecuteExW`；确认后 UI 立即隐藏，COM 异常被隔离。
- **异步图标**：图标提取在后台 Worker 完成，渲染线程只读缓存；缓存按尺寸分档并带 LRU 上限，高 DPI 下按需取更大尺寸。
- **开机自启动**：`[general] auto_start` 写入当前用户 Run 注册表项，可在「任务管理器 → 启动」中查看与禁用。
- **窗口拖动**：顶部空白条与底部状态栏均可拖动窗口（系统移动循环，支持 Aero Snap）；`[general] remember_position` 控制唤出时居中还是沿用上次拖动位置。
- **Tab 补全**：选中插件条目后按 `Tab`，输入框补全为 `<prefix> <id>` 并立即重新查询。
- **插件右键菜单**：插件可实现可选的 `on_rclick` 提供条目级上下文菜单，未实现的插件完全兼容。
- **插件体系**：内嵌 QuickJS 引擎，支持 JavaScript 插件与声明式 Native C DLL 动态链接绑定；每个插件运行在独立 Context 中。插件维护在 [one-launcher-plugins](https://github.com/evalexp/one-launcher-plugins) 仓库，可通过设置窗口的插件页从云端地址或本地 `index.js` 安装。
- **通用原生绑定**：`dynamic_library` 按插件声明的真实签名（整数/浮点/布尔/指针/UTF-16 字符串/`ArrayBuffer`）在运行期通过 `libffi` 构造调用，任意 DLL、任意导出符号均可直接使用；输出缓冲区由 `launcher.memory.alloc` 分配、JS GC 回收。
- **调试诊断**：插件可调用 `launcher.debug` 读取内存/句柄/线程/QuickJS 运行时指标，并按需导出 minidump 或 JSONL 快照。
- **设置窗口**：托盘右键「设置」打开可视化配置界面，覆盖通用、外观、应用索引、日志、网络；插件页支持从云端或本地 `index.js` 文件安装、启用/禁用、卸载以及发现并启用本地未配置插件；保存后立即生效，关闭时若有未保存修改会弹窗确认。
- **配置驱动**：基于 `config.toml`，支持托盘重载；配置文件带 `config_version`，升级时就地补齐新增项并保留用户内容，损坏时自动备份重建。

## 快速开始

```toml
# config.toml
[general]
hotkey = "Alt+Space"
max_results = 8
auto_start = false
# 唤出时是否沿用上次拖动位置（false = 始终居中）
remember_position = false

[appearance]
width = 680
```

托盘右键可打开设置窗口、编辑配置文件、重载配置或退出程序。

## 插件

本仓库不内置任何插件。插件（Clash 控制器、系统管理、计算器、Everything 搜索、TOTP、调试工具等）统一维护在：

**<https://github.com/evalexp/one-launcher-plugins>**

可在托盘设置窗口的「插件」页从云端地址或本地 `index.js` 文件安装，也可把插件目录放到 `plugins/<id>/` 后在 `config.toml` 中配置 `[plugins.<id>]` 启用。

## 插件开发

请查阅：[插件开发规范与指南 (SKILL.md)](docs/skills/SKILL.md)

## 架构说明

见 [DESIGN.md](DESIGN.md)；版本变更见 [CHANGELOG.md](CHANGELOG.md)。
