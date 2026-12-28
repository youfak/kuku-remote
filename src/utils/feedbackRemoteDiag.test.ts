import {
  composeCombinedFeedbackDiagnosticLog,
  extractRemoteDiagSummaryFromZipBytes,
  formatRemoteHostDiagErrorKey,
} from "./feedbackRemoteDiag.ts";

interface NodeTestApi {
  (name: string, fn: () => void | Promise<void>): Promise<void>;
}
interface NodeAssertStrict {
  equal<T>(actual: T, expected: T, message?: string): void;
  deepEqual<T>(actual: T, expected: T, message?: string): void;
  ok(value: unknown, message?: string): void;
  rejects(fn: () => Promise<unknown>, error?: RegExp): Promise<void>;
}
interface NodeZlib {
  deflateRawSync(buf: Uint8Array): Uint8Array;
  crc32(buf: Uint8Array): number;
}

const NODE_TEST_SPEC: string = "node:test";
const NODE_ASSERT_SPEC: string = "node:assert/strict";
const NODE_ZLIB_SPEC: string = "node:zlib";

const { test } = (await import(NODE_TEST_SPEC)) as { test: NodeTestApi };
const assert = ((await import(NODE_ASSERT_SPEC)) as { default: NodeAssertStrict }).default;
const zlib = (await import(NODE_ZLIB_SPEC)) as NodeZlib;

function buildTestZip(entries: Array<[string, Uint8Array]>): Uint8Array {
  const enc = new TextEncoder();
  const localParts: Uint8Array[] = [];
  const cdParts: Uint8Array[] = [];
  let offset = 0;

  const pushU16 = (arr: Uint8Array, pos: number, v: number) => {
    arr[pos] = v & 0xff;
    arr[pos + 1] = (v >>> 8) & 0xff;
  };
  const pushU32 = (arr: Uint8Array, pos: number, v: number) => {
    arr[pos] = v & 0xff;
    arr[pos + 1] = (v >>> 8) & 0xff;
    arr[pos + 2] = (v >>> 16) & 0xff;
    arr[pos + 3] = (v >>> 24) & 0xff;
  };

  for (const [name, data] of entries) {
    const nameBytes = enc.encode(name);
    const comp = new Uint8Array(zlib.deflateRawSync(data));
    const crc = zlib.crc32(data) >>> 0;

    const lfh = new Uint8Array(30 + nameBytes.length);
    pushU32(lfh, 0, 0x04034b50);
    pushU16(lfh, 4, 20);
    pushU16(lfh, 6, 0x0800);
    pushU16(lfh, 8, 8);
    pushU32(lfh, 14, crc);
    pushU32(lfh, 18, comp.length);
    pushU32(lfh, 22, data.length);
    pushU16(lfh, 26, nameBytes.length);
    lfh.set(nameBytes, 30);

    const cdh = new Uint8Array(46 + nameBytes.length);
    pushU32(cdh, 0, 0x02014b50);
    pushU16(cdh, 4, 20);
    pushU16(cdh, 6, 20);
    pushU16(cdh, 8, 0x0800);
    pushU16(cdh, 10, 8);
    pushU32(cdh, 16, crc);
    pushU32(cdh, 20, comp.length);
    pushU32(cdh, 24, data.length);
    pushU16(cdh, 28, nameBytes.length);
    pushU32(cdh, 42, offset);
    cdh.set(nameBytes, 46);

    localParts.push(lfh, comp);
    cdParts.push(cdh);
    offset += lfh.length + comp.length;
  }

  const cdSize = cdParts.reduce((s, p) => s + p.length, 0);
  const eocd = new Uint8Array(22);
  pushU32(eocd, 0, 0x06054b50);
  pushU16(eocd, 8, entries.length);
  pushU16(eocd, 10, entries.length);
  pushU32(eocd, 12, cdSize);
  pushU32(eocd, 16, offset);

  const total = offset + cdSize + eocd.length;
  const out = new Uint8Array(total);
  let pos = 0;
  for (const p of [...localParts, ...cdParts, eocd]) {
    out.set(p, pos);
    pos += p.length;
  }
  return out;
}

test("composeCombinedFeedbackDiagnosticLog handles empty, single, and oversized dual logs", () => {
  assert.deepEqual(composeCombinedFeedbackDiagnosticLog({}), {
    diagnosticLog: null,
    includedLocal: false,
    includedRemote: false,
  });

  const localOnly = composeCombinedFeedbackDiagnosticLog({
    localLogText: "local-line-1",
  });
  assert.equal(localOnly.includedLocal, true);
  assert.equal(localOnly.includedRemote, false);
  assert.equal(localOnly.diagnosticLog, "local-line-1");

  const summary = {
    host_id: "host-a",
    host_version: "0.1.9.032",
    host_os: "linux",
    host_arch: "x86_64",
    total_lines: 120,
    warn_error_count: 3,
    log_text: "REMOTE_TAIL_MARKER",
  };
  const remoteOnly = composeCombinedFeedbackDiagnosticLog({
    remoteHostName: "Dev Linux",
    remoteSummary: summary,
  });
  assert.equal(remoteOnly.includedLocal, false);
  assert.equal(remoteOnly.includedRemote, true);
  assert.ok(remoteOnly.diagnosticLog?.includes("Dev Linux"));
  assert.ok(remoteOnly.diagnosticLog?.includes("REMOTE_TAIL_MARKER"));

  const bigLocal = "L".repeat(55_000) + "_LOCAL_END";
  const bigRemote = "R".repeat(40_000) + "_REMOTE_END";
  const dual = composeCombinedFeedbackDiagnosticLog({
    localLogText: bigLocal,
    remoteHostName: "BigHost",
    remoteSummary: { ...summary, log_text: bigRemote },
  });
  assert.equal(dual.includedLocal, true);
  assert.equal(dual.includedRemote, true);
  assert.ok(dual.diagnosticLog !== null);
  assert.ok(dual.diagnosticLog!.length <= 60_000);
  assert.ok(dual.diagnosticLog!.includes("_LOCAL_END"));
  assert.ok(dual.diagnosticLog!.includes("=== Remote Host Diagnostic Summary"));
  assert.ok(dual.diagnosticLog!.includes("_REMOTE_END"));
});

test("formatRemoteHostDiagErrorKey classifies disabled, unsupported, and generic errors", () => {
  assert.equal(formatRemoteHostDiagErrorKey("remote_log_export_disabled: denied"), "disabled");
  assert.equal(formatRemoteHostDiagErrorKey("remote_diag_export_unsupported"), "unsupported");
  assert.equal(formatRemoteHostDiagErrorKey("Unknown command foo"), "unsupported");
  assert.equal(formatRemoteHostDiagErrorKey("network timeout"), "failed");
});

test("extractRemoteDiagSummaryFromZipBytes parses deflate PKZIP and caps tail lines", async () => {
  const enc = new TextEncoder();
  const lines: string[] = [];
  for (let i = 1; i <= 35; i += 1) {
    lines.push(`2026-12-22T10:00:${String(i).padStart(2, "0")}Z [INFO] entry-${i}`);
  }
  lines.push("2026-12-22T10:01:00Z [WARN] sample-warning");
  const zip = buildTestZip([
    [
      "environment.json",
      enc.encode(
        JSON.stringify({
          version: "0.1.9.032",
          os: "linux",
          arch: "x86_64",
          total_lines: 36,
          warn_error_count: 1,
        })
      ),
    ],
    ["diagnostic.log", enc.encode(lines.join("\n"))],
    ["ignored.bin", enc.encode("should-be-skipped")],
  ]);

  const parsed = await extractRemoteDiagSummaryFromZipBytes(
    "host-1",
    { host_version: "0.1.9.032", host_os: "linux", host_arch: "x86_64" },
    zip,
    20
  );
  assert.equal(parsed.host_id, "host-1");
  assert.equal(parsed.total_lines, 36);
  assert.equal(parsed.warn_error_count, 1);
  assert.equal(parsed.log_text.split("\n").length, 20);
  assert.ok(!parsed.log_text.includes("entry-1\n"));
  assert.ok(parsed.log_text.includes("sample-warning"));

  await assert.rejects(
    () => extractRemoteDiagSummaryFromZipBytes("bad", {}, enc.encode("not-zip"), 20),
    /diag_export_invalid_zip/
  );
});

test("extractRemoteDiagSummaryFromZipBytes includes prelogin-diag-tail.log", async () => {
  const enc = new TextEncoder();
  const combinedZip = buildTestZip([
    ["diagnostic.log", enc.encode("2026-12-24T10:00:00Z [INFO] main-line")],
    [
      "prelogin-diag-tail.log",
      enc.encode("2026-12-24T10:00:01Z [WARN] active_crtcs=0 card0 driver=nvidia-drm"),
    ],
  ]);
  const combined = await extractRemoteDiagSummaryFromZipBytes(
    "host-prelogin",
    { host_version: "0.1.9.040", host_os: "linux", host_arch: "x86_64" },
    combinedZip,
    20
  );
  assert.ok(combined.log_text.includes("main-line"));
  assert.ok(combined.log_text.includes("=== prelogin-diag-tail.log ==="));
  assert.ok(combined.log_text.includes("active_crtcs=0 card0 driver=nvidia-drm"));

  const preloginOnlyZip = buildTestZip([
    ["prelogin-diag-tail.log", enc.encode("2026-12-24T10:00:02Z [WARN] only-prelogin")],
  ]);
  const preloginOnly = await extractRemoteDiagSummaryFromZipBytes(
    "host-prelogin-only",
    { host_version: "0.1.9.040", host_os: "linux", host_arch: "x86_64" },
    preloginOnlyZip,
    20
  );
  assert.ok(preloginOnly.log_text.includes("only-prelogin"));
  assert.ok(!preloginOnly.log_text.includes("=== prelogin-diag-tail.log ==="));
});
