import { existsSync, readFileSync } from "node:fs";

/** Format the current Beijing time (UTC+8) as `YYYY-MM-DD HH:mm:ss`. */
function formatBeijingTime(now = new Date()) {
  const beijing = new Date(now.getTime() + 8 * 60 * 60 * 1000);
  return beijing.toISOString().slice(0, 19).replace("T", " ");
}

/** Resolve the client release version from environment or `package.json`. */
function resolveVersion() {
  const fromEnv = (process.env.RELEASE_VERSION ?? "").trim();
  if (fromEnv) {
    return fromEnv;
  }

  try {
    const pkg = JSON.parse(readFileSync("package.json", "utf8"));
    return typeof pkg.version === "string" ? pkg.version.trim() : "";
  } catch {
    return "";
  }
}

/** Resolve the first-line summary from commit message or release notes. */
function resolveSummary(version) {
  const rawMessage = (process.env.COMMIT_MSG ?? "").trim();
  if (rawMessage) {
    return rawMessage.split(/\r?\n/)[0].trim();
  }

  if (!version) {
    return "";
  }

  const notesPath = `docs/releases/${version}.md`;
  if (!existsSync(notesPath)) {
    return "";
  }

  try {
    const lines = readFileSync(notesPath, "utf8").split(/\r?\n/);
    const bullet = lines.find((line) => {
      return /^[-*]\s+/.test(line.trim());
    });
    return bullet ? bullet.trim().replace(/^[-*]\s+/, "") : "";
  } catch {
    return "";
  }
}

/** Send a JSON webhook payload without failing the workflow on transport errors. */
async function postJson(name, url, payload) {
  const trimmedUrl = (url ?? "").trim();
  if (!trimmedUrl) {
    process.stdout.write(`[${name}] 未配置通知地址，已跳过\n`);
    return;
  }

  try {
    const response = await fetch(trimmedUrl, {
      body: JSON.stringify(payload),
      headers: {
        "Content-Type": "application/json; charset=utf-8",
      },
      method: "POST",
      signal: AbortSignal.timeout(10_000),
    });
    const body = await response.text();
    if (!response.ok) {
      process.stdout.write(
        `[${name}] 推送返回异常 HTTP ${response.status}: ${body.slice(0, 200)}\n`,
      );
      return;
    }
    process.stdout.write(`[${name}] 推送成功，HTTP ${response.status}\n`);
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    process.stdout.write(`[${name}] 推送发生异常: ${message}\n`);
  }
}

/** Build and dispatch per-target client CI notifications. */
async function main() {
  const status = (process.env.JOB_STATUS ?? "unknown").trim() || "unknown";
  const targetLabel = (process.env.TARGET_LABEL ?? "Client").trim() || "Client";
  const version = resolveVersion();
  const tagName = (process.env.TAG_NAME ?? "").trim();
  const shortSha =
    (process.env.COMMIT_SHA ?? "").trim().slice(0, 7) || "unknown";
  const summary = resolveSummary(version);
  const refName = (process.env.REF_NAME ?? "master").trim() || "master";
  const actor = (process.env.ACTOR ?? "").trim() || "unknown";
  const serverUrl = (process.env.SERVER_URL ?? "https://github.com").trim();
  const repository = (process.env.REPOSITORY ?? "").trim();
  const runId = (process.env.RUN_ID ?? "").trim();
  const runUrl =
    (process.env.RUN_URL ?? "").trim() ||
    (repository && runId
      ? `${serverUrl}/${repository}/actions/runs/${runId}`
      : "");
  const releaseUrl =
    repository && tagName
      ? `${serverUrl}/${repository}/releases/tag/${tagName}`
      : "";

  const isSuccess = status.toLowerCase() === "success";
  const statusText = isSuccess
    ? `✅ ${targetLabel} 打包并发布成功`
    : `❌ ${targetLabel} 打包发布失败 (${status})`;
  const versionLabel = version ? `v${version} ` : "";
  const title = `【GitHub Actions】EcoPaste ${versionLabel}${statusText}`;
  const commitDisplay = runUrl ? `[${shortSha}](${runUrl})` : `\`${shortSha}\``;

  const lines = [
    `### ${statusText}`,
    `- **应用项目**：\`EcoPaste\`${version ? ` v${version}` : ""}`,
    `- **目标平台**：\`${targetLabel}\``,
    `- **代码分支**：\`${refName}\``,
    `- **触发用户**：\`${actor}\``,
    `- **Commit**：${commitDisplay}${summary ? ` - ${summary}` : ""}`,
  ];
  if (releaseUrl) {
    lines.push(`- **版本下载**：[Release ${tagName}](${releaseUrl})`);
  }
  if (runUrl) {
    lines.push(`- **构建日志**：[点击查看详情](${runUrl})`);
  }
  lines.push(`- **完成时间**：${formatBeijingTime()} (UTC+8)`);

  const markdownContent = lines.join("\n");
  const dingText = `### ${title}\n\n--\n\n${markdownContent}`;

  await postJson("企业微信", process.env.NOTIFY_WECOM_WEBHOOK, {
    markdown: {
      content: markdownContent,
    },
    msgtype: "markdown",
  });

  await postJson("钉钉机器人", process.env.NOTIFY_DINGTALK_WEBHOOK, {
    markdown: {
      text: dingText,
      title,
    },
    msgtype: "markdown",
  });

  await postJson("FT07", process.env.NOTIFY_FT07_URL, {
    desp: markdownContent,
    title,
  });
}

await main();
