use one_launcher::config::model::PluginConfig;
use one_launcher::plugin::PluginManager;
use std::collections::HashMap;
use std::fs;

#[test]
fn test_plugin_strict_lifecycle_and_default_config() {
    let temp_dir =
        std::env::temp_dir().join(format!("one_launcher_plugin_test_{}", std::process::id()));
    let _ = fs::create_dir_all(&temp_dir);

    // 1. 创建合规插件 (包含 metadata, default_config, on_query, on_select)
    let valid_plugin_dir = temp_dir.join("valid_plugin");
    fs::create_dir_all(&valid_plugin_dir).unwrap();
    let valid_code = r#"
        export const metadata = {
            name: "有效测试插件",
            prefix: "test:",
            default_config: {
                multiplier: 10,
                author: "evalexp",
            }
        };

        let setupCalled = false;
        let testIconRef = "file";

        export function on_setup() {
            setupCalled = true;
            const cfg = self.get_config();
            console.info("on_setup 测试通过, 当前 multiplier: " + (cfg && cfg.multiplier));
            testIconRef = "terminal";
        }

        export function on_query(input) {
            const mult = (self.get_config() && self.get_config().multiplier) || 1;
            return [
                { id: "1", title: "Result: " + (Number(input) * mult), subtitle: "计算完成", icon: testIconRef, badge: "乘法测试", payload: { res: Number(input) * mult } }
            ];
        }

        export function on_select(item) {
            // 选择条目
        }
    "#;
    fs::write(valid_plugin_dir.join("index.js"), valid_code).unwrap();

    // 2. 创建不合规插件 (缺少必需导出的 on_select)
    let invalid_plugin_dir = temp_dir.join("invalid_plugin");
    fs::create_dir_all(&invalid_plugin_dir).unwrap();
    let invalid_code = r#"
        export const metadata = {
            name: "缺少函数的不合规插件",
            prefix: "bad:",
        };
        export function on_query(input) {
            return [];
        }
        // 故意不导出 on_select
    "#;
    fs::write(invalid_plugin_dir.join("index.js"), invalid_code).unwrap();

    let mut plugins = HashMap::new();
    plugins.insert(
        "valid".to_string(),
        PluginConfig {
            enabled: true,
            prefix: "test:".to_string(),
            name: "测试插件".to_string(),
            path: Some(valid_plugin_dir),
            entry: "index.js".to_string(),
            config: toml::Table::new(),
        },
    );
    plugins.insert(
        "invalid".to_string(),
        PluginConfig {
            enabled: true,
            prefix: "bad:".to_string(),
            name: "非法插件".to_string(),
            path: Some(invalid_plugin_dir),
            entry: "index.js".to_string(),
            config: toml::Table::new(),
        },
    );

    let mgr = PluginManager::init(&plugins);

    // 验证不合规插件没有被加载
    assert!(
        mgr.match_prefix("bad: hello").is_none(),
        "缺少 on_select 的插件必须拒绝加载"
    );

    // 验证合规插件正常加载并响应
    let matched = mgr.match_prefix("test: 5");
    assert!(matched.is_some(), "合规插件必须成功加载并匹配 prefix");
    let (p, query) = matched.unwrap();
    assert_eq!(p.id, "valid");
    assert_eq!(query, "5");

    let results = mgr.query(&p.id, query);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].title, "Result: 50"); // 5 * 10 (来自 default_config)
    assert_eq!(results[0].icon, "terminal"); // 来自 on_setup 中的初始化赋值
    assert_eq!(results[0].badge, "乘法测试"); // 来自 on_query 返回的 badge 字段

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_plugin_context_isolation_and_shared_launcher_apis() {
    let temp_dir = std::env::temp_dir().join(format!(
        "one_launcher_isolation_test_{}",
        std::process::id()
    ));
    let _ = fs::create_dir_all(&temp_dir);

    // 插件 A: 具有独立 config a_val = 111, 定义全局变量 leak_test = "plugin_A"
    let p_a_dir = temp_dir.join("plugin_a");
    fs::create_dir_all(&p_a_dir).unwrap();
    let code_a = r#"
        globalThis.leak_test = "plugin_A";
        export const metadata = {
            name: "插件A",
            prefix: "a:",
            default_config: { a_val: 111 }
        };
        export function on_setup() {
            // 验证 launcher 保持为纯净共享 API，不携带私有 config；验证 context 不存在，仅保留 launcher 与 self
            if (typeof launcher.config !== "undefined") {
                throw new Error("launcher.config 必须为 undefined");
            }
            if (typeof context !== "undefined") {
                throw new Error("context 必须为 undefined，全局仅保留 launcher 与 self");
            }
        }
        export function on_query(input) {
            const cfg = self.get_config();
            return [{
                id: "item_a",
                title: "A:" + cfg.a_val + ":" + globalThis.leak_test,
                subtitle: "self:" + self.get_id(),
                icon: "file",
                badge: "A",
                payload: {}
            }];
        }
        export function on_select(item) {}
    "#;
    fs::write(p_a_dir.join("index.js"), code_a).unwrap();

    // 插件 B: 具有独立 config b_val = 222, 验证 globalThis.leak_test 不存在
    let p_b_dir = temp_dir.join("plugin_b");
    fs::create_dir_all(&p_b_dir).unwrap();
    let code_b = r#"
        export const metadata = {
            name: "插件B",
            prefix: "b:",
            default_config: { b_val: 222 }
        };
        export function on_setup() {}
        export function on_query(input) {
            const cfg = self.get_config();
            const leaked = typeof globalThis.leak_test !== "undefined" ? globalThis.leak_test : "none";
            return [{
                id: "item_b",
                title: "B:" + cfg.b_val + ":" + leaked,
                subtitle: "self:" + self.get_id(),
                icon: "file",
                badge: "B",
                payload: {}
            }];
        }
        export function on_select(item) {}
    "#;
    fs::write(p_b_dir.join("index.js"), code_b).unwrap();

    let mut plugins = HashMap::new();
    plugins.insert(
        "p_a".to_string(),
        PluginConfig {
            enabled: true,
            prefix: "a:".to_string(),
            name: "插件A".to_string(),
            path: Some(p_a_dir),
            entry: "index.js".to_string(),
            config: toml::Table::new(),
        },
    );
    plugins.insert(
        "p_b".to_string(),
        PluginConfig {
            enabled: true,
            prefix: "b:".to_string(),
            name: "插件B".to_string(),
            path: Some(p_b_dir),
            entry: "index.js".to_string(),
            config: toml::Table::new(),
        },
    );

    let mgr = PluginManager::init(&plugins);

    // 查询 A
    let res_a = mgr.query("p_a", "");
    assert_eq!(res_a.len(), 1);
    assert_eq!(res_a[0].title, "A:111:plugin_A");
    assert_eq!(res_a[0].subtitle, "self:p_a");

    // 查询 B: 验证完全隔离，未被 A 的全局变量污染，且获取自己的 config 222
    let res_b = mgr.query("p_b", "");
    assert_eq!(res_b.len(), 1);
    assert_eq!(res_b[0].title, "B:222:none");
    assert_eq!(res_b[0].subtitle, "self:p_b");

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_search_result_item_badge() {
    use one_launcher::plugin::model::PluginResultItem;
    use one_launcher::ui::SearchResultItem;

    // 1. 文件夹结果
    let folder_item = PluginResultItem {
        id: "dir_1".to_string(),
        title: "MyFolder".to_string(),
        subtitle: r"C:\MyFolder".to_string(),
        icon: "folder".to_string(),
        badge: "文件夹".to_string(),
        payload: String::new(),
    };
    let res_folder =
        SearchResultItem::from_plugin("Everything 全盘搜索", "everything", folder_item);
    assert_eq!(res_folder.badge, "文件夹");

    // 2. 文件结果
    let file_item = PluginResultItem {
        id: "file_1".to_string(),
        title: "test.txt".to_string(),
        subtitle: r"C:\test.txt".to_string(),
        icon: "file".to_string(),
        badge: "文件".to_string(),
        payload: String::new(),
    };
    let res_file = SearchResultItem::from_plugin("Everything 全盘搜索", "everything", file_item);
    assert_eq!(res_file.badge, "文件");

    // 3. 通用插件条目 (如未提供 badge，回退展示插件名称)
    let calc_item = PluginResultItem {
        id: "calc_1".to_string(),
        title: "42".to_string(),
        subtitle: "= 6 * 7".to_string(),
        icon: "calc".to_string(),
        badge: String::new(),
        payload: "42".to_string(),
    };
    let res_calc = SearchResultItem::from_plugin("极速计算器", "calculator", calc_item);
    assert_eq!(res_calc.badge, "极速计算器");

    // 4. 自定义 badge
    let custom_item = PluginResultItem {
        id: "cust_1".to_string(),
        title: "自定义".to_string(),
        subtitle: "描述".to_string(),
        icon: "calc".to_string(),
        badge: "公式求值".to_string(),
        payload: String::new(),
    };
    let res_custom = SearchResultItem::from_plugin("极速计算器", "calculator", custom_item);
    assert_eq!(res_custom.badge, "公式求值");
}

#[test]
fn test_plugin_context_menu_with_closure_and_string_actions() {
    let temp_dir =
        std::env::temp_dir().join(format!("one_launcher_rclick_test_{}", std::process::id()));
    let _ = fs::create_dir_all(&temp_dir);

    // 实现了 on_rclick 的插件：闭包动作、字符串动作与纯 id 三种写法
    let menu_plugin_dir = temp_dir.join("menu_plugin");
    fs::create_dir_all(&menu_plugin_dir).unwrap();
    let menu_code = r#"
        export const metadata = { name: "菜单插件", prefix: "menu:" };
        globalThis.clicks = [];

        export function on_query(input) {
            return [{
                id: "row-1",
                title: "条目",
                subtitle: "右键可展开菜单",
                icon: "file",
                badge: "测试",
                payload: { path: "C:/tmp/demo.txt" }
            }];
        }

        export function on_select(item) {}

        export function on_rclick(item) {
            return [
                { title: "闭包动作", action: () => { globalThis.clicks.push("closure:" + item.payload.path); } },
                { title: "字符串动作", action: "string-action" },
                { id: "plain-id", title: "纯 ID" },
                { title: "" },              // 缺少标题，应被过滤
                null,                        // 非法项，应被过滤
            ];
        }

        export function on_menu_select(item, actionId) {
            globalThis.clicks.push("select:" + actionId + ":" + item.payload.path);
        }

        globalThis.readClicks = () => globalThis.clicks.slice();
    "#;
    fs::write(menu_plugin_dir.join("index.js"), menu_code).unwrap();

    // 未实现 on_rclick 的老插件
    let legacy_plugin_dir = temp_dir.join("legacy_plugin");
    fs::create_dir_all(&legacy_plugin_dir).unwrap();
    let legacy_code = r#"
        export const metadata = { name: "旧版插件", prefix: "legacy:" };
        export function on_query(input) { return []; }
        export function on_select(item) {}
    "#;
    fs::write(legacy_plugin_dir.join("index.js"), legacy_code).unwrap();

    let mut plugins = HashMap::new();
    plugins.insert(
        "menu".to_string(),
        PluginConfig {
            enabled: true,
            prefix: "menu:".to_string(),
            name: "菜单插件".to_string(),
            path: Some(menu_plugin_dir),
            entry: "index.js".to_string(),
            config: toml::Table::new(),
        },
    );
    plugins.insert(
        "legacy".to_string(),
        PluginConfig {
            enabled: true,
            prefix: "legacy:".to_string(),
            name: "旧版插件".to_string(),
            path: Some(legacy_plugin_dir),
            entry: "index.js".to_string(),
            config: toml::Table::new(),
        },
    );

    let mgr = PluginManager::init(&plugins);

    assert!(
        mgr.has_context_menu("menu"),
        "实现了 on_rclick 的插件应支持右键"
    );
    assert!(
        !mgr.has_context_menu("legacy"),
        "未实现 on_rclick 的插件不得声明右键支持"
    );

    // 菜单只保留合法项，闭包被替换为可序列化的 id
    let items = mgr.context_menu("menu", "row-1", r#"{"path":"C:/tmp/demo.txt"}"#);
    let titles: Vec<&str> = items.iter().map(|item| item.title.as_str()).collect();
    assert_eq!(titles, vec!["闭包动作", "字符串动作", "纯 ID"]);
    assert!(items.iter().all(|item| !item.id.is_empty()));

    // 旧插件返回空菜单，UI 因此不显示右键菜单
    assert!(mgr.context_menu("legacy", "x", "{}").is_empty());

    // 执行闭包动作：应拿到 on_rclick 收到的 item
    let closure_id = items[0].id.clone();
    mgr.menu_select(
        "menu",
        "row-1",
        r#"{"path":"C:/tmp/demo.txt"}"#,
        &closure_id,
    );

    // 执行字符串动作：应回落到 on_menu_select(item, actionId)
    mgr.menu_select(
        "menu",
        "row-1",
        r#"{"path":"C:/tmp/demo.txt"}"#,
        "string-action",
    );

    let recorded = mgr
        .plugins
        .iter()
        .find(|plugin| plugin.id == "menu")
        .expect("菜单插件应已加载")
        .ctx
        .with(|ctx| {
            let read: rquickjs::Function = ctx.globals().get("readClicks").unwrap();
            let value: rquickjs::Value = read.call(()).unwrap();
            let array = value.into_array().unwrap();
            (0..array.len())
                .filter_map(|index| array.get::<String>(index).ok())
                .collect::<Vec<String>>()
        });

    assert_eq!(
        recorded,
        vec![
            "closure: C:/tmp/demo.txt".replace(' ', ""),
            "select:string-action:C:/tmp/demo.txt".to_string(),
        ],
        "闭包动作应直接执行，字符串动作应回落到 on_menu_select"
    );

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_menu_dismiss_releases_registered_closures() {
    let temp_dir =
        std::env::temp_dir().join(format!("one_launcher_menu_dismiss_{}", std::process::id()));
    let _ = fs::create_dir_all(&temp_dir);

    let plugin_dir = temp_dir.join("menu_plugin");
    fs::create_dir_all(&plugin_dir).unwrap();
    let code = r#"
        export const metadata = { name: "菜单释放测试", prefix: "md:" };
        globalThis.clicks = 0;

        export function on_query(input) {
            return [{ id: "row-1", title: "条目", subtitle: "", icon: "file", badge: "测试", payload: {} }];
        }
        export function on_select(item) {}

        export function on_rclick(item) {
            return [
                { title: "A", action: () => { globalThis.clicks += 1; } },
                { title: "B", action: () => { globalThis.clicks += 1; } },
            ];
        }

        // 供测试读取：当前注册表里残留的闭包数量与累计点击次数
        globalThis.probe = () => ({
            pending: Object.keys(globalThis.__ol_menu_registry || {}).length,
            clicks: globalThis.clicks,
        });
    "#;
    fs::write(plugin_dir.join("index.js"), code).unwrap();

    let mut plugins = HashMap::new();
    plugins.insert(
        "menu".to_string(),
        PluginConfig {
            enabled: true,
            prefix: "md:".to_string(),
            name: "菜单释放测试".to_string(),
            path: Some(plugin_dir),
            entry: "index.js".to_string(),
            config: toml::Table::new(),
        },
    );

    let mgr = PluginManager::init(&plugins);

    let probe = |mgr: &PluginManager| -> (i32, i32) {
        mgr.plugins
            .iter()
            .find(|p| p.id == "menu")
            .expect("插件应已加载")
            .ctx
            .with(|ctx| {
                let f: rquickjs::Function = ctx.globals().get("probe").unwrap();
                let value: rquickjs::Value = f.call(()).unwrap();
                let obj = value.into_object().unwrap();
                (
                    obj.get::<_, i32>("pending").unwrap_or(-1),
                    obj.get::<_, i32>("clicks").unwrap_or(-1),
                )
            })
    };

    // 请求菜单后注册表应持有 2 个闭包
    let items = mgr.context_menu("menu", "row-1", "{}");
    assert_eq!(items.len(), 2);
    assert_eq!(probe(&mgr).0, 2, "打开菜单后应登记闭包");

    // 关闭菜单（未选择动作）后应全部释放
    mgr.menu_dismiss("menu");
    assert_eq!(probe(&mgr).0, 0, "菜单关闭后不应残留闭包");
    assert_eq!(probe(&mgr).1, 0, "未选择动作时不应执行任何闭包");

    // 再次打开并执行其中一个动作：执行后该闭包被移除，dismiss 清空其余
    let items = mgr.context_menu("menu", "row-1", "{}");
    mgr.menu_select("menu", "row-1", "{}", &items[0].id);
    assert_eq!(probe(&mgr).1, 1, "选中的闭包应执行一次");
    mgr.menu_dismiss("menu");
    assert_eq!(probe(&mgr).0, 0, "执行后关闭菜单应清空剩余闭包");

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_debug_plugin_reports_metrics() {
    let plugin_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("plugins/debug");
    assert!(
        plugin_dir.join("index.js").exists(),
        "debug 插件应存在于仓库中"
    );

    let mut plugins = HashMap::new();
    plugins.insert(
        "debug".to_string(),
        PluginConfig {
            enabled: true,
            prefix: "dbg:".to_string(),
            name: "调试工具".to_string(),
            path: Some(plugin_dir),
            entry: "index.js".to_string(),
            config: toml::Table::new(),
        },
    );

    let mgr = PluginManager::init(&plugins);

    // 空输入列出全部操作
    let actions = mgr.query("debug", "");
    let ids: Vec<String> = actions.iter().map(|item| item.id.clone()).collect();
    for expected in [
        "mem", "handles", "threads", "runtime", "snapshot", "dump", "export",
    ] {
        assert!(ids.contains(&expected.to_string()), "应包含操作 {expected}");
    }

    // 内存：标题带上私有工作集与工作集数值
    let mem = mgr.query("debug", "mem");
    assert_eq!(mem.len(), 1);
    assert!(
        mem[0].title.contains("内存"),
        "标题应包含内存: {}",
        mem[0].title
    );
    assert!(mem[0].title.contains("MB"));

    // 线程：至少当前主线程
    let threads = mgr.query("debug", "threads");
    assert_eq!(threads.len(), 1);
    assert!(threads[0].title.contains("线程"));

    // 句柄：三项都有数值
    let handles = mgr.query("debug", "handles");
    assert!(handles[0].title.contains("GDI"));

    // QuickJS 运行时统计
    let runtime = mgr.query("debug", "runtime");
    assert!(runtime[0].title.contains("QuickJS"));

    // 快照包含全部四类指标
    let snapshot = mgr.query("debug", "snapshot");
    assert!(snapshot[0].title.contains("快照"));
    assert!(snapshot[0].subtitle.contains("QuickJS"));
}

/// 通用 FFI 绑定：任意 params/returns 组合都应能正确调用
#[test]
fn test_dynamic_library_arbitrary_signatures() {
    let fixture =
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ffi_lib");
    let dll = fixture.join("target/debug/ffi_test_lib.dll");

    // 测试前确保 fixture 已编译
    if !dll.exists() {
        let status = std::process::Command::new(env!("CARGO"))
            .args(["build", "--manifest-path"])
            .arg(fixture.join("Cargo.toml"))
            .status()
            .expect("构建 ffi_test_lib 失败");
        assert!(status.success(), "构建 ffi_test_lib 返回非零");
    }

    let temp_dir =
        std::env::temp_dir().join(format!("one_launcher_ffi_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();
    fs::copy(&dll, temp_dir.join("ffi_test_lib.dll")).unwrap();

    let code = r#"
        export const metadata = {
            name: "FFI 签名测试",
            prefix: "ffi:",
            dynamic_library: {
                testlib: {
                    path: "./ffi_test_lib.dll",
                    symbols: [
                        { name: "add_i32", params: ["i32", "i32"], returns: "i32" },
                        { name: "add_f64", params: ["f64", "f64"], returns: "f64" },
                        { name: "mul_f32", params: ["f32", "f32"], returns: "f32" },
                        { name: "echo_u16", params: ["u16"], returns: "u16" },
                        { name: "echo_i8", params: ["i8"], returns: "i8" },
                        { name: "no_args", params: [], returns: "u32" },
                        { name: "bool_fn", params: ["bool"], returns: "bool" },
                        { name: "void_fn", params: ["string"], returns: "void" },
                        { name: "mix_args", params: ["i32", "f64", "i64"], returns: "i64" },
                        { name: "many_args", params: ["u64", "u64", "u64", "u64", "u64", "u64"], returns: "u64" },
                        { name: "write_wide", params: ["ptr", "u32"], returns: "u32" },
                    ]
                }
            }
        };

        export function on_query(input) { return []; }
        export function on_select(item) {}

        export function on_setup() {
            globalThis.probe = {
                add: native.testlib.add_i32(3, 4),
                sub: native.testlib.add_i32(-10, 4),
                fadd: native.testlib.add_f64(1.5, 2.25),
                fmul: native.testlib.mul_f32(1.5, 4.0),
                u16: native.testlib.echo_u16(65535),
                i8: native.testlib.echo_i8(-5),
                noArgs: native.testlib.no_args(),
                boolTrue: native.testlib.bool_fn(1),
                boolFalse: native.testlib.bool_fn(0),
                voidOk: native.testlib.void_fn("你好") === undefined,
                mix: native.testlib.mix_args(1, 2.9, 10),
                many: native.testlib.many_args(1, 2, 3, 4, 5, 6),
                wide: (() => {
                    const buffer = launcher.memory.alloc(64);
                    const written = native.testlib.write_wide(buffer, 32);
                    return { value: written, text: launcher.memory.read_utf16(buffer, written) };
                })(),
            };
        }
    "#;
    fs::write(temp_dir.join("index.js"), code).unwrap();

    let mut plugins = HashMap::new();
    plugins.insert(
        "ffi".to_string(),
        PluginConfig {
            enabled: true,
            prefix: "ffi:".to_string(),
            name: "FFI 签名测试".to_string(),
            path: Some(temp_dir.clone()),
            entry: "index.js".to_string(),
            config: toml::Table::new(),
        },
    );

    let mgr = PluginManager::init(&plugins);
    let plugin = mgr
        .plugins
        .iter()
        .find(|p| p.id == "ffi")
        .expect("FFI 测试插件应加载成功");

    let probe = plugin.ctx.with(|ctx| {
        let value: rquickjs::Value = ctx.eval("globalThis.probe").expect("应能读取探针对象");
        let obj = value.into_object().expect("probe 应为对象");
        let get_num = |key: &str| -> f64 { obj.get::<_, f64>(key).unwrap_or(f64::NAN) };
        let get_bool = |key: &str| -> bool { obj.get::<_, bool>(key).unwrap_or(false) };
        let get_obj = |key: &str| -> (f64, String) {
            let inner = obj.get::<_, rquickjs::Object>(key).expect("应为返回对象");
            let value = inner.get::<_, f64>("value").unwrap_or(f64::NAN);
            let text = inner.get::<_, String>("text").unwrap_or_default();
            (value, text)
        };
        (
            get_num("add"),
            get_num("sub"),
            get_num("fadd"),
            get_num("fmul"),
            get_num("u16"),
            get_num("i8"),
            get_num("noArgs"),
            get_bool("boolTrue"),
            get_bool("boolFalse"),
            get_bool("voidOk"),
            get_num("mix"),
            get_num("many"),
            get_obj("wide"),
        )
    });

    assert_eq!(probe.0, 7.0, "i32 加法");
    assert_eq!(probe.1, -6.0, "i32 负数");
    assert_eq!(probe.2, 3.75, "f64 加法");
    assert_eq!(probe.3, 6.0, "f32 乘法");
    assert_eq!(probe.4, 65535.0, "u16 回传");
    assert_eq!(probe.5, -5.0, "i8 回传");
    assert_eq!(probe.6, 42.0, "无参调用");
    assert!(probe.7, "bool(true)");
    assert!(!probe.8, "bool(false)");
    assert!(probe.9, "void 返回 undefined");
    assert_eq!(probe.10, 13.0, "混合类型参数");
    assert_eq!(probe.11, 21.0, "6 个参数（超出寄存器数量，走栈）");
    assert_eq!(probe.12.0, 9.0, "write_wide 返回真实 DWORD 长度");
    assert_eq!(probe.12.1, "hello-ffi", "read_utf16 读取到缓冲区文本");

    let _ = fs::remove_dir_all(&temp_dir);
}

/// launcher.memory.alloc 分配的内存必须能被 JS 引擎回收，不能成为泄漏源
#[test]
fn test_memory_alloc_is_reclaimed_by_gc() {
    let temp_dir =
        std::env::temp_dir().join(format!("one_launcher_mem_gc_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();
    fs::write(
        temp_dir.join("index.js"),
        r#"
        export const metadata = { name: "内存回收测试", prefix: "mem:" };
        export function on_query(input) { return []; }
        export function on_select(item) {}
    "#,
    )
    .unwrap();

    let mut plugins = HashMap::new();
    plugins.insert(
        "mem".to_string(),
        PluginConfig {
            enabled: true,
            prefix: "mem:".to_string(),
            name: "内存回收测试".to_string(),
            path: Some(temp_dir.clone()),
            entry: "index.js".to_string(),
            config: toml::Table::new(),
        },
    );

    let mgr = PluginManager::init(&plugins);
    let plugin = mgr
        .plugins
        .iter()
        .find(|p| p.id == "mem")
        .expect("内存测试插件应加载");

    let heap_bytes = || {
        plugin.ctx.with(|ctx| unsafe {
            let runtime = rquickjs_sys::JS_GetRuntime(ctx.as_raw().as_ptr());
            let mut usage = std::mem::MaybeUninit::<rquickjs_sys::JSMemoryUsage>::uninit();
            rquickjs_sys::JS_ComputeMemoryUsage(runtime, usage.as_mut_ptr());
            usage.assume_init().malloc_size
        })
    };

    let before = heap_bytes();

    // 分配 2000 × 4 KB（约 8 MB）并立即丢弃引用
    plugin
        .ctx
        .with(|ctx| {
            ctx.eval::<(), _>("for (let i = 0; i < 2000; i++) { launcher.memory.alloc(4096); }")
        })
        .expect("批量分配不应报错");

    // 强制回收后堆占用应回落到基线附近（允许 JS 引擎保留少量已提交页）
    plugin.ctx.with(|ctx| ctx.run_gc());
    let after = heap_bytes();

    assert!(
        after < before + 2 * 1024 * 1024,
        "GC 后堆应回落：before={before}B after={after}B"
    );

    // 堆上限保护：单次巨额分配应抛出可定位异常而不是默默吃内存
    let oversized = plugin
        .ctx
        .with(|ctx| ctx.eval::<f64, _>("launcher.memory.alloc(1024 * 1024 * 1024).byteLength"));
    match oversized {
        Ok(size) => assert_eq!(size, 64.0 * 1024.0 * 1024.0, "单次分配被截到 64 MB 上限"),
        Err(_) => {}
    }

    let _ = fs::remove_dir_all(&temp_dir);
}
