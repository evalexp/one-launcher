export const metadata = {
  name: "Everything 全盘文件搜索",
  prefix: "fs:",
  default_config: {
    // 单次查询最多返回的结果数，独立于 general.max_results。
    // UI 默认只展示 general.max_results 条，超出部分可通过滚动查看。
    max_results: 50,
  },
  dynamic_library: {
    Everything: {
      path: "./Everything64.dll",
      symbols: [
        { name: "Everything_SetMax", params: ["u32"], returns: "void" },
        { name: "Everything_SetSearchW", params: ["string"], returns: "void" },
        { name: "Everything_QueryW", params: ["bool"], returns: "bool" },
        { name: "Everything_GetNumResults", params: [], returns: "u32" },
        { name: "Everything_GetResultFullPathNameW", params: ["u32", "ptr", "u32"], returns: "u32" },
        { name: "Everything_IsFolderResult", params: ["u32"], returns: "bool" },
        { name: "Everything_GetLastError", params: [], returns: "u32" },
      ]
    }
  }
};

let fileIconRef = "file";
let folderIconRef = "folder";

/**
 * 插件初始化生命周期 (无参)
 */
export function on_setup() {
  fileIconRef = launcher.cache_icon("file");
  folderIconRef = launcher.cache_icon("folder");
  console.info("Everything 插件已就绪");
}

/**
 * 响应用户输入查询
 * @param {string} input 用户在 fs: 之后输入的检索词
 * @returns {Array<{id: string, title: string, subtitle: string, icon: string, payload: Object}>}
 */
export function on_query(input) {
  if (!input || input.trim() === "") {
    return [];
  }

  // 1. 设置搜索关键词并执行同步检索
  // 先确定上限，并限制 SDK 侧的结果集。
  // Everything SDK 默认返回全部匹配结果（宽泛关键词可达数十万条），这些路径会被
  // 完整拉进本进程内存（实测 130~200 MB）。SetMax 之后 SDK 只返回需要的条数。
  const cfg = self.get_config();
  const configured = Number(cfg && cfg.max_results);
  const maxResults =
    Number.isFinite(configured) && configured > 0 ? Math.floor(configured) : 50;
  const hardCap = Math.min(maxResults, 500);
  native.Everything.Everything_SetMax(hardCap);

  native.Everything.Everything_SetSearchW(input.trim());
  const ok = native.Everything.Everything_QueryW(true);
  if (!ok) {
    const err = native.Everything.Everything_GetLastError();
    console.warn(`Everything_QueryW 返回失败, GetLastError = ${err}`);
    if (err === 2) {
      return [{
        id: "everything_not_running",
        title: "未检测到 Everything 正在运行",
        subtitle: "Everything 检索服务依赖客户端主程序提供支持，请先启动 Everything",
        icon: "error", // 使用内置醒目红色错误图标
        badge: "提示",
        payload: { action: "start_everything" },
      }];
    }
    return [];
  }

  // 2. 获取总结果数并读取配置项 max_results
  const total = native.Everything.Everything_GetNumResults();
  if (total === 0) {
    const err = native.Everything.Everything_GetLastError();
    if (err === 2) {
      console.warn("结果数为 0 且 GetLastError = 2 (IPC 错误，主程序未运行)");
      return [{
        id: "everything_not_running",
        title: "未检测到 Everything 正在运行",
        subtitle: "Everything 检索服务依赖客户端主程序提供支持，请先启动 Everything",
        icon: "error", // 使用内置醒目红色错误图标
        badge: "提示",
        payload: { action: "start_everything" },
      }];
    }
    return [];
  }

  // 硬上限用于防止误配置导致一次性构造超大结果数组。
  const count = Math.min(total, hardCap);
  const items = [];

  // 复用同一块缓冲区：避免在循环里反复分配（GC 不及时会显著抬高堆占用）
  const pathCapacity = 512;
  const pathBuffer = launcher.memory.alloc(pathCapacity * 2);

  for (let i = 0; i < count; i++) {
    // 原生函数把完整路径写入缓冲区，返回写入的字符数
    const written = native.Everything.Everything_GetResultFullPathNameW(
      i,
      pathBuffer,
      pathCapacity
    );
    const fullPath = launcher.memory.read_utf16(pathBuffer, written);
    const isFolder = native.Everything.Everything_IsFolderResult(i);
    const fileName = fullPath.split("\\").pop();

    items.push({
      id: fullPath,
      title: fileName || fullPath,
      subtitle: fullPath,
      icon: isFolder ? folderIconRef : fileIconRef,
      badge: isFolder ? "文件夹" : "文件",
      payload: {
        path: fullPath,
        is_folder: isFolder,
      },
    });
  }

  console.info(
    `搜索 '${input.trim()}' 命中 ${total} 条结果，单次返回上限 ${maxResults}，当前返回 ${items.length} 条`
  );

  return items;
}

/**
 * 用户在候选列表中选中并确认某项条目时触发
 * @param {Object} item 被选中的条目对象 { id, payload }
 */
export function on_select(item) {
  if (!item) return;

  if (item.id === "everything_not_running" || (item.payload && item.payload.action === "start_everything")) {
    console.info("用户触发了未运行提示，尝试拉起 Everything 客户端程序...");
    launcher.shell.open("everything.exe");
    return;
  }

  if (item.payload && item.payload.path) {
    launcher.shell.open(item.payload.path);
  } else if (typeof item.payload === "string" && item.payload) {
    launcher.shell.open(item.payload);
  }
}

/**
 * 右键菜单：为文件/文件夹提供常用操作
 *
 * 菜单项只需声明 id 与 title；也可以直接写 `action: () => {...}`，
 * 宿主会把闭包登记在插件内并按 id 回调，选择时再执行。
 * @param {Object} item 被右键的条目对象 { id, payload }
 */
export function on_rclick(item) {
  if (!item || !item.payload || !item.payload.path) {
    return [];
  }

  const target = item.payload.path;
  const isFolder = !!item.payload.is_folder;
  const menu = [];

  if (isFolder) {
    menu.push({
      id: "open",
      title: "在资源管理器中打开",
      action: () => launcher.shell.open(target),
    });
  } else {
    menu.push({
      id: "open",
      title: "打开文件",
      action: () => launcher.shell.open(target),
    });
    menu.push({
      id: "open_with",
      title: "用默认程序选择器打开",
      action: () => launcher.shell.exec("rundll32.exe", {
        args: ["shell32.dll,OpenAs_RunDLL", target],
        show_window: false,
      }),
    });
  }

  menu.push({
    id: "copy_path",
    title: "复制完整路径",
    action: () => launcher.clipboard.write_text(target),
  });

  menu.push({
    id: "reveal",
    title: "打开所在目录",
    action: () => {
      const normalized = target.replace(/\\/g, "/");
      const index = normalized.lastIndexOf("/");
      const dir = index > 0 ? normalized.slice(0, index) : normalized;
      launcher.shell.open(dir);
    },
  });

  return menu;
}
