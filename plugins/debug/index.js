export const metadata = {
  name: "调试工具",
  prefix: "dbg:",
  default_config: {
    // 输出目录：dump 文件与统计 JSONL 都写在这里。
    // 留空时写到插件自身目录；相对路径相对于插件目录，绝对路径原样使用。
    output: "",
  },
};

const ACTIONS = [
  {
    id: "mem",
    title: "内存概览",
    subtitle: "私有工作集 / 工作集 / 峰值 / 页面文件",
    icon: "info",
    badge: "内存",
    payload: { action: "mem" },
  },
  {
    id: "handles",
    title: "句柄占用",
    subtitle: "内核句柄 / GDI 对象 / USER 对象",
    icon: "info",
    badge: "句柄",
    payload: { action: "handles" },
  },
  {
    id: "threads",
    title: "线程统计",
    subtitle: "线程总数与线程 ID 列表",
    icon: "terminal",
    badge: "线程",
    payload: { action: "threads" },
  },
  {
    id: "runtime",
    title: "QuickJS 运行时",
    subtitle: "插件引擎堆内存 / 对象 / 字符串 / 函数数量",
    icon: "terminal",
    badge: "引擎",
    payload: { action: "runtime" },
  },
  {
    id: "snapshot",
    title: "完整快照",
    subtitle: "一次性采集全部指标",
    icon: "file",
    badge: "汇总",
    payload: { action: "snapshot" },
  },
  {
    id: "dump",
    title: "导出内存转储 (minidump)",
    subtitle: "写入 .dmp 文件，含完整内存与句柄表，用于事后分析",
    icon: "warn",
    badge: "转储",
    payload: { action: "dump" },
  },
  {
    id: "export",
    title: "追加统计快照 (JSONL)",
    subtitle: "把当前指标追加到 stats.jsonl，便于观察长期趋势",
    icon: "file",
    badge: "记录",
    payload: { action: "export" },
  },
  {
    id: "output",
    title: "查看 / 设置输出目录",
    subtitle: "用法: dbg: output D:/tmp/one-launcher-debug",
    icon: "settings",
    badge: "输出",
    payload: { action: "output-hint" },
  },
];

function fmtBytes(bytes) {
  if (typeof bytes !== "number" || !isFinite(bytes)) return "-";
  const mb = bytes / 1024 / 1024;
  if (mb >= 1024) return (mb / 1024).toFixed(2) + " GB";
  return mb.toFixed(1) + " MB";
}

function num(value) {
  return typeof value === "number" ? String(value) : "-";
}

/** 复制型结果：回车把 JSON 写入剪贴板 */
function copyResult(id, title, subtitle, badge, data) {
  return {
    id,
    title,
    subtitle,
    icon: "info",
    badge,
    payload: { action: "copy", json: JSON.stringify(data, null, 2) },
  };
}

function buildMem() {
  const m = launcher.debug.memory();
  if (m.error) return copyResult("mem", "内存采样失败", m.error, "内存", m);
  return copyResult(
    "mem",
    `内存：私有 ${fmtBytes(m.private_bytes)} · 工作集 ${fmtBytes(m.working_set_bytes)}`,
    `峰值 ${fmtBytes(m.peak_working_set_bytes)} · 页面文件 ${fmtBytes(m.pagefile_bytes)} · 页错误 ${num(m.page_faults)}`,
    "内存",
    m
  );
}

function buildHandles() {
  const h = launcher.debug.handles();
  return copyResult(
    "handles",
    `句柄：内核 ${num(h.kernel)} · GDI ${num(h.gdi)} · USER ${num(h.user)}`,
    "GDI 持续增长通常意味着图标/画刷未释放",
    "句柄",
    h
  );
}

function buildThreads() {
  const t = launcher.debug.threads();
  const ids = Array.isArray(t.ids) ? t.ids : [];
  const preview = ids.slice(0, 8).join(", ") + (ids.length > 8 ? ", ..." : "");
  return copyResult(
    "threads",
    `线程：${num(t.count)} 个`,
    ids.length ? `ID: ${preview}` : "未取到线程列表",
    "线程",
    t
  );
}

function buildRuntime() {
  const r = launcher.debug.runtime();
  return copyResult(
    "runtime",
    `QuickJS：堆 ${fmtBytes(r.malloc_size)} · 对象 ${num(r.obj_count)} · 字符串 ${num(r.str_count)}`,
    `属性 ${num(r.prop_count)} · 函数 ${num(r.js_func_count)} · 数组 ${num(r.array_count)} · malloc ${num(r.malloc_count)} 次`,
    "引擎",
    r
  );
}

function buildSnapshot() {
  const s = launcher.debug.snapshot();
  const m = s.memory || {};
  const h = s.handles || {};
  const t = s.threads || {};
  const r = s.runtime || {};
  return copyResult(
    "snapshot",
    `快照：私有 ${fmtBytes(m.private_bytes)} · 线程 ${num(t.count)} · 句柄 ${num(h.kernel)}`,
    `QuickJS 堆 ${fmtBytes(r.malloc_size)} · GDI ${num(h.gdi)} · USER ${num(h.user)}`,
    "汇总",
    s
  );
}

export function on_setup() {
  const cfg = self.get_config() || {};
  const output = cfg.output ? String(cfg.output).trim() : "";
  if (output) {
    try {
      const resolved = launcher.debug.set_output(output);
      console.info(`调试输出目录已设置为 ${resolved}`);
    } catch (err) {
      console.warn("设置调试输出目录失败: " + err);
    }
  }
}

export function on_query(input) {
  const q = (input || "").trim();
  const lower = q.toLowerCase();

  // 空输入：列出所有可用操作
  if (!lower) {
    return ACTIONS;
  }

  // 设置输出目录：dbg: output <path>
  if (lower === "output" || lower.startsWith("output ")) {
    const path = q.slice("output".length).trim();
    if (!path) {
      const current = launcher.debug.get_output();
      return [
        {
          id: "output-show",
          title: current ? `当前输出目录: ${current}` : "尚未设置输出目录（默认写入插件目录）",
          subtitle: "用法: dbg: output D:/tmp/one-launcher-debug",
          icon: "settings",
          badge: "输出",
          payload: { action: "output-hint" },
        },
      ];
    }
    return [
      {
        id: "output-set",
        title: `设置输出目录: ${path}`,
        subtitle: "回车后生效；dump 与 stats.jsonl 都会写入该目录",
        icon: "settings",
        badge: "输出",
        payload: { action: "output-set", path },
      },
    ];
  }

  if (lower === "mem" || lower === "memory") return [buildMem()];
  if (lower === "handles" || lower === "handle") return [buildHandles()];
  if (lower === "threads" || lower === "thread") return [buildThreads()];
  if (lower === "runtime" || lower === "js") return [buildRuntime()];
  if (lower === "snapshot" || lower === "all") return [buildSnapshot()];

  if (lower === "dump" || lower === "minidump") {
    const current = launcher.debug.get_output();
    return [
      {
        id: "dump",
        title: "导出内存转储 (minidump)",
        subtitle: `写入 ${current || "插件目录"}，含完整内存与句柄表；文件可能较大，仅本地分析使用`,
        icon: "warn",
        badge: "转储",
        payload: { action: "dump" },
      },
    ];
  }

  if (lower === "export") {
    const current = launcher.debug.get_output();
    return [
      {
        id: "export",
        title: "追加统计快照 (JSONL)",
        subtitle: `写入 ${current || "插件目录"}/stats.jsonl，每次回车追加一行`,
        icon: "file",
        badge: "记录",
        payload: { action: "export" },
      },
    ];
  }

  // 未识别的子命令：按前缀过滤操作列表
  return ACTIONS.filter(
    (item) =>
      item.id.toLowerCase().startsWith(lower) ||
      item.title.toLowerCase().includes(lower)
  );
}

export function on_select(item) {
  const payload = (item && item.payload) || {};

  switch (payload.action) {
    case "mem":
      launcher.clipboard.write_text(
        JSON.stringify(launcher.debug.memory(), null, 2)
      );
      console.info("内存指标已复制到剪贴板");
      break;

    case "handles":
      launcher.clipboard.write_text(
        JSON.stringify(launcher.debug.handles(), null, 2)
      );
      break;

    case "threads":
      launcher.clipboard.write_text(
        JSON.stringify(launcher.debug.threads(), null, 2)
      );
      break;

    case "runtime":
      launcher.clipboard.write_text(
        JSON.stringify(launcher.debug.runtime(), null, 2)
      );
      break;

    case "snapshot":
      launcher.clipboard.write_text(
        JSON.stringify(launcher.debug.snapshot(), null, 2)
      );
      break;

    case "copy":
      launcher.clipboard.write_text(payload.json || "");
      console.info("指标 JSON 已复制到剪贴板");
      break;

    case "dump": {
      console.info("开始导出内存转储...");
      const res = launcher.debug.dump();
      if (res && res.ok) {
        console.info(`内存转储已写入: ${res.path}`);
        launcher.message_box(
          `已导出内存转储：\n${res.path}\n\n大小: ${fmtBytes(res.bytes)}\n\n可用 WinDbg / Visual Studio 打开分析，注意文件包含进程内的敏感数据。`,
          "内存转储完成",
          "info"
        );
      } else {
        launcher.message_box(
          `导出内存转储失败：${(res && res.error) || "未知错误"}`,
          "内存转储失败",
          "error"
        );
      }
      break;
    }

    case "export": {
      const res = launcher.debug.export("manual");
      if (res && res.ok) {
        console.info(`统计快照已追加: ${res.path}`);
      } else {
        launcher.message_box(
          `写入统计快照失败：${(res && res.error) || "未知错误"}`,
          "统计导出失败",
          "error"
        );
      }
      break;
    }

    case "output-set": {
      try {
        const resolved = launcher.debug.set_output(payload.path);
        console.info(`调试输出目录已设置: ${resolved}`);
        launcher.message_box(
          `输出目录已设置为：\n${resolved}`,
          "调试输出",
          "info"
        );
      } catch (err) {
        launcher.message_box(`设置输出目录失败：${err}`, "调试输出", "error");
      }
      break;
    }

    case "output-hint":
      console.info("用法: dbg: output <目录>，例如 dbg: output D:/tmp/one-launcher-debug");
      break;

    default:
      console.warn("未知调试动作: " + payload.action);
  }
}
