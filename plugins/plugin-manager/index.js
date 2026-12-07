export const metadata = {
  name: "插件管理器",
  prefix: "pm:",
  default_config: {}
};

/**
 * 提取文件名的 basename
 */
function getBasename(pathStr) {
  const norm = (pathStr || "").replace(/\\/g, "/").replace(/[?#].*$/, "");
  const idx = norm.lastIndexOf("/");
  return idx !== -1 ? norm.substring(idx + 1) : norm;
}

/**
 * 将相对路径解析为基于远程基准地址的完整 URL
 */
function resolveUrl(baseUrl, relPath) {
  const trimmed = (relPath || "").trim().replace(/^\.?\//, "");
  if (trimmed.startsWith("http://") || trimmed.startsWith("https://")) {
    return trimmed;
  }
  const base = (baseUrl || "").endsWith("/") ? baseUrl : baseUrl + "/";
  return base + trimmed;
}

/**
 * 获取插件存放的基础目录
 */
function getPluginsBaseDir() {
  if (typeof launcher !== "undefined" && launcher.app && launcher.app.config_path) {
    const p = launcher.app.config_path.replace(/\\/g, "/");
    const idx = p.lastIndexOf("/");
    if (idx !== -1) {
      const candidate = p.substring(0, idx) + "/plugins";
      if (launcher.fs.exists(candidate)) {
        return candidate;
      }
    }
  }
  if (typeof launcher !== "undefined" && launcher.fs && launcher.fs.exists("plugins")) {
    return "plugins";
  }
  if (typeof launcher !== "undefined" && launcher.app && launcher.app.config_path) {
    const p = launcher.app.config_path.replace(/\\/g, "/");
    const idx = p.lastIndexOf("/");
    if (idx !== -1) {
      return p.substring(0, idx) + "/plugins";
    }
  }
  return "plugins";
}

/**
 * 获取全部插件列表（合并本地 plugins/<id>/index.js 目录与 config.toml 中的 [plugins.<id>] 配置）
 */
function getAllPlugins() {
  const map = new Map();
  const baseDir = getPluginsBaseDir();
  const configPath = typeof launcher !== "undefined" && launcher.app && launcher.app.config_path;

  // 1. 扫描本地 plugins 目录下的所有文件夹 plugins/<id>/index.js
  if (typeof launcher !== "undefined" && launcher.fs && launcher.fs.exists(baseDir)) {
    const dirEntries = launcher.fs.list(baseDir) || [];
    for (const entry of dirEntries) {
      if (entry.is_dir && !entry.name.startsWith(".")) {
        const id = entry.name;
        const normEntryPath = entry.path.replace(/\\/g, "/");
        const indexFile = normEntryPath + "/index.js";
        if (launcher.fs.exists(indexFile)) {
          let name = id;
          let prefix = "";
          const code = launcher.fs.read_text(indexFile) || "";
          const nm = code.match(/name:\s*['"](.*?)['"]/);
          const pr = code.match(/prefix:\s*['"](.*?)['"]/);
          if (nm) name = nm[1];
          if (pr) prefix = pr[1];

          map.set(id, {
            id,
            name,
            prefix,
            path: normEntryPath,
            enabled: false, // 仅在本地磁盘存在但未在配置中注册的插件，默认未启用
            inConfig: false,
            diskExists: true
          });
        }
      }
    }
  }

  // 2. 扫描 config.toml 中非注释的 [plugins.<id>] 配置段并完成合并
  if (configPath && launcher.fs && launcher.fs.exists(configPath)) {
    const tomlContent = launcher.fs.read_text(configPath) || "";
    const lines = tomlContent.split("\n");
    let currentId = null;
    let currentSectionLines = [];

    const processCurrentSection = () => {
      if (!currentId) return;
      const text = currentSectionLines.join("\n");
      const nameM = text.match(/^\s*name\s*=\s*['"](.*?)['"]/m);
      const prefixM = text.match(/^\s*prefix\s*=\s*['"](.*?)['"]/m);
      const pathM = text.match(/^\s*path\s*=\s*['"](.*?)['"]/m);
      const enabledM = text.match(/^\s*enabled\s*=\s*(true|false)/m);

      const isEnabled = enabledM ? (enabledM[1] === "true") : true;
      const relPath = pathM ? pathM[1] : ("plugins/" + currentId);

      const candidateIndex1 = relPath.replace(/\\/g, "/") + "/index.js";
      const candidateIndex2 = baseDir + "/" + currentId + "/index.js";
      const diskExists = launcher.fs.exists(candidateIndex1) || launcher.fs.exists(candidateIndex2) || launcher.fs.exists(relPath);

      if (map.has(currentId)) {
        // 插件已在磁盘扫描中发现，用配置文件中的精准启用状态与配置段属性进行覆盖合并
        const existing = map.get(currentId);
        existing.enabled = isEnabled;
        existing.inConfig = true;
        if (nameM) existing.name = nameM[1];
        if (prefixM) existing.prefix = prefixM[1];
        if (pathM) existing.path = relPath;
      } else {
        // 仅在配置中声明但本地标准目录未匹配到
        let name = nameM ? nameM[1] : currentId;
        let prefix = prefixM ? prefixM[1] : "";

        if ((!nameM || !prefixM) && diskExists) {
          const indexFile = launcher.fs.exists(candidateIndex1) ? candidateIndex1 : candidateIndex2;
          if (launcher.fs.exists(indexFile)) {
            const code = launcher.fs.read_text(indexFile) || "";
            const nm = code.match(/name:\s*['"](.*?)['"]/);
            const pr = code.match(/prefix:\s*['"](.*?)['"]/);
            if (!nameM && nm) name = nm[1];
            if (!prefixM && pr) prefix = pr[1];
          }
        }

        map.set(currentId, {
          id: currentId,
          name,
          prefix,
          path: relPath,
          enabled: isEnabled,
          inConfig: true,
          diskExists
        });
      }
    };

    for (let i = 0; i < lines.length; i++) {
      const line = lines[i];
      const trimmed = line.trim();
      if (trimmed.startsWith("#")) continue;

      const headerMatch = trimmed.match(/^\[plugins\.([a-zA-Z0-9_\-]+)\]$/);
      if (headerMatch) {
        processCurrentSection();
        currentId = headerMatch[1];
        currentSectionLines = [];
      } else if (trimmed.startsWith("[") && trimmed.endsWith("]")) {
        processCurrentSection();
        currentId = null;
        currentSectionLines = [];
      } else if (currentId) {
        currentSectionLines.push(line);
      }
    }
    processCurrentSection();
  }

  return Array.from(map.values());
}

function getInstalledPlugins() {
  return getAllPlugins();
}

/**
 * 通用插件 URL 解析器 (URL Resolver)
 * 自动识别并映射主流代码托管源（GitHub, Gitee, GitLab）至 Raw 内容直链，
 * 并支持任意通用的 HTTP/HTTPS 直链。
 */
export function resolvePluginUrl(raw) {
  let cleaned = (raw || "").trim();
  if (!cleaned) return null;

  // 1. 直连 raw.githubusercontent.com
  const rawGhPrefix = /^https?:\/\/raw\.githubusercontent\.com\//i;
  if (rawGhPrefix.test(cleaned) || cleaned.toLowerCase().startsWith("raw.githubusercontent.com/")) {
    const withoutPrefix = cleaned.replace(/^https?:\/\//i, "").substring("raw.githubusercontent.com/".length);
    const parts = withoutPrefix.split("/").filter(Boolean);
    if (parts.length < 3) return null;
    const owner = parts[0];
    const repo = parts[1];
    const branch = parts[2];
    const pathParts = parts.slice(3);
    if (pathParts.length === 0 || !pathParts[pathParts.length - 1].endsWith(".js")) {
      pathParts.push("index.js");
    }
    const fullPath = pathParts.join("/");
    const idx = fullPath.lastIndexOf("/");
    const baseDir = idx !== -1 ? fullPath.substring(0, idx) : "";
    const pluginId = baseDir ? baseDir.split("/").pop() : repo;

    return {
      source: "github",
      owner,
      repo,
      branch,
      fullPath,
      pluginId: pluginId.toLowerCase().replace(/[^a-z0-9_\-]/g, "_"),
      rawUrl: `https://raw.githubusercontent.com/${owner}/${repo}/${branch}/${fullPath}`,
      baseUrl: `https://raw.githubusercontent.com/${owner}/${repo}/${branch}/${baseDir ? baseDir + "/" : ""}`
    };
  }

  // 2. 标准 github.com 格式 (例如 github.com/owner/repo/index.js 或 github.com/owner/repo/blob/main/calc/index.js)
  const ghPrefix = /^https?:\/\/github\.com\//i;
  if (ghPrefix.test(cleaned) || cleaned.toLowerCase().startsWith("github.com/")) {
    const withoutPrefix = cleaned.replace(/^https?:\/\//i, "").substring("github.com/".length);
    const parts = withoutPrefix.split("/").filter(Boolean);
    if (parts.length < 2) return null;

    const owner = parts[0];
    const repo = parts[1].replace(/\.git$/i, "");
    let branch = "main";
    let pathParts = parts.slice(2);

    if (pathParts.length >= 2 && (pathParts[0] === "blob" || pathParts[0] === "raw")) {
      branch = pathParts[1];
      pathParts = pathParts.slice(2);
    }

    if (pathParts.length === 0 || !pathParts[pathParts.length - 1].endsWith(".js")) {
      pathParts.push("index.js");
    }

    const fullPath = pathParts.join("/");
    const idx = fullPath.lastIndexOf("/");
    const baseDir = idx !== -1 ? fullPath.substring(0, idx) : "";
    const pluginId = baseDir ? baseDir.split("/").pop() : repo;

    return {
      source: "github",
      owner,
      repo,
      branch,
      fullPath,
      pluginId: pluginId.toLowerCase().replace(/[^a-z0-9_\-]/g, "_"),
      rawUrl: `https://raw.githubusercontent.com/${owner}/${repo}/${branch}/${fullPath}`,
      baseUrl: `https://raw.githubusercontent.com/${owner}/${repo}/${branch}/${baseDir ? baseDir + "/" : ""}`
    };
  }

  // 3. Gitee 格式
  const giteePrefix = /^https?:\/\/gitee\.com\//i;
  if (giteePrefix.test(cleaned) || cleaned.toLowerCase().startsWith("gitee.com/")) {
    const withoutPrefix = cleaned.replace(/^https?:\/\//i, "").substring("gitee.com/".length);
    const parts = withoutPrefix.split("/").filter(Boolean);
    if (parts.length >= 2) {
      const owner = parts[0];
      const repo = parts[1].replace(/\.git$/i, "");
      let branch = "master";
      let pathParts = parts.slice(2);
      if (pathParts.length >= 2 && (pathParts[0] === "raw" || pathParts[0] === "blob")) {
        branch = pathParts[1];
        pathParts = pathParts.slice(2);
      }
      if (pathParts.length === 0 || !pathParts[pathParts.length - 1].endsWith(".js")) {
        pathParts.push("index.js");
      }
      const fullPath = pathParts.join("/");
      const idx = fullPath.lastIndexOf("/");
      const baseDir = idx !== -1 ? fullPath.substring(0, idx) : "";
      const pluginId = baseDir ? baseDir.split("/").pop() : repo;

      return {
        source: "gitee",
        owner,
        repo,
        branch,
        fullPath,
        pluginId: pluginId.toLowerCase().replace(/[^a-z0-9_\-]/g, "_"),
        rawUrl: `https://gitee.com/${owner}/${repo}/raw/${branch}/${fullPath}`,
        baseUrl: `https://gitee.com/${owner}/${repo}/raw/${branch}/${baseDir ? baseDir + "/" : ""}`
      };
    }
  }

  // 4. GitLab 格式
  const gitlabPrefix = /^https?:\/\/gitlab\.com\//i;
  if (gitlabPrefix.test(cleaned) || cleaned.toLowerCase().startsWith("gitlab.com/")) {
    const withoutPrefix = cleaned.replace(/^https?:\/\//i, "").substring("gitlab.com/".length);
    const parts = withoutPrefix.split("/").filter(Boolean);
    if (parts.length >= 2) {
      const owner = parts[0];
      const repo = parts[1].replace(/\.git$/i, "");
      let branch = "main";
      let pathParts = parts.slice(2);
      if (pathParts[0] === "-") pathParts.shift();
      if (pathParts.length >= 2 && pathParts[0] === "raw") {
        branch = pathParts[1];
        pathParts = pathParts.slice(2);
      }
      if (pathParts.length === 0 || !pathParts[pathParts.length - 1].endsWith(".js")) {
        pathParts.push("index.js");
      }
      const fullPath = pathParts.join("/");
      const idx = fullPath.lastIndexOf("/");
      const baseDir = idx !== -1 ? fullPath.substring(0, idx) : "";
      const pluginId = baseDir ? baseDir.split("/").pop() : repo;

      return {
        source: "gitlab",
        owner,
        repo,
        branch,
        fullPath,
        pluginId: pluginId.toLowerCase().replace(/[^a-z0-9_\-]/g, "_"),
        rawUrl: `https://gitlab.com/${owner}/${repo}/-/raw/${branch}/${fullPath}`,
        baseUrl: `https://gitlab.com/${owner}/${repo}/-/raw/${branch}/${baseDir ? baseDir + "/" : ""}`
      };
    }
  }

  // 5. 通用 HTTP / HTTPS 直接下载链接
  if (cleaned.startsWith("http://") || cleaned.startsWith("https://")) {
    const lastSlash = cleaned.lastIndexOf("/");
    const baseUrl = lastSlash !== -1 ? cleaned.substring(0, lastSlash + 1) : cleaned;
    const pathWithoutSlash = cleaned.substring(0, lastSlash);
    const subIdx = pathWithoutSlash.lastIndexOf("/");
    const candidateName = subIdx !== -1 ? pathWithoutSlash.substring(subIdx + 1) : "plugin";
    const pluginId = candidateName.toLowerCase().replace(/[^a-z0-9_\-]/g, "_") || "plugin";

    return {
      source: "direct",
      pluginId,
      rawUrl: cleaned,
      baseUrl
    };
  }

  return null;
}

export function parseGithubUrl(raw) {
  return resolvePluginUrl(raw);
}

/**
 * 下载远程 index.js（带 main / master 分支回退）
 */
function downloadIndexJs(parsed) {
  console.info(`正在请求下载: ${parsed.rawUrl}`);
  let res = launcher.http.get(parsed.rawUrl, { timeout_ms: 15000 });
  if (res.ok && res.body) {
    return { code: res.body, baseUrl: parsed.baseUrl };
  }

  if (parsed.source === "github" && parsed.branch === "main" && parsed.fullPath) {
    const masterUrl = `https://raw.githubusercontent.com/${parsed.owner}/${parsed.repo}/master/${parsed.fullPath}`;
    console.info(`main 分支未命中，尝试 master 分支: ${masterUrl}`);
    res = launcher.http.get(masterUrl, { timeout_ms: 15000 });
    if (res.ok && res.body) {
      const idx = parsed.fullPath.lastIndexOf("/");
      const baseDir = idx !== -1 ? parsed.fullPath.substring(0, idx) : "";
      const masterBaseUrl = `https://raw.githubusercontent.com/${parsed.owner}/${parsed.repo}/master/${baseDir ? baseDir + "/" : ""}`;
      return { code: res.body, baseUrl: masterBaseUrl };
    }
  }

  return null;
}

/**
 * 从 metadata (dynamic_library / native / icon / assets) 及 setup 拦截中收集所有需要下载的依赖资源
 */
function collectResourcePaths(meta, interceptedResources) {
  const fileSet = new Set();

  if (meta) {
    // 1. dynamic_library 声明的原生动态库
    if (meta.dynamic_library && typeof meta.dynamic_library === "object") {
      for (const key in meta.dynamic_library) {
        const item = meta.dynamic_library[key];
        if (typeof item === "string") {
          fileSet.add(item);
        } else if (item && typeof item === "object") {
          if (item.path) fileSet.add(item.path);
          if (item.lib_path) fileSet.add(item.lib_path);
        }
      }
      if (meta.dynamic_library.lib_path) {
        fileSet.add(meta.dynamic_library.lib_path);
      }
    }

    // 2. native 声明的原生资源
    if (meta.native) {
      if (typeof meta.native === "string") {
        fileSet.add(meta.native);
      } else if (Array.isArray(meta.native)) {
        for (const p of meta.native) {
          if (typeof p === "string") fileSet.add(p);
          else if (p && p.path) fileSet.add(p.path);
        }
      } else if (typeof meta.native === "object") {
        for (const k in meta.native) {
          const item = meta.native[k];
          if (typeof item === "string") fileSet.add(item);
          else if (item && item.path) fileSet.add(item.path);
        }
      }
    }

    // 3. icon 图标资产
    if (typeof meta.icon === "string" && !isPresetIcon(meta.icon)) {
      fileSet.add(meta.icon);
    }

    // 4. assets / resources 静态资源清单
    const staticAssets = meta.assets || meta.resources || meta.files;
    if (Array.isArray(staticAssets)) {
      for (const a of staticAssets) {
        if (typeof a === "string") fileSet.add(a);
      }
    }
  }

  // 5. on_setup 中动态拦截的图标/资产请求
  if (Array.isArray(interceptedResources)) {
    for (const r of interceptedResources) {
      if (typeof r === "string" && !isPresetIcon(r)) {
        fileSet.add(r);
      }
    }
  }

  return Array.from(fileSet);
}

function isPresetIcon(name) {
  if (!name || typeof name !== "string") return false;
  const lower = name.toLowerCase().trim();
  const presets = [
    "folder", "dir", "file", "doc", "error", "success", "warn",
    "warning", "info", "calc", "terminal", "cmd", "settings",
    "gear", "notepad", "shield", "key"
  ];
  return presets.includes(lower);
}

/**
 * 扫描 TOML 文本中的表头行（跳过注释与字符串内容），返回 [{ name, line, array }]。
 *
 * 只识别行首（允许前导空白）的 `[table]` / `[[array]]`，因此注释里出现的
 * `# [plugins.xxx]` 示例不会被误判成真实配置段。
 */
function scanTomlHeaders(content) {
  const lines = content.split("\n");
  const headers = [];
  let multi = null; // 当前所处的多行字符串定界符

  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    let j = 0;
    let inBasic = false;
    let inLiteral = false;
    let escaped = false;
    let headerStart = -1;

    while (j < line.length) {
      const ch = line[j];

      if (multi) {
        if (ch === "\\" && multi === '"""') {
          j += 2;
          continue;
        }
        if (line.startsWith(multi, j)) {
          multi = null;
          j += 3;
          continue;
        }
        j += 1;
        continue;
      }

      if (inBasic) {
        if (escaped) {
          escaped = false;
        } else if (ch === "\\") {
          escaped = true;
        } else if (ch === '"') {
          inBasic = false;
        }
        j += 1;
        continue;
      }

      if (inLiteral) {
        if (ch === "'") inLiteral = false;
        j += 1;
        continue;
      }

      // 行内注释之后不再有表头
      if (ch === "#") break;

      if (ch === '"') {
        if (line.startsWith('"""', j)) {
          multi = '"""';
          j += 3;
          continue;
        }
        inBasic = true;
        j += 1;
        continue;
      }

      if (ch === "'") {
        if (line.startsWith("'''", j)) {
          multi = "'''";
          j += 3;
          continue;
        }
        inLiteral = true;
        j += 1;
        continue;
      }

      if (ch === "[") {
        headerStart = j;
        break;
      }

      if (ch === " " || ch === "\t") {
        j += 1;
        continue;
      }

      // 其它字符说明这是键值行
      break;
    }

    if (headerStart === -1) continue;

    const close = line.indexOf("]", headerStart);
    if (close === -1) continue;

    let name = line.slice(headerStart + 1, close).trim();
    const isArray = name.startsWith("[");
    if (isArray) name = name.slice(1).trim();
    if (!name) continue;

    headers.push({ name, line: i, array: isArray });
  }

  return headers;
}

/** 把值序列化为 TOML 基本字符串（JSON 转义与 TOML 兼容） */
function tomlString(value) {
  return JSON.stringify(String(value === undefined || value === null ? "" : value));
}

/** 返回指定表头的行区间 [start, end)，end 为下一个表头或文件末尾 */
function findSection(headers, name, totalLines) {
  for (let i = 0; i < headers.length; i++) {
    if (headers[i].name !== name) continue;
    const end = i + 1 < headers.length ? headers[i + 1].line : totalLines;
    return { start: headers[i].line, end };
  }
  return null;
}

/** 去掉行尾多余空行，避免重复追加时不断堆叠 */
function trimTrailingBlankLines(lines) {
  const result = lines.slice();
  while (result.length > 0 && result[result.length - 1].trim() === "") {
    result.pop();
  }
  return result;
}

/**
 * 在 config.toml 中写入或更新插件配置段。
 *
 * 采用「表头扫描 + 行区间替换」而非正则：正则会把注释示例里的
 * `# [plugins.xxx]` 当成真实配置段，导致配置被写进注释区域。
 */
function addPluginToConfig(id, name, prefix, relPath) {
  const configPath = launcher.app && launcher.app.config_path;
  if (!configPath || !launcher.fs.exists(configPath)) {
    console.error("无法定位配置文件: " + configPath);
    return;
  }

  const content = launcher.fs.read_text(configPath) || "";
  const lines = content.split("\n");
  const headers = scanTomlHeaders(content);
  const section = findSection(headers, `plugins.${id}`, lines.length);

  const block = [
    `[plugins.${id}]`,
    "enabled = true",
    `prefix = ${tomlString(prefix)}`,
    `name = ${tomlString(name)}`,
    `path = ${tomlString(relPath)}`,
  ];

  let next;
  if (section) {
    // 只替换主段，保留 [plugins.<id>.xxx] 子表以及段外内容
    next = [...lines.slice(0, section.start), ...block, ""];
    if (section.end < lines.length) {
      next.push(...lines.slice(section.end));
    }
  } else {
    // 追加到文件末尾，与既有内容保留一个空行
    next = trimTrailingBlankLines(lines);
    next.push("", ...block, "");
  }

  launcher.fs.write(configPath, next.join("\n"));
  console.info(`已更新配置文件中的 [plugins.${id}] 配置段`);
}

/**
 * 设置插件的启用/禁用状态 (enabled = true / false)
 */
function setPluginEnabled(id, enabled) {
  const configPath = launcher.app && launcher.app.config_path;
  if (!configPath || !launcher.fs.exists(configPath)) {
    console.error("无法定位配置文件: " + configPath);
    return false;
  }

  const content = launcher.fs.read_text(configPath) || "";
  const lines = content.split("\n");
  const headers = scanTomlHeaders(content);
  const section = findSection(headers, `plugins.${id}`, lines.length);

  let next;
  if (section) {
    const body = lines.slice(section.start + 1, section.end);
    let replaced = false;
    const newBody = body.map((line) => {
      const trimmed = line.trim();
      if (!replaced && !trimmed.startsWith("#") && /^enabled\s*=/.test(trimmed)) {
        replaced = true;
        return `enabled = ${enabled}`;
      }
      return line;
    });
    if (!replaced) newBody.unshift(`enabled = ${enabled}`);

    next = [
      ...lines.slice(0, section.start),
      lines[section.start],
      ...newBody,
      ...lines.slice(section.end),
    ];
  } else {
    next = trimTrailingBlankLines(lines);
    next.push("", `[plugins.${id}]`, `enabled = ${enabled}`, "");
  }

  launcher.fs.write(configPath, next.join("\n"));
  console.info(`已更新插件 [${id}] enabled = ${enabled}`);

  if (launcher.app && launcher.app.reload) {
    launcher.app.reload();
  }
  return true;
}

/**
 * 从 config.toml 中移除指定插件段（含所有 [plugins.<id>.*] 子表）
 */
function removePluginFromConfig(id) {
  const configPath = launcher.app && launcher.app.config_path;
  if (!configPath || !launcher.fs.exists(configPath)) {
    return;
  }

  const content = launcher.fs.read_text(configPath) || "";
  const lines = content.split("\n");
  const headers = scanTomlHeaders(content);
  const prefix = `plugins.${id}`;

  // 收集需要删除的行区间，相邻区间合并
  const ranges = [];
  for (let i = 0; i < headers.length; i++) {
    const name = headers[i].name;
    if (name !== prefix && !name.startsWith(prefix + ".")) continue;

    const start = headers[i].line;
    const end = i + 1 < headers.length ? headers[i + 1].line : lines.length;
    const last = ranges[ranges.length - 1];
    if (last && last[1] >= start) {
      last[1] = Math.max(last[1], end);
    } else {
      ranges.push([start, end]);
    }
  }

  if (ranges.length === 0) {
    console.warn(`配置文件中不存在 [plugins.${id}] 配置段`);
    return;
  }

  const kept = [];
  let cursor = 0;
  for (const [start, end] of ranges) {
    kept.push(...lines.slice(cursor, start));
    cursor = end;
  }
  kept.push(...lines.slice(cursor));

  const newContent = kept.join("\n").replace(/\n{3,}/g, "\n\n");
  launcher.fs.write(configPath, newContent);
  console.info(`已从配置文件中彻底移除 [plugins.${id}] 声明`);
}

/**
 * 安装单文件驱动插件
 */
function executeInstall(parsed) {
  const pluginsBase = getPluginsBaseDir();
  const targetDir = (pluginsBase + "/" + parsed.pluginId).replace(/\\/g, "/");

  console.info(`准备安装插件 [${parsed.pluginId}] 至: ${targetDir}`);
  const pb = (typeof launcher !== "undefined" && launcher.progress && typeof launcher.progress.create === "function")
    ? launcher.progress.create("安装插件", `正在下载 [${parsed.pluginId}] 脚本...`, 15)
    : null;

  launcher.fs.mkdir(targetDir);

  // 1. 下载 index.js
  const downloadRes = downloadIndexJs(parsed);
  if (!downloadRes || !downloadRes.code) {
    if (pb) pb.close();
    const errMsg = `下载插件脚本失败: ${parsed.rawUrl}`;
    console.error(errMsg);
    if (launcher.message_box) {
      launcher.message_box(errMsg, "安装失败", "error");
    }
    return false;
  }

  const { code: indexCode, baseUrl } = downloadRes;
  if (pb) pb.update(35, "正在评估模块并解析依赖...");

  // 2. 利用完全隔离的 QuickJS 虚拟机上下文安全评估 ES 模块
  let meta = null;
  const interceptedIcons = [];

  try {
    if (typeof launcher.create_context === "function") {
      const vm = launcher.create_context();

      // 在隔离虚拟机中严格只预设 launcher 与 self
      vm.eval(`
        globalThis.__captured_icons = [];
        globalThis.launcher = {
          cache_icon: function(p) {
            globalThis.__captured_icons.push(p);
            return p;
          }
        };
        globalThis.self = {
          get_config: function() { return {}; },
          cache_icon: function(p) {
            globalThis.__captured_icons.push(p);
            return p;
          }
        };
      `);

      // 评估目标 ES 模块
      const modRes = vm.eval_module(indexCode);
      meta = modRes.metadata || {};

      // 严格无参调用 on_setup()
      vm.eval(`
        if (typeof on_setup === "function") {
          try {
            on_setup();
          } catch (e) {
            // 忽略非致命设置警告
          }
        }
      `);

      const captured = vm.eval("globalThis.__captured_icons");
      if (Array.isArray(captured)) {
        for (const item of captured) interceptedIcons.push(item);
      }
    } else if (typeof launcher.eval_module === "function") {
      const modRes = launcher.eval_module(indexCode);
      meta = modRes.metadata || {};
    }
  } catch (err) {
    if (pb) pb.close();
    const errMsg = "解析插件脚本模块失败: " + err;
    console.error(errMsg);
    if (launcher.message_box) {
      launcher.message_box(errMsg, "语法解析错误", "error");
    }
    return false;
  }

  if (!meta) {
    meta = {};
  }

  const pluginName = meta.name || parsed.pluginId;
  const pluginPrefix = meta.prefix || (parsed.pluginId + ":");

  // 3. 收集并下载全部原生动态链接库 (native/dynamic_library) 与图标/资产
  const resourcesToDownload = collectResourcePaths(meta, interceptedIcons);
  console.info(`目标插件依赖资源列表: ${JSON.stringify(resourcesToDownload)}`);

  for (let i = 0; i < resourcesToDownload.length; i++) {
    const relPath = resourcesToDownload[i];
    const filename = getBasename(relPath);
    const fileUrl = resolveUrl(baseUrl, relPath);
    const stepPct = 40 + Math.floor(((i + 1) / resourcesToDownload.length) * 45);
    if (pb) pb.update(stepPct, `正在下载依赖 (${i + 1}/${resourcesToDownload.length}): ${filename}...`);
    console.info(`正在下载插件依赖资源 [${filename}]: ${fileUrl}`);

    const fileRes = launcher.http.get(fileUrl, { timeout_ms: 30000 });
    if (fileRes.ok && fileRes.buffer) {
      launcher.fs.write(targetDir + "/" + filename, fileRes.buffer);
      console.info(`资源已落盘: ${targetDir}/${filename}`);
    } else {
      console.warn(`下载资源 [${filename}] 失败: HTTP ${fileRes.status} ${fileRes.status_text}`);
    }
  }

  if (pb) pb.update(90, "正在写入入口脚本与配置注册...");

  // 4. 保存 index.js 脚本至插件目录
  launcher.fs.write(targetDir + "/index.js", indexCode);
  console.info(`插件入口脚本已写入: ${targetDir}/index.js`);

  // 5. 更新 config.toml
  addPluginToConfig(parsed.pluginId, pluginName, pluginPrefix, `plugins/${parsed.pluginId}`);

  // 6. 触发主程序热重载
  if (launcher.app && launcher.app.reload) {
    launcher.app.reload();
  }

  if (pb) {
    pb.update(100, "插件安装完成！");
    pb.close();
  }

  // 7. 弹窗提醒安装成功
  if (launcher.message_box) {
    launcher.message_box(
      `插件 [${pluginName}] (${parsed.pluginId})\n前缀: ${pluginPrefix}\n已成功安装并热重载生效！`,
      "插件安装成功",
      "info"
    );
  }

  console.info(`插件 [${pluginName}] (${parsed.pluginId}) 安装完成！`);
  return true;
}

/**
 * 卸载插件
 */
function executeUninstall(pluginId, pluginPath) {
  console.info(`准备卸载插件: [${pluginId}] 路径: ${pluginPath}`);
  const pb = (typeof launcher !== "undefined" && launcher.progress && typeof launcher.progress.create === "function")
    ? launcher.progress.create("卸载插件", `正在清理配置段 [plugins.${pluginId}]...`, 25)
    : null;

  // 1. 从 config.toml 中彻底逐行移除配置
  removePluginFromConfig(pluginId);
  if (pb) pb.update(60, "正在移除本地插件文件...");

  // 2. 删除磁盘对应文件夹
  const pluginsBase = getPluginsBaseDir();
  const candidate1 = (pluginsBase + "/" + pluginId).replace(/\\/g, "/");
  const candidate2 = pluginPath ? pluginPath.replace(/\\/g, "/") : "";

  if (launcher.fs.exists(candidate1)) {
    launcher.fs.remove(candidate1);
  }
  if (candidate2 && candidate2 !== candidate1 && launcher.fs.exists(candidate2)) {
    launcher.fs.remove(candidate2);
  }

  if (pb) pb.update(90, "正在重载主程序...");

  // 3. 触发配置热重载
  if (launcher.app && launcher.app.reload) {
    launcher.app.reload();
  }

  if (pb) {
    pb.update(100, "卸载完成！");
    pb.close();
  }

  // 4. 弹窗提醒卸载成功
  if (launcher.message_box) {
    launcher.message_box(`插件 [${pluginId}] 已成功彻底卸载！`, "插件管理", "info");
  }

  console.info(`插件 [${pluginId}] 已成功卸载！`);
  return true;
}

/**
 * 查询输入处理 (响应 pm: install, pm: enable, pm: disable, pm: uninstall)
 */
export function on_query(input) {
  const raw = (input || "").trim();
  const lower = raw.toLowerCase();

  // 1. 空输入：展示顶层四大管理操作
  if (!raw) {
    return [
      {
        id: "guide-install",
        title: "安装插件 (Install Plugin)",
        subtitle: "输入: install <github/gitee/直链> 下载并安装新插件",
        icon: "info",
        badge: "管理",
        payload: { action: "guide" }
      },
      {
        id: "guide-enable",
        title: "启用插件 (Enable Plugin)",
        subtitle: "输入: enable 浏览当前已禁用的插件并一键启用",
        icon: "success",
        badge: "管理",
        payload: { action: "guide" }
      },
      {
        id: "guide-disable",
        title: "禁用插件 (Disable Plugin)",
        subtitle: "输入: disable 浏览当前已启用的插件并一键禁用",
        icon: "warn",
        badge: "管理",
        payload: { action: "guide" }
      },
      {
        id: "guide-uninstall",
        title: "卸载插件 (Uninstall Plugin)",
        subtitle: "输入: uninstall 浏览已安装列表或指定插件名回车彻底卸载",
        icon: "error",
        badge: "管理",
        payload: { action: "guide" }
      }
    ];
  }

  // 2. 启用插件 (enable / en)
  if (lower.startsWith("enable") || lower.startsWith("en")) {
    const afterEnable = lower.startsWith("enable")
      ? raw.substring(6).trim()
      : raw.substring(2).trim();

    const plugins = getInstalledPlugins();
    // 仅列出当前 enabled === false 的插件（排除插件管理器自身）
    const disabledPlugins = plugins.filter(p => !p.enabled && p.id !== "plugin-manager");
    const query = afterEnable.toLowerCase();

    const filtered = query
      ? disabledPlugins.filter(p => p.id.toLowerCase().includes(query) || p.name.toLowerCase().includes(query))
      : disabledPlugins;

    if (filtered.length === 0) {
      return [
        {
          id: "no-disabled-plugins",
          title: "当前没有已禁用的插件",
          subtitle: query ? `未找到匹配 "${query}" 的已禁用插件` : "所有已安装插件均处于启用状态",
          icon: "info",
          badge: "提示",
          payload: { action: "none" }
        }
      ];
    }

    return filtered.map(p => ({
      id: `enable-${p.id}`,
      title: `启用插件: ${p.name} (${p.id})`,
      subtitle: `前缀: ${p.prefix || "无"} | 路径: ${p.path} (回车启用并热重载)`,
      icon: "success",
      badge: "启用",
      payload: { action: "enable", pluginId: p.id, pluginName: p.name }
    }));
  }

  // 3. 禁用插件 (disable / dis)
  if (lower.startsWith("disable") || lower.startsWith("dis")) {
    const afterDisable = lower.startsWith("disable")
      ? raw.substring(7).trim()
      : raw.substring(3).trim();

    const plugins = getInstalledPlugins();
    // 仅列出当前 enabled === true 的插件（排除插件管理器自身）
    const enabledPlugins = plugins.filter(p => p.enabled && p.id !== "plugin-manager");
    const query = afterDisable.toLowerCase();

    const filtered = query
      ? enabledPlugins.filter(p => p.id.toLowerCase().includes(query) || p.name.toLowerCase().includes(query))
      : enabledPlugins;

    if (filtered.length === 0) {
      return [
        {
          id: "no-enabled-plugins",
          title: "当前没有可禁用的插件",
          subtitle: query ? `未找到匹配 "${query}" 的活跃插件` : "当前没有其他处于启用状态的插件",
          icon: "info",
          badge: "提示",
          payload: { action: "none" }
        }
      ];
    }

    return filtered.map(p => ({
      id: `disable-${p.id}`,
      title: `禁用插件: ${p.name} (${p.id})`,
      subtitle: `前缀: ${p.prefix || "无"} | 路径: ${p.path} (回车禁用并热重载)`,
      icon: "warn",
      badge: "禁用",
      payload: { action: "disable", pluginId: p.id, pluginName: p.name }
    }));
  }

  // 4. 卸载插件 (uninstall / un)
  if (lower.startsWith("uninstall") || lower.startsWith("un")) {
    const afterUninstall = lower.startsWith("uninstall")
      ? raw.substring(9).trim()
      : raw.substring(2).trim();

    const plugins = getInstalledPlugins();
    // 排除插件管理器自身
    const candidatePlugins = plugins.filter(p => p.id !== "plugin-manager");
    const query = afterUninstall.toLowerCase();

    const filtered = query
      ? candidatePlugins.filter(p => p.id.toLowerCase().includes(query) || p.name.toLowerCase().includes(query))
      : candidatePlugins;

    if (filtered.length === 0) {
      return [
        {
          id: "no-plugins-found",
          title: "未找到匹配的可卸载插件",
          subtitle: query ? `没有匹配 "${query}" 的插件` : "当前没有已安装或声明的第三方插件",
          icon: "warn",
          badge: "提示",
          payload: { action: "none" }
        }
      ];
    }

    return filtered.map(p => ({
      id: `uninstall-${p.id}`,
      title: `卸载插件: ${p.name} (${p.id})`,
      subtitle: `状态: ${p.enabled ? "已启用" : "已禁用"} | 路径: ${p.path} (回车彻底卸载)`,
      icon: "error",
      badge: "卸载",
      payload: { action: "uninstall", pluginId: p.id, pluginPath: p.path, pluginName: p.name }
    }));
  }

  // 5. 安装指令 (install / in)
  if (lower.startsWith("install") || lower.startsWith("in")) {
    const target = lower.startsWith("install")
      ? raw.substring(7).trim()
      : raw.substring(2).trim();

    if (!target) {
      return [
        {
          id: "prompt-install-url",
          title: "请输入插件 index.js 地址",
          subtitle: "例如: install github.com/owner/repo/index.js 或 direct URL",
          icon: "info",
          badge: "安装",
          payload: { action: "guide" }
        }
      ];
    }

    const parsed = resolvePluginUrl(target);
    if (!parsed) {
      return [
        {
          id: "invalid-url",
          title: "无效的插件地址格式",
          subtitle: `已输入: "${target}"，支持 GitHub, Gitee, GitLab 或 HTTP/HTTPS 直链`,
          icon: "warn",
          badge: "错误",
          payload: { action: "none" }
        }
      ];
    }

    return [
      {
        id: `install-${parsed.pluginId}`,
        title: `下载并安装插件: ${parsed.pluginId}`,
        subtitle: `来源: ${parsed.rawUrl} (回车解析 metadata、依赖并安装)`,
        icon: "info",
        badge: "安装",
        payload: { action: "install", parsed }
      }
    ];
  }

  // 6. 前缀缩写匹配导航 (如输入 i / e / d / u)
  const options = [
    {
      id: "guide-install",
      title: "安装插件 (Install Plugin)",
      subtitle: "输入: install <github/gitee/直链> 下载并安装新插件",
      icon: "info",
      badge: "管理",
      payload: { action: "guide" }
    },
    {
      id: "guide-enable",
      title: "启用插件 (Enable Plugin)",
      subtitle: "输入: enable 浏览当前已禁用的插件并一键启用",
      icon: "success",
      badge: "管理",
      payload: { action: "guide" }
    },
    {
      id: "guide-disable",
      title: "禁用插件 (Disable Plugin)",
      subtitle: "输入: disable 浏览当前已启用的插件并一键禁用",
      icon: "warn",
      badge: "管理",
      payload: { action: "guide" }
    },
    {
      id: "guide-uninstall",
      title: "卸载插件 (Uninstall Plugin)",
      subtitle: "输入: uninstall 浏览已安装列表或指定插件名回车彻底卸载",
      icon: "error",
      badge: "管理",
      payload: { action: "guide" }
    }
  ];

  return options.filter(opt => opt.id.toLowerCase().includes(lower));
}

/**
 * 回车选择动作处理
 */
export function on_select(item) {
  const payload = item && item.payload;
  if (!payload) return;

  if (payload.action === "install" && payload.parsed) {
    executeInstall(payload.parsed);
  } else if (payload.action === "enable" && payload.pluginId) {
    if (setPluginEnabled(payload.pluginId, true)) {
      if (launcher.message_box) {
        launcher.message_box(`插件 [${payload.pluginName || payload.pluginId}] 已成功启用并热重载！`, "插件管理", "info");
      }
    }
  } else if (payload.action === "disable" && payload.pluginId) {
    if (setPluginEnabled(payload.pluginId, false)) {
      if (launcher.message_box) {
        launcher.message_box(`插件 [${payload.pluginName || payload.pluginId}] 已成功禁用并热重载！`, "插件管理", "info");
      }
    }
  } else if (payload.action === "uninstall" && payload.pluginId) {
    executeUninstall(payload.pluginId, payload.pluginPath);
  }
}
