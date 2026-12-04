import fs from "node:fs";
import path from "node:path";

const ROOT = process.cwd();
const DEFAULT_MAX_LINES = 800;

/**
 * 显式白名单：高内聚且拆分反而损害可读性的少数文件可在此登记原因与上限。
 * 默认不留任何免死金牌；新增白名单需在代码评审中说明理由。
 */
const LINE_LIMIT_OVERRIDES = new Map();

const ALLOWED_LISTEN_FILES = new Set([
  "src/hooks/useTauriListen.ts",
  "src/stores/settings.ts",
  "src/stores/windowLifecycle.ts",
]);

const ALLOWED_RUST_ONLY_EVENTS = new Set(["shortcut://conflict"]);

const errors = [];

const toPosix = (p) => p.split(path.sep).join("/");

const walkFiles = (relDir, extensions, excludeSegments = []) => {
  const absDir = path.join(ROOT, relDir);
  if (!fs.existsSync(absDir)) {
    return [];
  }

  const results = [];
  const stack = [absDir];
  while (stack.length > 0) {
    const current = stack.pop();
    const entries = fs.readdirSync(current, { withFileTypes: true });
    for (const entry of entries) {
      const fullPath = path.join(current, entry.name);
      const relPath = toPosix(path.relative(ROOT, fullPath));
      if (
        excludeSegments.some(
          (seg) => relPath.includes(`/${seg}/`) || relPath.endsWith(`/${seg}`),
        )
      ) {
        continue;
      }
      if (entry.isDirectory()) {
        stack.push(fullPath);
        continue;
      }
      if (extensions.some((ext) => entry.name.endsWith(ext))) {
        results.push(relPath);
      }
    }
  }
  return results.sort();
};

const readText = (relPath) => fs.readFileSync(path.join(ROOT, relPath), "utf8");

const walkWorkspaceRust = () =>
  walkFiles("src-tauri/crates", [".rs"], ["target"]).filter((p) =>
    p.includes("/src/"),
  );

const checkLineLimits = () => {
  const candidates = [
    ...walkFiles("src", [".ts", ".tsx"]).filter((p) => !p.endsWith(".d.ts")),
    ...walkFiles("src-tauri/src", [".rs"]),
    ...walkWorkspaceRust(),
    ...walkFiles(
      "src-tauri/gen/android/app/src/main/java/com/ayangweb/eco_paste",
      [".kt", ".java"],
      ["generated"],
    ),
  ];

  for (const relPath of candidates) {
    const text = readText(relPath);
    const lines = text === "" ? 0 : text.split("\n").length;
    const override = LINE_LIMIT_OVERRIDES.get(relPath);
    const limit = override ? override.maxLines : DEFAULT_MAX_LINES;
    if (lines > limit) {
      errors.push(
        `[line-limit] ${relPath} has ${lines} lines (limit ${limit}); split it or register a justified entry in LINE_LIMIT_OVERRIDES`,
      );
    }
  }
};

const extractRegisteredRustCommands = () => {
  const libText = readText("src-tauri/src/lib.rs");
  const match = libText.match(/tauri::generate_handler!\[([\s\S]*?)\]/);
  if (!match) {
    errors.push(
      "[commands] Could not locate tauri::generate_handler![] in src-tauri/src/lib.rs",
    );
    return new Set();
  }

  const names = new Set();
  for (const rawLine of match[1].split("\n")) {
    const trimmed = rawLine.trim().replace(/,$/, "");
    if (!trimmed || trimmed.startsWith("//") || trimmed.startsWith("#")) {
      continue;
    }
    const name = trimmed.split("::").pop();
    if (name) {
      names.add(name);
    }
  }
  return names;
};

const checkCommandContracts = () => {
  const rustCommands = extractRegisteredRustCommands();
  const cmdConstText = readText("src/constants/commands.ts");
  const constCommands = new Set(
    [...cmdConstText.matchAll(/:\s*\n?\s*"([a-z0-9_]+)"/g)].map((m) => m[1]),
  );

  for (const cmd of constCommands) {
    if (!rustCommands.has(cmd)) {
      errors.push(
        `[commands] TAURI_COMMAND contains "${cmd}" which is not registered in lib.rs`,
      );
    }
  }

  const tsFiles = walkFiles("src", [".ts", ".tsx"]);
  for (const relPath of tsFiles) {
    const text = readText(relPath);
    if (!relPath.startsWith("src/commands/")) {
      if (/\binvoke\s*(?:<[^>]+>)?\s*\(/.test(text)) {
        errors.push(
          `[commands] ${relPath} calls Tauri invoke() outside src/commands/`,
        );
      }
      continue;
    }

    for (const m of text.matchAll(
      /\binvoke\s*(?:<[^>]+>)?\s*\(\s*["']([^"']+)["']/g,
    )) {
      errors.push(
        `[commands] ${relPath} uses string literal invoke("${m[1]}") instead of TAURI_COMMAND`,
      );
    }
  }
};

const checkEventContracts = () => {
  const eventConstText = readText("src/constants/events.ts");
  const tsEvents = new Set(
    [...eventConstText.matchAll(/:\s*\n?\s*"([^"]+)"/g)].map((m) => m[1]),
  );

  const rustEventsText = readText(
    "src-tauri/crates/ecopaste-core/src/core/events.rs",
  );
  const rustEvents = new Set(
    [
      ...rustEventsText.matchAll(
        /pub\s+const\s+[A-Z0-9_]+\s*:\s*&str\s*=\s*"([a-z-]+:\/\/[a-z0-9-]+)"/g,
      ),
    ].map((m) => m[1]),
  );

  for (const event of tsEvents) {
    if (!rustEvents.has(event)) {
      errors.push(
        `[events] TAURI_EVENT contains "${event}" not found in ecopaste-core events.rs`,
      );
    }
  }

  for (const event of rustEvents) {
    if (!tsEvents.has(event) && !ALLOWED_RUST_ONLY_EVENTS.has(event)) {
      errors.push(
        `[events] Rust events.rs defines "${event}" missing from src/constants/events.ts`,
      );
    }
  }

  const rustFiles = [
    ...walkFiles("src-tauri/src", [".rs"]),
    ...walkWorkspaceRust(),
  ];
  const emitLiteralPatterns = [
    /(?:\.emit|emit_event_json)\s*\(\s*"([a-z-]+:\/\/[^"]+)"/g,
    /\.emit_to\s*\([^,]+,\s*"([a-z-]+:\/\/[^"]+)"/g,
  ];
  for (const relPath of rustFiles) {
    const text = readText(relPath);
    for (const pattern of emitLiteralPatterns) {
      for (const m of text.matchAll(pattern)) {
        errors.push(
          `[events] ${relPath} passes raw string literal "${m[1]}" to emit; use ecopaste_core::core::events`,
        );
      }
    }
  }
};

const checkListenBoundaries = () => {
  for (const relPath of walkFiles("src", [".ts", ".tsx"])) {
    if (ALLOWED_LISTEN_FILES.has(relPath)) {
      continue;
    }
    const text = readText(relPath);
    if (/(^|[^\w.])listen\s*(?:<[^>]+>)?\s*\(/m.test(text)) {
      errors.push(
        `[events] ${relPath} calls listen() directly; use useTauriListen or a store singleton`,
      );
    }
  }
};

const checkLayerBoundaries = () => {
  for (const relPath of walkFiles("src-tauri/src/commands", [".rs"])) {
    const text = readText(relPath);
    if (/\bsqlx::query(?:_as|_scalar)?\b/.test(text)) {
      errors.push(
        `[layers] ${relPath} embeds sqlx::query* inside commands/; move it to db/`,
      );
    }
  }

  const coreFiles = walkFiles("src-tauri/crates/ecopaste-core/src", [".rs"]);
  for (const relPath of coreFiles) {
    const text = readText(relPath);
    if (/\b(?:tauri::|tauri_plugin_|AppHandle)\b/.test(text)) {
      errors.push(
        `[layers] ${relPath} references Tauri runtime inside ecopaste-core`,
      );
    }
  }

  const syncDirs = walkFiles("src-tauri/crates/ecopaste-sync/src", [".rs"]);
  for (const relPath of syncDirs) {
    const text = readText(relPath);
    if (/\b(?:tauri::|crate::(?:commands|window)::|\bAppHandle\b)/.test(text)) {
      errors.push(
        `[layers] ${relPath} couples sync domain to Tauri/commands/window; go through SyncHost`,
      );
    }
  }
};

const flattenKeys = (obj, prefix = "") => {
  const keys = [];
  for (const [k, v] of Object.entries(obj)) {
    const next = prefix ? `${prefix}.${k}` : k;
    if (v && typeof v === "object" && !Array.isArray(v)) {
      keys.push(...flattenKeys(v, next));
    } else {
      keys.push(next);
    }
  }
  return keys;
};

const checkLocaleSymmetry = () => {
  const zhDir = path.join(ROOT, "src/locales/zh-CN");
  const enDir = path.join(ROOT, "src/locales/en-US");
  const zhFiles = fs
    .readdirSync(zhDir)
    .filter((f) => f.endsWith(".json"))
    .sort();
  const enFiles = fs
    .readdirSync(enDir)
    .filter((f) => f.endsWith(".json"))
    .sort();

  const zhSet = new Set(zhFiles);
  const enSet = new Set(enFiles);
  for (const file of zhFiles) {
    if (!enSet.has(file)) {
      errors.push(`[i18n] Missing en-US locale file: ${file}`);
    }
  }
  for (const file of enFiles) {
    if (!zhSet.has(file)) {
      errors.push(`[i18n] Missing zh-CN locale file: ${file}`);
    }
  }

  for (const file of zhFiles) {
    if (!enSet.has(file)) {
      continue;
    }
    const zh = new Set(
      flattenKeys(JSON.parse(fs.readFileSync(path.join(zhDir, file), "utf8"))),
    );
    const en = new Set(
      flattenKeys(JSON.parse(fs.readFileSync(path.join(enDir, file), "utf8"))),
    );
    for (const key of zh) {
      if (!en.has(key)) {
        errors.push(`[i18n] Missing key in en-US/${file}: ${key}`);
      }
    }
    for (const key of en) {
      if (!zh.has(key)) {
        errors.push(`[i18n] Missing key in zh-CN/${file}: ${key}`);
      }
    }
  }
};

checkLineLimits();
checkCommandContracts();
checkEventContracts();
checkListenBoundaries();
checkLayerBoundaries();
checkLocaleSymmetry();

if (errors.length === 0) {
  process.stdout.write("Architecture checks passed.\n");
} else {
  process.stderr.write(
    `Architecture check failed (${errors.length} issue(s)):\n${errors.map((e) => `- ${e}`).join("\n")}\n`,
  );
  process.exitCode = 1;
}
