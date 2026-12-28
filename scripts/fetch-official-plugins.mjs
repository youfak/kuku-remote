#!/usr/bin/env node
// SPDX-License-Identifier: AGPL-3.0-only
// Fetches official KuKu plugins into `public/bundled-plugins/` and emits
// `src/plugins/.generated-bundled-plugins.json` so self-compiled builds include
// official plugins cleanly without hardcoding external assets into git.

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const REMOTE_ROOT = path.resolve(SCRIPT_DIR, "..");
const SIBLING_PLUGINS_DIR = path.resolve(REMOTE_ROOT, "..", "kuku-plugins");
const CACHE_REPO_DIR = path.join(REMOTE_ROOT, ".kuku-plugins-cache", "repo");
const OUT_STAGED_DIR = path.join(REMOTE_ROOT, ".kuku-plugins-cache", "staged");
const LEGACY_PUBLIC_DIR = path.join(REMOTE_ROOT, "public", "bundled-plugins");
const OUT_META_FILE = path.join(REMOTE_ROOT, "src", "plugins", ".generated-bundled-plugins.json");

function parseArgs(argv) {
  const opts = {
    profile: (process.env.KUKU_BUNDLE_PROFILE || "offline-full").trim().toLowerCase(),
    repo: (process.env.KUKU_PLUGINS_REPO_URL || "https://github.com/kukuvm/kuku-plugins.git").trim(),
    ref: (process.env.KUKU_PLUGINS_REF || "main").trim(),
    localDir: (process.env.KUKU_PLUGINS_LOCAL_DIR || "").trim(),
    strict: false,
  };
  for (let i = 0; i < argv.length; i += 1) {
    const a = argv[i];
    if (a === "--profile" && argv[i + 1]) {
      opts.profile = argv[++i].trim().toLowerCase();
    } else if (a === "--repo" && argv[i + 1]) {
      opts.repo = argv[++i].trim();
    } else if (a === "--ref" && argv[i + 1]) {
      opts.ref = argv[++i].trim();
    } else if (a === "--local-dir" && argv[i + 1]) {
      opts.localDir = argv[++i].trim();
    } else if (a === "--strict") {
      opts.strict = true;
    } else if (a === "-h" || a === "--help") {
      console.log(
        "Usage: fetch-official-plugins.mjs [--profile offline-full|store|minimal] [--repo <git-url>] [--ref <branch|tag>] [--local-dir <path>] [--strict]"
      );
      process.exit(0);
    }
  }
  if (!["offline-full", "store", "minimal"].includes(opts.profile)) {
    throw new Error(`Unsupported profile '${opts.profile}' (expected offline-full|store|minimal)`);
  }
  return opts;
}

function isValidPluginsRoot(dir) {
  return (
    Boolean(dir) &&
    fs.existsSync(path.join(dir, "plugins")) &&
    fs.existsSync(path.join(dir, "profiles"))
  );
}

function copyDirRecursive(src, dst) {
  fs.mkdirSync(dst, { recursive: true });
  for (const entry of fs.readdirSync(src, { withFileTypes: true })) {
    const s = path.join(src, entry.name);
    const d = path.join(dst, entry.name);
    if (entry.isDirectory()) {
      copyDirRecursive(s, d);
    } else if (entry.isFile()) {
      fs.copyFileSync(s, d);
    }
  }
}

function resolvePluginsSource(opts) {
  if (opts.localDir) {
    const resolved = path.resolve(opts.localDir);
    if (isValidPluginsRoot(resolved)) {
      return { root: resolved, source: `local:${resolved}` };
    }
    throw new Error(`--local-dir does not look like a kuku-plugins repo: ${resolved}`);
  }
  if (isValidPluginsRoot(SIBLING_PLUGINS_DIR)) {
    return { root: SIBLING_PLUGINS_DIR, source: "monorepo-sibling" };
  }
  if (!opts.repo.startsWith("https://") && !opts.repo.startsWith("git@") && !opts.repo.startsWith("file://")) {
    throw new Error(`Refusing non-standard git repo URL: ${opts.repo}`);
  }
  if (fs.existsSync(path.join(CACHE_REPO_DIR, ".git"))) {
    execFileSync("git", ["-C", CACHE_REPO_DIR, "fetch", "--depth", "1", "origin", opts.ref], {
      stdio: "inherit",
    });
    execFileSync("git", ["-C", CACHE_REPO_DIR, "reset", "--hard", "FETCH_HEAD"], {
      stdio: "inherit",
    });
  } else {
    fs.mkdirSync(path.dirname(CACHE_REPO_DIR), { recursive: true });
    execFileSync(
      "git",
      ["clone", "--depth", "1", "--branch", opts.ref, opts.repo, CACHE_REPO_DIR],
      { stdio: "inherit" }
    );
  }
  if (!isValidPluginsRoot(CACHE_REPO_DIR)) {
    throw new Error(`Fetched repository missing plugins/ or profiles/: ${opts.repo}`);
  }
  return { root: CACHE_REPO_DIR, source: `${opts.repo}#${opts.ref}` };
}

function main() {
  const opts = parseArgs(process.argv.slice(2));
  fs.rmSync(OUT_STAGED_DIR, { recursive: true, force: true });
  fs.rmSync(LEGACY_PUBLIC_DIR, { recursive: true, force: true });

  if (opts.profile === "minimal") {
    const meta = {
      profile: "minimal",
      fetchedAt: new Date().toISOString(),
      source: "none",
      bundledIds: [],
      uiPluginIds: [],
    };
    fs.mkdirSync(path.dirname(OUT_META_FILE), { recursive: true });
    fs.writeFileSync(OUT_META_FILE, JSON.stringify(meta, null, 2) + "\n", "utf8");
    console.log("OK: synced 0 official plugins (0 with UI assets) for profile 'minimal'");
    return;
  }

  let resolved;
  try {
    resolved = resolvePluginsSource(opts);
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    if (opts.strict) {
      console.error(`ERROR: Failed to fetch official plugins: ${msg}`);
      process.exit(1);
    }
    console.warn(
      `WARN: Could not fetch official plugins (${msg}); falling back to built-in plugin catalog.`
    );
    return;
  }

  const profilePath = path.join(resolved.root, "profiles", `${opts.profile}.json`);
  if (!fs.existsSync(profilePath)) {
    const errMsg = `Profile manifest missing: ${profilePath}`;
    if (opts.strict) {
      console.error(`ERROR: ${errMsg}`);
      process.exit(1);
    }
    console.warn(`WARN: ${errMsg}; falling back to built-in plugin catalog.`);
    return;
  }

  const profileDoc = JSON.parse(fs.readFileSync(profilePath, "utf8"));
  const bundledIds = Array.isArray(profileDoc.bundled)
    ? profileDoc.bundled.filter((id) => typeof id === "string" && id.startsWith("kuku."))
    : [];
  const uiPluginIds = [];

  for (const id of bundledIds) {
    const pluginDir = path.join(resolved.root, "plugins", id);
    const manifestFile = path.join(pluginDir, "manifest.json");
    if (!fs.existsSync(manifestFile)) continue;
    const dstDir = path.join(OUT_STAGED_DIR, id);
    fs.mkdirSync(dstDir, { recursive: true });
    fs.copyFileSync(manifestFile, path.join(dstDir, "manifest.json"));
    const uiDir = path.join(pluginDir, "ui");
    if (fs.existsSync(uiDir) && fs.statSync(uiDir).isDirectory()) {
      copyDirRecursive(uiDir, path.join(dstDir, "ui"));
      uiPluginIds.push(id);
    }
    const localesDir = path.join(pluginDir, "locales");
    if (fs.existsSync(localesDir) && fs.statSync(localesDir).isDirectory()) {
      copyDirRecursive(localesDir, path.join(dstDir, "locales"));
    }
  }

  const meta = {
    profile: opts.profile,
    fetchedAt: new Date().toISOString(),
    source: resolved.source,
    bundledIds,
    uiPluginIds,
  };
  fs.mkdirSync(path.dirname(OUT_META_FILE), { recursive: true });
  fs.writeFileSync(OUT_META_FILE, JSON.stringify(meta, null, 2) + "\n", "utf8");
  console.log(
    `OK: synced ${bundledIds.length} official plugins (${uiPluginIds.length} with UI assets) for profile '${opts.profile}' from ${resolved.source}`
  );
}

main();
