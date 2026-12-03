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

/** Build flat per-target updater manifests from uploaded release assets. */
export function buildUpdaterManifests(
  version,
  assets,
  signatures,
  options = {},
) {
  const {
    androidOnly = false,
    notes = "",
    publishedAt = new Date(),
    releaseDownloadBaseUrl,
  } = options;
  if (!releaseDownloadBaseUrl) {
    throw new Error("Release download base URL is missing");
  }

  const baseUrl = releaseDownloadBaseUrl.replace(/\/$/, "");
  const pubDate = publishedAt.toISOString();
  const manifests = {};
  const targetBundles = androidOnly
    ? updaterBundles.filter((bundle) => bundle.signed === false)
    : updaterBundles;

  for (const bundle of targetBundles) {
    const name = `EcoPaste_${version}${bundle.suffix}`;
    const asset = assets.find((candidate) => candidate.name === name);
    if (!asset?.url) {
      if (bundle.optional) {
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
      if (bundle.optional) {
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
  const androidOnly = process.env.ANDROID_ONLY === "true";
  const signatureNames = androidOnly
    ? []
    : updaterBundles
        .filter((bundle) => bundle.signed !== false)
        .map((bundle) => `EcoPaste_${version}${bundle.suffix}.sig`);
  const signatures = {};

  for (const name of signatureNames) {
    const asset = assets.find((candidate) => candidate.name === name);
    if (!asset?.url) {
      const bundle = updaterBundles.find(
        (candidate) => `EcoPaste_${version}${candidate.suffix}.sig` === name,
      );
      if (bundle?.optional) {
        continue;
      }
      throw new Error(`Missing updater signature: ${name}`);
    }

    const response = await fetchOrThrow(asset.url, {
      headers: { ...headers, Accept: "application/octet-stream" },
    });
    signatures[name] = await response.text();
  }

  const notes = releaseNotesPath
    ? extractReleaseNotesBody(await readFile(releaseNotesPath, "utf8"))
    : "";
  const releaseDownloadBaseUrl = `${serverUrl}/${repository}/releases/download/${encodeURIComponent(tagName)}`;
  const manifests = buildUpdaterManifests(version, assets, signatures, {
    androidOnly,
    notes,
    releaseDownloadBaseUrl,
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
