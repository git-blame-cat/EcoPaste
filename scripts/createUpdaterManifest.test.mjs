import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";

import {
  buildUpdaterManifests,
  compareSemver,
  extractReleaseNotesBody,
} from "./createUpdaterManifest.mjs";

const version = "1.2.3";
const bundles = [
  "EcoPaste_1.2.3_aarch64.app.tar.gz",
  "EcoPaste_1.2.3_x64.app.tar.gz",
  "EcoPaste_1.2.3_x64-setup.exe",
  "EcoPaste_1.2.3_arm64.apk",
  "EcoPaste_1.2.3_arm.apk",
  "EcoPaste_1.2.3_x86.apk",
  "EcoPaste_1.2.3_x86_64.apk",
];
const assets = bundles.map((name, index) => {
  return {
    browser_download_url: `https://github.com/example/EcoPaste/releases/download/untagged-draft/${name}`,
    digest: name.endsWith(".apk") ? `sha256:${"a".repeat(64)}` : null,
    name,
    url: `https://api.github.com/repos/example/EcoPaste/releases/assets/${index + 1}`,
  };
});
const signatures = Object.fromEntries(
  bundles.map((name, index) => {
    return [`${name}.sig`, `signature-${index + 1}`];
  }),
);

test("builds flat per-target updater manifests for every supported target", () => {
  const publishedAt = new Date("2026-10-20T12:00:00.000Z");
  const notes = extractReleaseNotesBody("# 1.2.3\n\n- 修复若干已知问题。\n");
  const manifests = buildUpdaterManifests(version, assets, signatures, {
    notes,
    publishedAt,
    releaseDownloadBaseUrl:
      "https://github.com/example/EcoPaste/releases/download/v1.2.3",
  });

  assert.deepEqual(Object.keys(manifests), [
    "darwin-aarch64",
    "darwin-x86_64",
    "windows-x86_64",
    "android-aarch64",
    "android-armv7",
    "android-i686",
    "android-x86_64",
  ]);
  assert.deepEqual(manifests["darwin-aarch64"], {
    notes: "- 修复若干已知问题。",
    pub_date: publishedAt.toISOString(),
    signature: "signature-1",
    url: "https://github.com/example/EcoPaste/releases/download/v1.2.3/EcoPaste_1.2.3_aarch64.app.tar.gz",
    version,
  });
  assert.deepEqual(manifests["windows-x86_64"], {
    notes: "- 修复若干已知问题。",
    pub_date: publishedAt.toISOString(),
    signature: "signature-3",
    url: "https://github.com/example/EcoPaste/releases/download/v1.2.3/EcoPaste_1.2.3_x64-setup.exe",
    version,
  });
  assert.deepEqual(manifests["android-aarch64"], {
    notes: "- 修复若干已知问题。",
    pub_date: publishedAt.toISOString(),
    sha256: "a".repeat(64),
    url: "https://github.com/example/EcoPaste/releases/download/v1.2.3/EcoPaste_1.2.3_arm64.apk",
    version,
  });
  assert.equal("signature" in manifests["android-aarch64"], false);
});

test("rejects incomplete required updater assets", () => {
  const assetsWithoutWindows = assets.filter(
    (asset) => asset.name !== "EcoPaste_1.2.3_x64-setup.exe",
  );
  assert.throws(
    () =>
      buildUpdaterManifests(version, assetsWithoutWindows, signatures, {
        releaseDownloadBaseUrl:
          "https://github.com/example/EcoPaste/releases/download/v1.2.3",
      }),
    /Missing updater asset: EcoPaste_1\.2\.3_x64-setup\.exe/,
  );
});

test("omits missing optional macOS manifests without failing other targets", () => {
  const assetsWithoutMac = assets.filter(
    (asset) => !asset.name.includes("x64.app.tar.gz"),
  );
  const manifests = buildUpdaterManifests(
    version,
    assetsWithoutMac,
    signatures,
    {
      publishedAt: new Date("2026-10-20T12:00:00.000Z"),
      releaseDownloadBaseUrl:
        "https://github.com/example/EcoPaste/releases/download/v1.2.3",
    },
  );
  assert.ok(manifests["darwin-aarch64"]);
  assert.equal(manifests["darwin-x86_64"], undefined);
  assert.ok(manifests["windows-x86_64"]);
  assert.ok(manifests["android-aarch64"]);
});

test("builds only Android manifests for android-only releases", () => {
  const manifests = buildUpdaterManifests(
    version,
    assets,
    {},
    {
      androidOnly: true,
      publishedAt: new Date("2026-10-20T12:00:00.000Z"),
      releaseDownloadBaseUrl:
        "https://github.com/example/EcoPaste/releases/download/v1.2.3",
    },
  );
  assert.deepEqual(Object.keys(manifests), [
    "android-aarch64",
    "android-armv7",
    "android-i686",
    "android-x86_64",
  ]);
});

test("rejects Android updater assets without a SHA-256 digest", () => {
  const assetsWithoutAndroidDigest = assets.map((asset) => {
    if (asset.name !== "EcoPaste_1.2.3_arm64.apk") return asset;

    return { ...asset, digest: null };
  });

  assert.throws(
    () =>
      buildUpdaterManifests(version, assetsWithoutAndroidDigest, signatures, {
        releaseDownloadBaseUrl:
          "https://github.com/example/EcoPaste/releases/download/v1.2.3",
      }),
    /Missing APK SHA-256 digest: EcoPaste_1\.2\.3_arm64\.apk/,
  );
});

test("builds only requested targets and skips targets with newer existing versions", () => {
  const manifests = buildUpdaterManifests(
    version,
    [assets[2], assets[3]],
    { "EcoPaste_1.2.3_x64-setup.exe.sig": "signature-3" },
    {
      existingVersions: {
        "android-aarch64": "1.2.4",
        "windows-x86_64": "1.2.2",
      },
      publishedAt: new Date("2026-10-20T12:00:00.000Z"),
      releaseDownloadBaseUrl:
        "https://github.com/example/EcoPaste/releases/download/v1.2.3",
      targets: ["windows-x86_64", "android-aarch64"],
    },
  );

  assert.deepEqual(Object.keys(manifests), ["windows-x86_64"]);
  assert.equal(compareSemver("1.2.3", "1.2.4"), -1);
  assert.equal(compareSemver("1.2.3", "1.2.3-beta.1"), 1);
  assert.equal(compareSemver("1.2.3", "1.2.3"), 0);
});

test("builds desktop targets in parallel and publishes per-target updater manifests", async () => {
  const workflow = await readFile(
    new URL("../.github/workflows/release.yml", import.meta.url),
    "utf8",
  );

  assert.doesNotMatch(workflow, /max-parallel:\s*1/);
  assert.doesNotMatch(workflow, /releaseDraft:\s*true/);
  assert.match(
    workflow,
    /label: macOS Apple Silicon\n\s+os: macos-latest[\s\S]*?target: aarch64-apple-darwin/,
  );
  assert.match(
    workflow,
    /label: macOS Intel\n\s+os: macos-26-intel[\s\S]*?target: x86_64-apple-darwin/,
  );
  assert.match(
    workflow,
    /name: Build Windows x64[\s\S]*?runs-on: windows-latest/,
  );
  assert.match(workflow, /uploadUpdaterJson: false/);
  assert.match(workflow, /GITHUB_SERVER_URL: \$\{\{ github\.server_url }}/);
  assert.match(workflow, /gh release upload updater/);
  assert.equal(
    workflow.match(/node scripts\/createUpdaterManifest\.mjs/g)?.length,
    3,
  );
});
