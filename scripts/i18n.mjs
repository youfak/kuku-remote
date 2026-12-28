#!/usr/bin/env node
/**
 * KuKu Remote i18n scaffolding & verification CLI.
 *
 * Usage:
 *   node scripts/i18n.mjs check
 *   node scripts/i18n.mjs init <bcp47> [--name "Japanese"] [--native "日本語"] [--android "ja-JP"] [--dir ltr|rtl] [--fallback en]
 */
import fs from "node:fs";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const APP_DIR = path.resolve(SCRIPT_DIR, "..");
const SRC_DIR = path.join(APP_DIR, "src");
const LOCALES_DIR = path.join(SRC_DIR, "i18n", "locales");
const MASTER_CODE = "en";
const REQUIRED_LOCALES = [
  "en",
  "zh-CN",
  "ja",
  "es",
  "de",
  "pt-BR",
  "ru",
  "ko",
  "zh-TW",
  "fr",
];
const CJK_RE = /[\u4e00-\u9fff]/;

function flatten(obj, prefix = "") {
  const out = {};
  if (obj && typeof obj === "object" && !Array.isArray(obj)) {
    for (const [k, v] of Object.entries(obj)) {
      if (!prefix && k === "_meta") continue;
      const next = prefix ? `${prefix}.${k}` : k;
      Object.assign(out, flatten(v, next));
    }
  } else {
    out[prefix] = obj;
  }
  return out;
}

function placeholders(text) {
  const found = new Set();
  const re = /\{([A-Za-z0-9_]+)\}/g;
  let m;
  while ((m = re.exec(String(text))) !== null) {
    found.add(m[1]);
  }
  found.delete("verb");
  return [...found].sort();
}

function walkSourceFiles(dir, acc = []) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      if (entry.name === "locales" || entry.name === "node_modules") continue;
      walkSourceFiles(full, acc);
    } else if (/\.(ts|tsx)$/.test(entry.name)) {
      acc.push(full);
    }
  }
  return acc;
}

function runCheck() {
  const files = fs
    .readdirSync(LOCALES_DIR)
    .filter((f) => f.endsWith(".json"))
    .sort();
  if (!files.includes(`${MASTER_CODE}.json`)) {
    console.error(`Missing master template ${MASTER_CODE}.json in ${LOCALES_DIR}`);
    process.exit(1);
  }
  for (const requiredCode of REQUIRED_LOCALES) {
    if (!files.includes(`${requiredCode}.json`)) {
      console.error(`Missing required locale ${requiredCode}.json in ${LOCALES_DIR}`);
      process.exit(1);
    }
  }

  const master = JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${MASTER_CODE}.json`), "utf8")
  );
  const masterFlat = flatten(master);
  const masterKeys = new Set(Object.keys(masterFlat));

  let errors = 0;

  for (const [k, v] of Object.entries(masterFlat)) {
    if (typeof v === "string" && CJK_RE.test(v)) {
      console.error(`[${MASTER_CODE}] CJK character leaked in key "${k}": ${v}`);
      errors++;
    }
  }

  for (const file of files) {
    const fileStem = file.replace(/\.json$/, "");
    const raw = JSON.parse(fs.readFileSync(path.join(LOCALES_DIR, file), "utf8"));
    const meta = raw._meta ?? {};
    for (const required of ["code", "name", "nativeName", "androidLocale", "dir"]) {
      if (!meta[required] || typeof meta[required] !== "string") {
        console.error(`[${file}] _meta.${required} is required`);
        errors++;
      }
    }
    if (meta.code && meta.code !== fileStem) {
      console.error(`[${file}] _meta.code "${meta.code}" must match filename "${fileStem}"`);
      errors++;
    }
    if (meta.dir && !["ltr", "rtl"].includes(meta.dir)) {
      console.error(`[${file}] _meta.dir must be "ltr" or "rtl", got "${meta.dir}"`);
      errors++;
    }

    const flat = flatten(raw);
    const keys = new Set(Object.keys(flat));
    const missing = [...masterKeys].filter((k) => !keys.has(k));
    const extra = [...keys].filter((k) => !masterKeys.has(k));
    if (missing.length > 0) {
      console.error(`[${file}] Missing ${missing.length} key(s): ${missing.slice(0, 10).join(", ")}`);
      errors++;
    }
    if (extra.length > 0) {
      console.error(`[${file}] Extra ${extra.length} stale key(s): ${extra.slice(0, 10).join(", ")}`);
      errors++;
    }

    for (const k of masterKeys) {
      if (!keys.has(k)) continue;
      const pm = placeholders(masterFlat[k]);
      const pt = placeholders(flat[k]);
      if (JSON.stringify(pm) !== JSON.stringify(pt)) {
        console.error(
          `[${file}] Placeholder mismatch on "${k}": expected {${pm.join(",")}}, got {${pt.join(",")}}`
        );
        errors++;
      }
    }
  }

  const usedStaticKeys = new Set();
  for (const file of walkSourceFiles(SRC_DIR)) {
    const content = fs.readFileSync(file, "utf8");
    const rel = path.relative(SRC_DIR, file).split(path.sep).join("/");
    for (const m of content.matchAll(/\bt\(\s*"([A-Za-z0-9_.]+)"/g)) {
      usedStaticKeys.add(m[1]);
    }
    if (!rel.startsWith("i18n/")) {
      content.split(/\r?\n/).forEach((line, i) => {
        const st = line.trim();
        if (
          st.startsWith("//") ||
          st.startsWith("/*") ||
          st.startsWith("*") ||
          st.startsWith("{/*") ||
          st.includes(".includes(")
        ) {
          return;
        }
        if (CJK_RE.test(st)) {
          console.error(`[UI CJK] ${rel}:${i + 1}: ${st}`);
          errors++;
        }
      });
    }
  }

  for (const key of usedStaticKeys) {
    if (!masterKeys.has(key)) {
      console.error(`[t()] Referenced key "${key}" does not exist in ${MASTER_CODE}.json`);
      errors++;
    }
  }

  if (errors > 0) {
    console.error(`i18n check failed with ${errors} error(s).`);
    process.exit(1);
  }
  console.log(
    `i18n check OK: ${files.length} locale(s) (${files.map((f) => f.replace(/\.json$/, "")).join(", ")}), ${masterKeys.size} keys, ${usedStaticKeys.size} static calls, 0 errors.`
  );
}

function runInit(args) {
  const code = (args[0] || "").trim();
  if (!code || !/^[A-Za-z]{2,3}(-[A-Za-z0-9]{2,8})*$/.test(code)) {
    console.error(
      "Usage: node scripts/i18n.mjs init <bcp47-code> [--name \"Japanese\"] [--native \"日本語\"] [--android \"ja-JP\"] [--dir ltr|rtl] [--fallback en]"
    );
    process.exit(1);
  }
  const opts = {};
  for (let i = 1; i < args.length; i++) {
    if (args[i].startsWith("--") && i + 1 < args.length) {
      opts[args[i].slice(2)] = args[i + 1];
      i++;
    }
  }
  const outPath = path.join(LOCALES_DIR, `${code}.json`);
  if (fs.existsSync(outPath)) {
    console.error(`Locale file already exists: ${outPath}`);
    process.exit(1);
  }
  const master = JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${MASTER_CODE}.json`), "utf8")
  );
  const next = {
    _meta: {
      code,
      name: opts.name || code,
      nativeName: opts.native || opts.name || code,
      androidLocale: opts.android || code,
      dir: opts.dir === "rtl" ? "rtl" : "ltr",
      ...(opts.fallback ? { fallback: opts.fallback } : {}),
      templateVersion: master._meta?.templateVersion ?? 1,
      notes: `Translated from ${MASTER_CODE}.json. Keep {placeholder} tokens intact.`,
    },
    ...Object.fromEntries(Object.entries(master).filter(([k]) => k !== "_meta")),
  };
  fs.writeFileSync(outPath, `${JSON.stringify(next, null, 2)}\n`, "utf8");
  console.log(`Created new locale template: ${path.relative(process.cwd(), outPath)}`);
}

const [, , cmd, ...rest] = process.argv;
if (cmd === "check") {
  runCheck();
} else if (cmd === "init") {
  runInit(rest);
} else {
  console.error("Usage: node scripts/i18n.mjs <check|init> ...");
  process.exit(1);
}
