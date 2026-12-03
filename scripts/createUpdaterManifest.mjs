import { mkdir, readFile, rm, writeFile } from "node:fs/promises";
import { dirname, join } from "node:path";
import { pathToFileURL } from "node:url";

const updaterBundles = [
  { optional: true, suffix: "_aarch64.app.tar.gz", target: "darwin-aarch64" },
  { optional: true, suffix: "_x64.app.tar.gz", target: "darwin-x86_64" },
  { suffix: "_x64-setup.exe", target: "windows-x86_64" },
  { signed: false, suffix: "_arm64.apk", target: "android-aarch64" },
  { signed: false, suffix: "_arm.apk", target: "android-armv7" },
  { signed: false, suffix: "_x86.apk", target: "android-i686" },
  { signed: false, suffix: "_x86_64.apk", target: "android-x86_64" },
];

/** Compare two semver strings; returns 1 if a > b, -1 if a < b, 0 if equal. */
export function compareSemver(a, b) {
  const parse = (value) => {
    const [core, pre] = String(value).split("+")[0].split("-");
    return {
      nums: core.split(".").map((part) => Number.parseInt(part, 10)),
      pre: pre ? pre.split(".") : [],
    };
  };
  const left = parse(a);
  const right = parse(b);

  for (let index = 0; index < 3; index += 1) {
    if (left.nums[index] !== right.nums[index]) {
      return left.nums[index] > right.nums[index] ? 1 : -1;
    }
  }

  if (left.pre.length === 0 && right.pre.length === 0) return 0;
  if (left.pre.length === 0) return 1;
  if (right.pre.length === 0) return -1;

  const length = Math.max(left.pre.length, right.pre.length);
  for (let index = 0; index < length; index += 1) {
    const leftPart = left.pre[index];
    const rightPart = right.pre[index];
    if (leftPart === undefined) return -1;
    if (rightPart === undefined) return 1;

    const leftNum = /^\d+$/.test(leftPart) ? Number(leftPart) : null;
    const rightNum = /^\d+$/.test(rightPart) ? Number(rightPart) : null;
    if (leftNum !== null && rightNum !== null) {
      if (leftNum !== rightNum) return leftNum > rightNum ? 1 : -1;
      continue;
    }
    if (leftNum !== null) return -1;
    if (rightNum !== null) return 1;
    if (leftPart !== rightPart) return leftPart > rightPart ? 1 : -1;
  }

  return 0;
}

/** Strip the top `# <version>` heading from release notes markdown. */
export function extractReleaseNotesBody(markdown) {
  if (!markdown) {
    return "";
  }

  const lines = markdown.replace(/\r\n/g, "\n").split("\n");
  if (lines[0]?.startsWith("# ")) {
    lines.shift();
  }

  return lines.join("\n").trim();
}

function selectTargetBundles({ androidOnly, targets }) {
  if (targets?.length) {
    const unknown = targets.filter(
      (target) => !updaterBundles.some((bundle) => bundle.target === target),
    );
    if (unknown.length > 0) {
      throw new Error(`Unknown updater target(s): ${unknown.join(", ")}`);
    }

    return updaterBundles.filter((bundle) => targets.includes(bundle.target));
  }

  return androidOnly
    ? updaterBundles.filter((bundle) => bundle.signed === false)
    : updaterBundles;
}

/** Build flat per-target updater manifests from uploaded release assets. */
export function buildUpdaterManifests(
  version,
  assets,
  signatures,
  options = {},
) {
  const {
    androidOnly = false,
    existingVersions = {},
    notes = "",
    publishedAt = new Date(),
    releaseDownloadBaseUrl,
    targets,
  } = options;
  if (!releaseDownloadBaseUrl) {
    throw new Error("Release download base URL is missing");
  }

  const baseUrl = releaseDownloadBaseUrl.replace(/\/$/, "");
  const pubDate = publishedAt.toISOString();
  const manifests = {};
  const explicitTargetFilter = Boolean(targets?.length);
  const targetBundles = selectTargetBundles({ androidOnly, targets });

  for (const bundle of targetBundles) {
    const existingVersion = existingVersions[bundle.target];
    if (existingVersion && compareSemver(version, existingVersion) < 0) {
      continue;
    }

    const name = `EcoPaste_${version}${bundle.suffix}`;
    const asset = assets.find((candidate) => candidate.name === name);
    if (!asset?.url) {
      if (bundle.optional && !explicitTargetFilter) {
        continue;
      }
      throw new Error(`Missing updater asset: ${name}`);
    }

    const url = `${baseUrl}/${encodeURIComponent(name)}`;

    if (bundle.signed === false) {
      const digest = asset.digest?.trim();
      if (!digest?.startsWith("sha256:")) {
        throw new Error(`Missing APK SHA-256 digest: ${name}`);
      }

      manifests[bundle.target] = {
        notes,
        pub_date: pubDate,
        sha256: digest.slice("sha256:".length),
        url,
        version,
      };
      continue;
    }

    const signature = signatures[`${name}.sig`]?.trim() ?? "";
    if (!signature) {
      if (bundle.optional && !explicitTargetFilter) {
        continue;
      }
      throw new Error(`Missing updater signature: ${name}.sig`);
    }

    manifests[bundle.target] = {
      notes,
      pub_date: pubDate,
      signature,
      url,
      version,
    };
  }

  return manifests;
}

async function fetchOrThrow(url, options) {
  const response = await fetch(url, options);
  if (!response.ok) {
    throw new Error(`GitHub API request failed (${response.status}): ${url}`);
  }

  return response;
}

async function fetchExistingVersions(apiUrl, repository, headers, targets) {
  const releaseResponse = await fetch(
    `${apiUrl}/repos/${repository}/releases/tags/updater`,
    { headers },
  );
  if (releaseResponse.status === 404) {
    return {};
  }
  if (!releaseResponse.ok) {
    throw new Error(
      `GitHub API request failed (${releaseResponse.status}): ${releaseResponse.url}`,
    );
  }

  const release = await releaseResponse.json();
  const assets = Array.isArray(release.assets) ? release.assets : [];
  const existingVersions = {};

  for (const target of targets) {
    const asset = assets.find((item) => item.name === `${target}.json`);
    if (!asset?.url) {
      continue;
    }

    const response = await fetchOrThrow(asset.url, {
      headers: { ...headers, Accept: "application/octet-stream" },
    });
    const manifest = await response.json();
    if (typeof manifest?.version === "string") {
      existingVersions[target] = manifest.version;
    }
  }

  return existingVersions;
}

async function main() {
  const {
    GITHUB_API_URL: apiUrl,
    GH_REPO: repository,
    GH_TOKEN: token,
    RELEASE_ID: releaseId,
    RELEASE_NOTES_PATH: releaseNotesPath,
    RELEASE_VERSION: version,
    GITHUB_SERVER_URL: serverUrl,
    TAG_NAME: tagName,
    UPDATER_MANIFEST_DIR: outputDir,
    UPDATER_SIGNATURE_FILE: signatureFile,
    UPDATER_TARGETS: rawTargets,
  } = process.env;
  if (
    !apiUrl ||
    !repository ||
    !token ||
    !releaseId ||
    !version ||
    !serverUrl ||
    !tagName ||
    !outputDir
  ) {
    throw new Error("Updater manifest environment is incomplete");
  }

  const targets = rawTargets
    ? rawTargets
        .split(",")
        .map((item) => item.trim())
        .filter(Boolean)
    : undefined;
  const androidOnly = process.env.ANDROID_ONLY === "true";
  const selectedBundles = selectTargetBundles({ androidOnly, targets });
  const headers = {
    Accept: "application/vnd.github+json",
    Authorization: `Bearer ${token}`,
    "X-GitHub-Api-Version": "2022-11-28",
  };
  // shortcut: EcoPaste releases have fewer than 100 assets; paginate if that changes.
  const assetsResponse = await fetchOrThrow(
    `${apiUrl}/repos/${repository}/releases/${releaseId}/assets?per_page=100`,
    { headers },
  );
  const assets = await assetsResponse.json();
  const signedBundles = selectedBundles.filter(
    (bundle) => bundle.signed !== false,
  );
  const signatures = {};

  if (signatureFile) {
    if (signedBundles.length !== 1) {
      throw new Error(
        "UPDATER_SIGNATURE_FILE requires exactly one signed updater target",
      );
    }
    const name = `EcoPaste_${version}${signedBundles[0].suffix}.sig`;
    signatures[name] = await readFile(signatureFile, "utf8");
  } else {
    for (const bundle of signedBundles) {
      const name = `EcoPaste_${version}${bundle.suffix}.sig`;
      const asset = assets.find((candidate) => candidate.name === name);
      if (!asset?.url) {
        if (bundle.optional && !targets?.length) {
          continue;
        }
        throw new Error(`Missing updater signature: ${name}`);
      }

      const response = await fetchOrThrow(asset.url, {
        headers: { ...headers, Accept: "application/octet-stream" },
      });
      signatures[name] = await response.text();
    }
  }

  const existingVersions = await fetchExistingVersions(
    apiUrl,
    repository,
    headers,
    selectedBundles.map((bundle) => bundle.target),
  );
  const notes = releaseNotesPath
    ? extractReleaseNotesBody(await readFile(releaseNotesPath, "utf8"))
    : "";
  const releaseDownloadBaseUrl = `${serverUrl}/${repository}/releases/download/${encodeURIComponent(tagName)}`;
  const manifests = buildUpdaterManifests(version, assets, signatures, {
    androidOnly,
    existingVersions,
    notes,
    releaseDownloadBaseUrl,
    targets,
  });

  await rm(outputDir, { force: true, recursive: true });
  await mkdir(outputDir, { recursive: true });

  for (const [target, manifest] of Object.entries(manifests)) {
    const filePath = join(outputDir, `${target}.json`);
    await mkdir(dirname(filePath), { recursive: true });
    await writeFile(filePath, `${JSON.stringify(manifest, null, 2)}\n`);
  }
}

if (
  process.argv[1] &&
  import.meta.url === pathToFileURL(process.argv[1]).href
) {
  await main();
}
