interface NodeTestApi {
  describe(name: string, fn: () => void | Promise<void>): Promise<void>;
  it(name: string, fn: () => void | Promise<void>): Promise<void>;
}

interface NodeAssertStrict {
  equal<T>(actual: T, expected: T, message?: string): void;
  ok(value: unknown, message?: string): asserts value;
}

const NODE_TEST_SPEC: string = "node:test";
const NODE_ASSERT_SPEC: string = "node:assert/strict";

const { describe, it }: NodeTestApi = (await import(NODE_TEST_SPEC)) as NodeTestApi;
const assert: NodeAssertStrict = (
  (await import(NODE_ASSERT_SPEC)) as { default: NodeAssertStrict }
).default;

import { CrispFrameRenderer } from "./crispCanvas.ts";

interface GlObj {
  readonly kind: string;
  readonly id: number;
}

interface MockGlRecorder {
  gl: WebGL2RenderingContext;
  createdFramebuffers: GlObj[];
  createdTextures: GlObj[];
  r8uiUploads: Array<{ tex: GlObj | null; width: number; height: number }>;
  getCheckFboCalls(): number;
  getR8uiSubImageUploads(): number;
  draws: Array<{
    fbo: GlObj | null;
    program: GlObj | null;
    unit0Tex: GlObj | null;
    unit1Tex: GlObj | null;
    r8uiInitBeforeDraw: boolean;
  }>;
  subImageUploads: Array<{ tex: GlObj | null; x: number; y: number; w: number; h: number }>;
  getActiveScreenTex(): GlObj | null;
  getCanvasTex(): GlObj | null;
}

function createMockWebGL2(): MockGlRecorder {
  let nextId = 1;
  let activeUnit = 0;
  const boundTexByUnit = new Map<number, GlObj | null>();
  let boundFbo: GlObj | null = null;
  let boundProgram: GlObj | null = null;
  const createdFramebuffers: GlObj[] = [];
  const createdTextures: GlObj[] = [];
  const r8uiUploads: Array<{ tex: GlObj | null; width: number; height: number }> = [];
  const draws: MockGlRecorder["draws"] = [];
  const subImageUploads: MockGlRecorder["subImageUploads"] = [];
  const r8uiInitializedTextures = new Set<number>();
  let checkFboCalls = 0;
  let r8uiSubImageUploads = 0;

  const GL = {
    TEXTURE_2D: 0x0de1,
    TEXTURE0: 0x84c0,
    TEXTURE1: 0x84c1,
    RGBA: 0x1908,
    UNSIGNED_BYTE: 0x1401,
    R8UI: 0x8232,
    RED_INTEGER: 0x8d94,
    ARRAY_BUFFER: 0x8892,
    STATIC_DRAW: 0x88e4,
    FLOAT: 0x1406,
    TRIANGLE_STRIP: 0x0005,
    VERTEX_SHADER: 0x8b31,
    FRAGMENT_SHADER: 0x8b30,
    COMPILE_STATUS: 0x8b81,
    LINK_STATUS: 0x8b82,
    NEAREST: 0x2600,
    LINEAR: 0x2601,
    CLAMP_TO_EDGE: 0x812f,
    TEXTURE_MIN_FILTER: 0x2801,
    TEXTURE_MAG_FILTER: 0x2800,
    TEXTURE_WRAP_S: 0x2802,
    TEXTURE_WRAP_T: 0x2803,
    UNPACK_ALIGNMENT: 0x0cf5,
    FRAMEBUFFER: 0x8d40,
    READ_FRAMEBUFFER: 0x8ca8,
    DRAW_FRAMEBUFFER: 0x8ca9,
    COLOR_ATTACHMENT0: 0x8ce0,
    FRAMEBUFFER_COMPLETE: 0x8cd5,
    COLOR_BUFFER_BIT: 0x4000,
    MAX_RENDERBUFFER_SIZE: 0x84e8,
    MAX_TEXTURE_SIZE: 0x0d33,
  };

  const glObj = {
    ...GL,
    isContextLost: () => false,
    getExtension: () => null,
    getParameter: () => 4096,
    createShader: (t: number): GlObj => ({ kind: `shader:${t}`, id: nextId++ }),
    shaderSource: () => {},
    compileShader: () => {},
    getShaderParameter: () => true,
    deleteShader: () => {},
    createProgram: (): GlObj => ({ kind: "program", id: nextId++ }),
    attachShader: () => {},
    bindAttribLocation: () => {},
    linkProgram: () => {},
    getProgramParameter: () => true,
    deleteProgram: () => {},
    useProgram: (p: GlObj | null) => {
      boundProgram = p;
    },
    getUniformLocation: (_p: GlObj, name: string) => ({ name }),
    getAttribLocation: () => 0,
    createBuffer: (): GlObj => ({ kind: "buffer", id: nextId++ }),
    bindBuffer: () => {},
    bufferData: () => {},
    enableVertexAttribArray: () => {},
    vertexAttribPointer: () => {},
    createTexture: (): GlObj => {
      const obj = { kind: "texture", id: nextId++ };
      createdTextures.push(obj);
      return obj;
    },
    bindTexture: (_target: number, tex: GlObj | null) => {
      boundTexByUnit.set(activeUnit, tex);
    },
    activeTexture: (unit: number) => {
      activeUnit = unit - GL.TEXTURE0;
    },
    texParameteri: () => {},
    pixelStorei: () => {},
    texImage2D: (...args: unknown[]) => {
      const internalFormat = args[2];
      const tex = boundTexByUnit.get(activeUnit) ?? null;
      if (internalFormat === GL.R8UI) {
        const w = Number(args[3] ?? 0);
        const h = Number(args[4] ?? 0);
        r8uiUploads.push({ tex, width: w, height: h });
        if (tex) r8uiInitializedTextures.add(tex.id);
      }
    },
    texSubImage2D: (...args: unknown[]) => {
      const tex = boundTexByUnit.get(activeUnit) ?? null;
      if (tex && r8uiInitializedTextures.has(tex.id)) {
        r8uiSubImageUploads++;
      }
      const x = Number(args[2] ?? 0);
      const y = Number(args[3] ?? 0);
      const w = Number(args[4] ?? 0);
      const h = Number(args[5] ?? 0);
      subImageUploads.push({ tex, x, y, w, h });
    },
    createFramebuffer: (): GlObj => {
      const obj = { kind: "fbo", id: nextId++ };
      createdFramebuffers.push(obj);
      return obj;
    },
    bindFramebuffer: (target: number, fbo: GlObj | null) => {
      if (target === GL.FRAMEBUFFER || target === GL.DRAW_FRAMEBUFFER) {
        boundFbo = fbo;
      }
    },
    framebufferTexture2D: () => {},
    checkFramebufferStatus: () => {
      checkFboCalls++;
      return GL.FRAMEBUFFER_COMPLETE;
    },
    blitFramebuffer: () => {},
    deleteFramebuffer: () => {},
    deleteTexture: () => {},
    deleteBuffer: () => {},
    viewport: () => {},
    uniform1i: () => {},
    uniform1f: () => {},
    uniform1ui: () => {},
    uniform2f: () => {},
    uniform2ui: () => {},
    clearColor: () => {},
    clear: () => {},
    drawArrays: () => {
      const unit0Tex = boundTexByUnit.get(0) ?? null;
      const unit1Tex = boundTexByUnit.get(1) ?? null;
      draws.push({
        fbo: boundFbo,
        program: boundProgram,
        unit0Tex,
        unit1Tex,
        r8uiInitBeforeDraw: unit1Tex !== null && r8uiInitializedTextures.has(unit1Tex.id),
      });
    },
  };

  return {
    gl: glObj as unknown as WebGL2RenderingContext,
    createdFramebuffers,
    createdTextures,
    r8uiUploads,
    getCheckFboCalls: () => checkFboCalls,
    getR8uiSubImageUploads: () => r8uiSubImageUploads,
    draws,
    subImageUploads,
    getActiveScreenTex: () => boundTexByUnit.get(0) ?? null,
    getCanvasTex: () => createdTextures[0] ?? null,
  };
}

function createMockCanvas(gl: WebGL2RenderingContext): HTMLCanvasElement {
  const listeners = new Map<string, Array<(e: unknown) => void>>();
  return {
    width: 128,
    height: 128,
    dataset: {},
    style: { width: "128px", height: "128px" },
    getBoundingClientRect: () => ({ width: 128, height: 128 }),
    getContext: (id: string) => (id === "webgl2" ? gl : null),
    addEventListener: (name: string, fn: (e: unknown) => void) => {
      const list = listeners.get(name) ?? [];
      list.push(fn);
      listeners.set(name, list);
    },
    removeEventListener: (name: string, fn: (e: unknown) => void) => {
      const list = listeners.get(name) ?? [];
      listeners.set(
        name,
        list.filter((f) => f !== fn)
      );
    },
  } as unknown as HTMLCanvasElement;
}

function createMockVideoFrame(w: number, h: number): VideoFrame {
  return {
    displayWidth: w,
    displayHeight: h,
    codedWidth: w,
    codedHeight: h,
    close: () => {},
  } as unknown as VideoFrame;
}

void describe("CrispFrameRenderer KuKu-GFX hybrid compositor", () => {
  void it("has zero FBO/R8UI/hybrid overhead when OFF by default", () => {
    const rec = createMockWebGL2();
    const canvas = createMockCanvas(rec.gl);
    const renderer = new CrispFrameRenderer(canvas, false);
    assert.equal(renderer.isHybridGfxEnabled(), false);

    renderer.renderVideoFrame(createMockVideoFrame(128, 64), true, 128, 64, 1, null);
    assert.equal(rec.createdFramebuffers.length, 0, "OFF mode must not create FBO");
    assert.equal(rec.r8uiUploads.length, 0, "OFF mode must not upload R8UI mask");
    assert.equal(rec.draws.length, 1, "OFF mode performs direct single-pass draw");
    assert.equal(rec.draws[0].fbo, null, "OFF mode renders directly to default framebuffer");
    renderer.dispose();
  });

  void it("initializes R8UI before FBO draw, rebinds CanvasTex on screen draw, applies patches, and trips circuit breaker on corrupt tile", () => {
    const rec = createMockWebGL2();
    const canvas = createMockCanvas(rec.gl);
    const renderer = new CrispFrameRenderer(canvas, false);

    // Classic frame before hot-enabling mid-session
    renderer.renderVideoFrame(createMockVideoFrame(128, 64), true, 128, 64, 1, null);
    assert.equal(rec.createdFramebuffers.length, 0);

    let trippedReason = "";
    renderer.setHybridGfxEnabled(true, (r) => {
      trippedReason = r;
    });
    // Idempotent second call must keep circuit breaker callback & state
    renderer.setHybridGfxEnabled(true);
    assert.equal(renderer.isHybridGfxEnabled(), true);

    // Mid-session hot-enable seeds resident 128x64 canvas immediately so patches apply before next KF
    const solidTile = new Uint8Array([0b00_000_0_0_1, 10, 200, 30]); // 64x64 solid opaque
    const appliedSeeded = renderer.applyHybridTilePatchBatch({
      sourceId: 0,
      refFrameSeq: 1,
      canvasW: 128,
      canvasH: 64,
      moveRects: [],
      patches: [{ gridX: 0, gridY: 0, payload: solidTile }],
    });
    assert.equal(appliedSeeded, true, "seeded mid-session tile patch should apply immediately");
    assert.equal(renderer.getHybridSharpCoveragePct(), 50);

    // Render hybrid keyframe (initializes R8UI 1x1 maskTex before FBO draw)
    rec.draws.length = 0;
    renderer.renderVideoFrame(createMockVideoFrame(128, 64), true, 128, 64, 2, {
      colorFlags: 0,
      isKeyframe: true,
      gridCols: 2,
      dirtyTileBitmap: new Uint8Array([0b11]),
    });
    assert.ok(rec.r8uiUploads.length >= 1, "maskTex R8UI must be initialized before FBO draw");
    assert.equal(rec.draws.length, 2, "hybrid frame draws to FBO then presents CanvasTex");
    assert.ok(rec.draws[0].fbo !== null, "first draw writes into CanvasTex FBO");
    assert.equal(rec.draws[0].r8uiInitBeforeDraw, true, "u_mask must be R8UI-complete before draw");
    assert.equal(rec.draws[1].fbo, null, "second draw presents to screen framebuffer");
    assert.equal(
      rec.draws[1].unit0Tex?.id,
      rec.getCanvasTex()?.id,
      "TEXTURE0 must be rebound to CanvasTex (not stageTex) before screen draw"
    );

    // Apply lossless tile patch on top of keyframe 2 (50% sharp coverage)
    rec.subImageUploads.length = 0;
    const applied = renderer.applyHybridTilePatchBatch({
      sourceId: 0,
      refFrameSeq: 2,
      canvasW: 128,
      canvasH: 64,
      moveRects: [],
      patches: [{ gridX: 1, gridY: 0, payload: solidTile }],
    });
    assert.equal(applied, true);
    assert.equal(renderer.getHybridSharpCoveragePct(), 50);
    assert.equal(rec.subImageUploads.length, 1);
    assert.equal(
      rec.subImageUploads[0].tex?.id,
      rec.getCanvasTex()?.id,
      "tile texSubImage2D must target CanvasTex"
    );

    // Corrupt tile triggers automatic circuit breaker back to ClassicVideo
    const okCorrupt = renderer.applyHybridTilePatchBatch({
      sourceId: 0,
      refFrameSeq: 2,
      canvasW: 128,
      canvasH: 64,
      moveRects: [],
      patches: [{ gridX: 0, gridY: 0, payload: new Uint8Array([0b11_000_0_0_1]) }],
    });
    assert.equal(okCorrupt, false);
    assert.equal(trippedReason, "decode_error");
    assert.equal(renderer.isHybridGfxEnabled(), false);

    // Subsequent frame reverts to direct single-pass ClassicVideo
    rec.draws.length = 0;
    renderer.renderVideoFrame(createMockVideoFrame(128, 64), true, 128, 64, 3, null);
    assert.equal(rec.draws.length, 1);
    assert.equal(rec.draws[0].fbo, null);
    renderer.dispose();
  });

  void it("bootstraps PureTileLite Frame 0 without prior VideoFrame and presents CanvasTex", () => {
    const rec = createMockWebGL2();
    const canvas = createMockCanvas(rec.gl);
    const renderer = new CrispFrameRenderer(canvas, false);
    renderer.setHybridGfxEnabled(true);

    const solidTile = new Uint8Array([0b00_000_0_0_1, 12, 160, 240]);
    const ok = renderer.applyHybridTilePatchBatch({
      sourceId: 0,
      refFrameSeq: 1,
      canvasW: 128,
      canvasH: 64,
      moveRects: [],
      patches: [{ gridX: 0, gridY: 0, payload: solidTile }],
    });
    assert.equal(ok, true, "PureTileLite Frame 0 must auto-bootstrap WebGL2 CanvasTex");
    assert.ok(rec.createdFramebuffers.length >= 1, "Frame 0 must create hybrid FBO to clear CanvasTex");
    assert.ok(rec.r8uiUploads.length >= 1, "Frame 0 must initialize R8UI mask texture");
    assert.equal(rec.subImageUploads.length, 1);
    assert.equal(rec.subImageUploads[0].tex?.id, rec.getCanvasTex()?.id);
    assert.equal(renderer.getHybridSharpCoveragePct(), 50);
    assert.equal(rec.draws.length, 1);
    assert.equal(rec.draws[0].fbo, null);
    assert.equal(rec.draws[0].unit0Tex?.id, rec.getCanvasTex()?.id);
    renderer.dispose();
  });

  void it("coalesces 4 adjacent WebGL2 tiles into a single horizontal row-strip texSubImage2D upload", () => {
    const rec = createMockWebGL2();
    const canvas = createMockCanvas(rec.gl);
    const renderer = new CrispFrameRenderer(canvas, false);
    renderer.setHybridGfxEnabled(true);

    const solidA = new Uint8Array([0b00_000_0_0_1, 10, 20, 30]);
    const solidB = new Uint8Array([0b00_000_0_0_1, 40, 50, 60]);
    const ok = renderer.applyHybridTilePatchBatch({
      sourceId: 0,
      refFrameSeq: 1,
      canvasW: 256,
      canvasH: 64,
      moveRects: [],
      patches: [
        { gridX: 3, gridY: 0, payload: solidB },
        { gridX: 1, gridY: 0, payload: solidB },
        { gridX: 0, gridY: 0, payload: solidA },
        { gridX: 2, gridY: 0, payload: solidA },
      ],
    });
    assert.equal(ok, true);
    assert.equal(renderer.getHybridSharpCoveragePct(), 100);
    assert.equal(
      rec.subImageUploads.length,
      1,
      "4 adjacent tiles in the same row must coalesce into 1 texSubImage2D call"
    );
    assert.equal(rec.subImageUploads[0].x, 0);
    assert.equal(rec.subImageUploads[0].y, 0);
    assert.equal(rec.subImageUploads[0].w, 256);
    assert.equal(rec.subImageUploads[0].h, 64);
    renderer.dispose();
  });

  void it("bootstraps Direct-2D PureTileLite Frame 0, coalesces row-strip putImageData, and presents to screen", () => {
    const g = globalThis as unknown as { document?: unknown };
    const origDoc = g.document;
    const putCalls: Array<{ x: number; y: number; w: number; h: number }> = [];
    const fillRectCalls: Array<{ x: number; y: number; w: number; h: number; fillStyle: string }> = [];
    const screenDraws: number[] = [];

    const makeMock2dCtx = (isScreen: boolean) => ({
      fillStyle: "",
      imageSmoothingEnabled: true,
      imageSmoothingQuality: "high",
      fillRect(x: number, y: number, w: number, h: number) {
        if (!isScreen) {
          fillRectCalls.push({ x, y, w, h, fillStyle: String(this.fillStyle) });
        }
      },
      createImageData: (w: number, h: number) => ({
        width: w,
        height: h,
        data: new Uint8ClampedArray(w * h * 4),
      }),
      putImageData: (_img: unknown, dx: number, dy: number, _sx: number, _sy: number, sw: number, sh: number) => {
        putCalls.push({ x: dx, y: dy, w: sw, h: sh });
      },
      drawImage: () => {
        if (isScreen) screenDraws.push(1);
      },
    });

    const screenCtx = makeMock2dCtx(true);
    const offCtx = makeMock2dCtx(false);
    g.document = {
      createElement: () => ({
        width: 0,
        height: 0,
        getContext: () => offCtx,
      }),
    };

    try {
      const canvas = {
        width: 128,
        height: 64,
        dataset: {},
        style: { width: "128px", height: "64px" },
        getBoundingClientRect: () => ({ width: 128, height: 64 }),
        getContext: (id: string) => (id === "2d" ? screenCtx : null),
        addEventListener: () => {},
        removeEventListener: () => {},
      } as unknown as HTMLCanvasElement;

      const renderer = new CrispFrameRenderer(canvas, true);
      renderer.setHybridGfxEnabled(true);

      // 1) Coalesced non-solid BiLevel tiles -> 1 row-strip putImageData upload.
      const bilevel = new Uint8Array(1 + 6 + 512);
      bilevel[0] = 0b00_001_0_0_1; // BiLevel opaque 64x64 uncompressed
      bilevel[1] = 20; bilevel[2] = 40; bilevel[3] = 60;
      bilevel[4] = 200; bilevel[5] = 210; bilevel[6] = 220;
      const ok = renderer.applyHybridTilePatchBatch({
        sourceId: 0,
        refFrameSeq: 1,
        canvasW: 128,
        canvasH: 64,
        moveRects: [],
        patches: [
          { gridX: 1, gridY: 0, payload: bilevel },
          { gridX: 0, gridY: 0, payload: bilevel },
        ],
      });
      assert.equal(ok, true, "Direct-2D PureTileLite Frame 0 must bootstrap cleanly");
      assert.equal(putCalls.length, 1, "2 adjacent BiLevel tiles must coalesce into 1 putImageData call");
      assert.equal(putCalls[0].w, 128);
      assert.equal(putCalls[0].h, 64);
      assert.equal(screenDraws.length, 1, "Direct-2D Frame 0 must lazily acquire ctx2d and present");
      assert.equal(renderer.getHybridSharpCoveragePct(), 100);

      // 2) Coalesced same-color Solid tiles -> 1 GPU fillRect call, 0 putImageData calls!
      putCalls.length = 0;
      fillRectCalls.length = 0;
      const solidTile = new Uint8Array([0b00_000_0_0_1, 200, 100, 50]);
      const okSolid = renderer.applyHybridTilePatchBatch({
        sourceId: 0,
        refFrameSeq: 2,
        canvasW: 128,
        canvasH: 64,
        moveRects: [],
        patches: [
          { gridX: 1, gridY: 0, payload: solidTile },
          { gridX: 0, gridY: 0, payload: solidTile },
        ],
      });
      assert.equal(okSolid, true);
      assert.equal(putCalls.length, 0, "Solid tiles on Direct-2D must bypass putImageData");
      assert.equal(fillRectCalls.length, 1, "2 adjacent same-color Solid tiles must coalesce into 1 fillRect");
      const tileFill = fillRectCalls[fillRectCalls.length - 1];
      assert.equal(tileFill.x, 0);
      assert.equal(tileFill.y, 0);
      assert.equal(tileFill.w, 128);
      assert.equal(tileFill.h, 64);
      assert.equal(tileFill.fillStyle, "rgb(200,100,50)");
      renderer.dispose();
    } finally {
      g.document = origDoc;
    }
  });

  void it("resizes fresh 300x150 WebGL2 canvas backing buffer to full PureTileLite dimensions before draw", () => {
    const rec = createMockWebGL2();
    const canvas = {
      width: 300,
      height: 150,
      dataset: {},
      style: { width: "2560px", height: "1440px" },
      getBoundingClientRect: () => ({ width: 2560, height: 1440 }),
      getContext: (id: string) => (id === "webgl2" ? rec.gl : null),
      addEventListener: () => {},
      removeEventListener: () => {},
    } as unknown as HTMLCanvasElement;

    const renderer = new CrispFrameRenderer(canvas, false);
    renderer.setHybridGfxEnabled(true);

    const solidTile = new Uint8Array([0b00_000_0_0_1, 32, 64, 128]);
    const ok = renderer.applyHybridTilePatchBatch({
      sourceId: 0,
      refFrameSeq: 1,
      canvasW: 2560,
      canvasH: 1440,
      moveRects: [],
      patches: [{ gridX: 0, gridY: 0, payload: solidTile }],
    });
    assert.equal(ok, true);
    assert.equal(canvas.width, 2560, "WebGL2 canvas width must resize from default 300px before draw");
    assert.equal(canvas.height, 1440, "WebGL2 canvas height must resize from default 150px before draw");
    assert.equal(rec.draws.length, 1);
    assert.equal(rec.draws[0].unit0Tex?.id, rec.getCanvasTex()?.id);
    renderer.dispose();
  });

  void it("caches FBO attachment across steady-state frames and skips R8UI upload for full-grid motion masks", () => {
    const rec = createMockWebGL2();
    const canvas = createMockCanvas(rec.gl);
    const renderer = new CrispFrameRenderer(canvas, false);
    renderer.setHybridGfxEnabled(true);

    // Frame 1 (Keyframe): attaches FBO and runs checkFramebufferStatus once.
    renderer.renderVideoFrame(createMockVideoFrame(128, 64), true, 128, 64, 1, {
      colorFlags: 0,
      isKeyframe: true,
      gridCols: 2,
      dirtyTileBitmap: new Uint8Array([0x03]),
    });
    assert.equal(rec.getCheckFboCalls(), 1);

    // Apply sharp tile on (0,0) so coverage reaches 50%.
    const solidTile = new Uint8Array([0b00_000_0_0_1, 12, 34, 56]);
    renderer.applyHybridTilePatchBatch({
      sourceId: 0,
      refFrameSeq: 1,
      canvasW: 128,
      canvasH: 64,
      moveRects: [],
      patches: [{ gridX: 0, gridY: 0, payload: solidTile }],
    });
    assert.equal(renderer.getHybridSharpCoveragePct(), 50);

    // Frame 2 (Non-keyframe P-frame with 100% dirty bitmap: bits 0 and 1 set = 0x03):
    // Must reuse cached FBO attachment (no extra checkFramebufferStatus) and skip R8UI upload.
    const r8uiBefore = rec.getR8uiSubImageUploads();
    renderer.renderVideoFrame(createMockVideoFrame(128, 64), true, 128, 64, 2, {
      colorFlags: 0,
      isKeyframe: false,
      gridCols: 2,
      dirtyTileBitmap: new Uint8Array([0x03]),
    });
    assert.equal(rec.getCheckFboCalls(), 1, "steady-state frames must not stall on checkFramebufferStatus");
    assert.equal(rec.getR8uiSubImageUploads(), r8uiBefore, "full-grid motion mask must skip R8UI upload");
    assert.equal(renderer.getHybridSharpCoveragePct(), 0, "full-grid motion mask must clear sharp coverage");
    // Stale patch from seq 1 must be rejected after full-grid seq 2 overwrite.
    const staleOk = renderer.applyHybridTilePatchBatch({
      sourceId: 0,
      refFrameSeq: 1,
      canvasW: 128,
      canvasH: 64,
      moveRects: [],
      patches: [{ gridX: 1, gridY: 0, payload: solidTile }],
    });
    assert.equal(staleOk, false);
    renderer.dispose();
  });

  void it("does not coalesce adjacent sub-64x64 cropped tiles into a 64px-tall strip", () => {
    const rec = createMockWebGL2();
    const canvas = createMockCanvas(rec.gl);
    const renderer = new CrispFrameRenderer(canvas, false);
    renderer.setHybridGfxEnabled(true);

    renderer.renderVideoFrame(createMockVideoFrame(128, 64), true, 128, 64, 1, {
      colorFlags: 0,
      isKeyframe: true,
      gridCols: 2,
      dirtyTileBitmap: new Uint8Array([0x03]),
    });
    const canvasTex = rec.getCanvasTex();
    const beforeLen = rec.subImageUploads.length;

    // IS_64X64 = 0, Solid opaque, width = 64 (63 + 1), height = 41 (40 + 1), RGB = (20, 40, 60)
    const croppedTile = new Uint8Array([0b00_000_0_0_0, 63, 40, 20, 40, 60]);
    const ok = renderer.applyHybridTilePatchBatch({
      sourceId: 0,
      refFrameSeq: 1,
      canvasW: 128,
      canvasH: 64,
      moveRects: [],
      patches: [
        { gridX: 0, gridY: 0, payload: croppedTile },
        { gridX: 1, gridY: 0, payload: croppedTile },
      ],
    });
    assert.equal(ok, true);
    const uploads = rec.subImageUploads.slice(beforeLen).filter((u) => u.tex === canvasTex);
    assert.equal(uploads.length, 2, "sub-64x64 cropped tiles must upload separately");
    assert.equal(uploads[0].x, 0);
    assert.equal(uploads[0].y, 0);
    assert.equal(uploads[0].w, 64);
    assert.equal(uploads[0].h, 41);
    assert.equal(uploads[1].x, 64);
    assert.equal(uploads[1].y, 0);
    assert.equal(uploads[1].w, 64);
    assert.equal(uploads[1].h, 41);
    renderer.dispose();
  });

  void it("preserves static tile watermarks on Direct-2D fast-path while sharp_pct is 0", () => {
    const g = globalThis as unknown as {
      document?: unknown;
      ImageData?: new (data: Uint8ClampedArray, w: number, h: number) => unknown;
    };
    const origDoc = g.document;
    const origImageData = g.ImageData;
    const makeMock2dCtx = () => ({
      imageSmoothingEnabled: true,
      imageSmoothingQuality: "high",
      createImageData: (w: number, h: number) => ({
        data: new Uint8ClampedArray(w * h * 4),
        width: w,
        height: h,
      }),
      putImageData: () => {},
      drawImage: () => {},
    });
    const screenCtx = makeMock2dCtx();
    const offCtx = makeMock2dCtx();
    g.document = {
      createElement: () => ({
        width: 0,
        height: 0,
        getContext: () => offCtx,
      }),
    };
    try {
      const canvas = {
        width: 128,
        height: 64,
        dataset: {},
        style: { width: "128px", height: "64px" },
        getBoundingClientRect: () => ({ width: 128, height: 64 }),
        getContext: (id: string) => (id === "2d" ? screenCtx : null),
        addEventListener: () => {},
        removeEventListener: () => {},
      } as unknown as HTMLCanvasElement;

      const renderer = new CrispFrameRenderer(canvas, true);
      renderer.setHybridGfxEnabled(true);

      // Frame 1 (keyframe): seeds both tiles at watermark=1, sharpPct=0.
      renderer.renderVideoFrame(createMockVideoFrame(128, 64), true, 128, 64, 1, {
        colorFlags: 0,
        isKeyframe: true,
        gridCols: 2,
        dirtyTileBitmap: new Uint8Array([0b11]),
      });
      assert.equal(renderer.getHybridSharpCoveragePct(), 0);

      // Frame 2 (partial dirty mask touching ONLY tile (0,0) while sharpPct is still 0):
      // Direct-2D fast-path must keep tile (1,0) at watermark=1 while bumping (0,0) to 2.
      renderer.renderVideoFrame(createMockVideoFrame(128, 64), true, 128, 64, 2, {
        colorFlags: 0,
        isKeyframe: false,
        gridCols: 2,
        dirtyTileBitmap: new Uint8Array([0b01]),
      });

      const solidTile = new Uint8Array([0b00_000_0_0_1, 30, 60, 90]);
      // Concurrent patch for static tile (1,0) with refFrameSeq=1 MUST be accepted.
      const okStatic = renderer.applyHybridTilePatchBatch({
        sourceId: 0,
        refFrameSeq: 1,
        canvasW: 128,
        canvasH: 64,
        moveRects: [],
        patches: [{ gridX: 1, gridY: 0, payload: solidTile }],
      });
      assert.equal(okStatic, true);

      // Stale patch for dirty tile (0,0) with refFrameSeq=1 MUST be rejected.
      const okDirty = renderer.applyHybridTilePatchBatch({
        sourceId: 0,
        refFrameSeq: 1,
        canvasW: 128,
        canvasH: 64,
        moveRects: [],
        patches: [{ gridX: 0, gridY: 0, payload: solidTile }],
      });
      assert.equal(okDirty, false);

      const snap = renderer.takeHybridDiagSnapshot(true);
      assert.equal(snap.staleDropped, 1);
      assert.equal(snap.tilesApplied, 1);
      assert.equal(snap.sharpPct, 50);
      renderer.dispose();
    } finally {
      g.document = origDoc;
      g.ImageData = origImageData;
    }
  });

  void it("keeps native 1:1 canvas backing and disables smoothing on desktop Direct-2D hybrid mode", () => {
    const g = globalThis as unknown as {
      document?: unknown;
      navigator?: unknown;
      ImageData?: new (data: Uint8ClampedArray, w: number, h: number) => unknown;
    };
    const origDoc = g.document;
    const origNav = g.navigator;
    const origImageData = g.ImageData;
    const makeMock2dCtx = () => ({
      imageSmoothingEnabled: true,
      imageSmoothingQuality: "high",
      createImageData: (w: number, h: number) => ({
        data: new Uint8ClampedArray(w * h * 4),
        width: w,
        height: h,
      }),
      putImageData: () => {},
      drawImage: () => {},
    });
    const screenCtx = makeMock2dCtx();
    const offCtx = makeMock2dCtx();
    g.document = {
      createElement: () => ({
        width: 0,
        height: 0,
        getContext: () => offCtx,
      }),
    };
    Object.defineProperty(g, "navigator", {
      value: { userAgent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64)", platform: "Win32", maxTouchPoints: 0 },
      configurable: true,
    });
    try {
      const canvas = {
        width: 0,
        height: 0,
        dataset: {},
        style: { width: "1740px", height: "979px" },
        getBoundingClientRect: () => ({ width: 1740, height: 979 }),
        getContext: (id: string) => (id === "2d" ? screenCtx : null),
        addEventListener: () => {},
        removeEventListener: () => {},
      } as unknown as HTMLCanvasElement;

      const renderer = new CrispFrameRenderer(canvas, true);
      renderer.setHybridGfxEnabled(true);
      renderer.renderVideoFrame(createMockVideoFrame(1920, 1080), true, 1920, 1080, 1, {
        colorFlags: 0,
        isKeyframe: true,
        gridCols: 30,
        dirtyTileBitmap: new Uint8Array(4 * 17).fill(0xff),
      });

      assert.equal(canvas.width, 1920);
      assert.equal(canvas.height, 1080);
      assert.equal(screenCtx.imageSmoothingEnabled, false);
      renderer.dispose();
    } finally {
      g.document = origDoc;
      Object.defineProperty(g, "navigator", { value: origNav, configurable: true });
      g.ImageData = origImageData;
    }
  });

  void it("fills adjacent same-color Solid tiles via WebGL2 GPU FBO scissor+clear and uses UNPACK_ROW_LENGTH for cropped tiles", () => {
    const rec = createMockWebGL2();
    const scissorCalls: Array<{ x: number; y: number; w: number; h: number; r: number; g: number; b: number; a: number }> = [];
    const pixelStoreCalls: Array<{ pname: number; param: number }> = [];
    let scissorEnabled = false;
    let curClear: [number, number, number, number] = [0, 0, 0, 1];
    let curScissor = { x: 0, y: 0, w: 0, h: 0 };
    const SCISSOR_TEST = 0x0c11;
    const UNPACK_ROW_LENGTH = 0x0cf2;

    const gpuGl = rec.gl as unknown as Record<string, unknown>;
    gpuGl.SCISSOR_TEST = SCISSOR_TEST;
    gpuGl.UNPACK_ROW_LENGTH = UNPACK_ROW_LENGTH;
    gpuGl.enable = (cap: number) => {
      if (cap === SCISSOR_TEST) scissorEnabled = true;
    };
    gpuGl.disable = (cap: number) => {
      if (cap === SCISSOR_TEST) scissorEnabled = false;
    };
    gpuGl.scissor = (x: number, y: number, w: number, h: number) => {
      curScissor = { x, y, w, h };
    };
    gpuGl.clearColor = (r: number, g: number, b: number, a: number) => {
      curClear = [r, g, b, a];
    };
    gpuGl.clear = () => {
      if (scissorEnabled) {
        scissorCalls.push({
          ...curScissor,
          r: Math.round(curClear[0] * 255),
          g: Math.round(curClear[1] * 255),
          b: Math.round(curClear[2] * 255),
          a: Math.round(curClear[3] * 255),
        });
      }
    };
    gpuGl.pixelStorei = (pname: number, param: number) => {
      pixelStoreCalls.push({ pname, param });
    };

    const canvas = createMockCanvas(rec.gl);
    const renderer = new CrispFrameRenderer(canvas, false);
    renderer.setHybridGfxEnabled(true);

    const solidA = new Uint8Array([0b00_000_0_0_1, 30, 30, 30]);
    const solidB = new Uint8Array([0b00_000_0_0_1, 250, 250, 250]);
    // 256x64 canvas => 3 adjacent solidA tiles + 1 solidB tile => 2 GPU scissor clears, 0 texSubImage2D!
    const ok = renderer.applyHybridTilePatchBatch({
      sourceId: 0,
      refFrameSeq: 1,
      canvasW: 256,
      canvasH: 64,
      moveRects: [],
      patches: [
        { gridX: 0, gridY: 0, payload: solidA },
        { gridX: 1, gridY: 0, payload: solidA },
        { gridX: 2, gridY: 0, payload: solidA },
        { gridX: 3, gridY: 0, payload: solidB },
      ],
    });
    assert.equal(ok, true);
    assert.equal(rec.subImageUploads.length, 0, "Solid tiles must bypass texSubImage2D on GPU WebGL2");
    assert.equal(scissorCalls.length, 2, "3 contiguous same-color tiles must coalesce into 1 scissor clear");
    assert.equal(scissorCalls[0].x, 0);
    assert.equal(scissorCalls[0].w, 192);
    assert.equal(scissorCalls[0].r, 30);
    assert.equal(scissorCalls[1].x, 192);
    assert.equal(scissorCalls[1].w, 64);
    assert.equal(scissorCalls[1].r, 250);
    assert.equal(scissorEnabled, false, "SCISSOR_TEST must be disabled after batch");
    assert.equal(rec.draws[rec.draws.length - 1].fbo, null, "presentHybridCanvas must draw to screen FBO");

    // Right-edge clipped non-solid BiLevel tile (64x64 tile placed at x=192 on 230px canvas -> tw=38).
    // Wait: use 230x64 canvas with a BiLevel 64x64 tile at gridX=3 (x0=192, tw=38 < 64).
    const bilevel = new Uint8Array(1 + 6 + 512);
    bilevel[0] = 0b00_001_0_0_1; // BiLevel opaque 64x64 uncompressed
    bilevel[1] = 10; bilevel[2] = 20; bilevel[3] = 30;
    bilevel[4] = 200; bilevel[5] = 210; bilevel[6] = 220;
    pixelStoreCalls.length = 0;
    rec.subImageUploads.length = 0;
    const okClip = renderer.applyHybridTilePatchBatch({
      sourceId: 0,
      refFrameSeq: 2,
      canvasW: 230,
      canvasH: 64,
      moveRects: [],
      patches: [{ gridX: 3, gridY: 0, payload: bilevel }],
    });
    assert.equal(okClip, true);
    assert.equal(rec.subImageUploads.length, 1);
    assert.equal(rec.subImageUploads[0].w, 38);
    assert.equal(rec.subImageUploads[0].h, 64);
    const rowLenSet = pixelStoreCalls.filter((c) => c.pname === UNPACK_ROW_LENGTH).map((c) => c.param);
    assert.equal(rowLenSet.length, 2, "UNPACK_ROW_LENGTH must be set and reset around cropped upload");
    assert.equal(rowLenSet[0], 64);
    assert.equal(rowLenSet[1], 0);
    renderer.dispose();
  });

  void it("trips cpu_overload circuit breaker on 6 consecutive >=28ms batches, 3 >=120ms spikes, or EMA >=22ms after 12 batches", () => {
    const origNow = performance.now.bind(performance);
    let fakeNow = 0;
    let deltaMs = 0;
    (performance as { now: () => number }).now = () => fakeNow;
    const attachPresentCost = (gl: WebGL2RenderingContext) => {
      const origDrawArrays = gl.drawArrays.bind(gl);
      gl.drawArrays = (...args: Parameters<WebGL2RenderingContext["drawArrays"]>) => {
        origDrawArrays(...args);
        // Advance clock inside presentHybridCanvas() drawArrays so totalMs must include present time.
        fakeNow += deltaMs;
      };
    };

    try {
      const solidTile = (r: number) => new Uint8Array([0b00_000_0_0_1, r, 30, 30]);
      const makeBatch = (seq: number, r: number, withPatch = true) => ({
        sourceId: 0,
        refFrameSeq: seq,
        canvasW: 128,
        canvasH: 64,
        moveRects: [],
        patches: withPatch ? [{ gridX: 0, gridY: 0, payload: solidTile(r) }] : [],
      });

      // 1) Streak breaker: 5 slow (>=28ms), 1 fast (<28ms) resets streak, 0-tile batch ignored, then 6th slow trips.
      const reasons1: string[] = [];
      const rec1 = createMockWebGL2();
      attachPresentCost(rec1.gl);
      const renderer1 = new CrispFrameRenderer(createMockCanvas(rec1.gl), false);
      renderer1.setHybridGfxEnabled(true, (r) => reasons1.push(r));
      deltaMs = 30;
      for (let i = 1; i <= 5; i++) {
        assert.equal(renderer1.applyHybridTilePatchBatch(makeBatch(i, i)), true);
      }
      assert.equal(reasons1.length, 0);
      // Fast batch resets streak
      deltaMs = 5;
      assert.equal(renderer1.applyHybridTilePatchBatch(makeBatch(6, 6)), true);
      // 0-tile batch does not advance or trip
      deltaMs = 200;
      assert.equal(renderer1.applyHybridTilePatchBatch(makeBatch(7, 7, false)), false);
      assert.equal(reasons1.length, 0);
      // 5 slow batches still OK, 6th trips
      deltaMs = 30;
      for (let i = 8; i <= 12; i++) {
        assert.equal(renderer1.applyHybridTilePatchBatch(makeBatch(i, i)), true);
      }
      assert.equal(reasons1.length, 0);
      assert.equal(renderer1.applyHybridTilePatchBatch(makeBatch(13, 13)), false);
      assert.equal(reasons1.length, 1);
      assert.equal(reasons1[0], "cpu_overload");
      assert.equal(renderer1.isHybridGfxEnabled(), false);
      renderer1.dispose();

      // 2) Severe spike breaker: sliding 30s window — 3 spikes spaced >30s apart do NOT trip,
      //    while 3 spikes within 30s DO trip.
      const reasons2a: string[] = [];
      const rec2a = createMockWebGL2();
      attachPresentCost(rec2a.gl);
      const renderer2a = new CrispFrameRenderer(createMockCanvas(rec2a.gl), false);
      renderer2a.setHybridGfxEnabled(true, (r) => reasons2a.push(r));
      fakeNow = 0;
      deltaMs = 130;
      assert.equal(renderer2a.applyHybridTilePatchBatch(makeBatch(1, 1)), true);
      fakeNow += 31_000;
      assert.equal(renderer2a.applyHybridTilePatchBatch(makeBatch(2, 2)), true);
      fakeNow += 31_000;
      assert.equal(renderer2a.applyHybridTilePatchBatch(makeBatch(3, 3)), true);
      assert.equal(reasons2a.length, 0, "spikes > 30s apart must decay out of window");
      renderer2a.dispose();

      const reasons2: string[] = [];
      const rec2 = createMockWebGL2();
      attachPresentCost(rec2.gl);
      const renderer2 = new CrispFrameRenderer(createMockCanvas(rec2.gl), false);
      renderer2.setHybridGfxEnabled(true, (r) => reasons2.push(r));
      fakeNow = 0;
      deltaMs = 130;
      assert.equal(renderer2.applyHybridTilePatchBatch(makeBatch(1, 1)), true);
      deltaMs = 2;
      assert.equal(renderer2.applyHybridTilePatchBatch(makeBatch(2, 2)), true);
      deltaMs = 125;
      assert.equal(renderer2.applyHybridTilePatchBatch(makeBatch(3, 3)), true);
      deltaMs = 2;
      assert.equal(renderer2.applyHybridTilePatchBatch(makeBatch(4, 4)), true);
      assert.equal(reasons2.length, 0);
      deltaMs = 120;
      assert.equal(renderer2.applyHybridTilePatchBatch(makeBatch(5, 5)), false);
      assert.equal(reasons2.length, 1);
      assert.equal(reasons2[0], "cpu_overload");
      renderer2.dispose();

      // 3) EMA breaker: 24ms constant batches (below 28ms streak threshold) trip on batch #12.
      const reasons3: string[] = [];
      const rec3 = createMockWebGL2();
      attachPresentCost(rec3.gl);
      const renderer3 = new CrispFrameRenderer(createMockCanvas(rec3.gl), false);
      renderer3.setHybridGfxEnabled(true, (r) => reasons3.push(r));
      deltaMs = 24;
      for (let i = 1; i <= 11; i++) {
        assert.equal(renderer3.applyHybridTilePatchBatch(makeBatch(i, i)), true);
        assert.equal(reasons3.length, 0);
      }
      assert.equal(renderer3.applyHybridTilePatchBatch(makeBatch(12, 12)), false);
      assert.equal(reasons3.length, 1);
      assert.equal(reasons3[0], "cpu_overload");
      renderer3.dispose();
    } finally {
      (performance as { now: () => number }).now = origNow;
    }
  });

  void it("caps Android Canvas2D backing size to <= 2560x1440 while keeping aspect ratio and clears tile stage canvas", () => {
    const origNav = Object.getOwnPropertyDescriptor(globalThis, "navigator");
    Object.defineProperty(globalThis, "navigator", {
      configurable: true,
      value: {
        userAgent: "Mozilla/5.0 (Linux; Android 17; Pixel 10) AppleWebKit/537.36 Chrome/135.0 Mobile Safari/537.36",
        platform: "Linux armv8l",
        maxTouchPoints: 5,
      },
    });
    const origDoc = Object.getOwnPropertyDescriptor(globalThis, "document");
    const createdCanvases: Array<{ width: number; height: number }> = [];
    const makeCtx2d = () => ({
      imageSmoothingEnabled: true,
      imageSmoothingQuality: "high",
      fillStyle: "",
      fillRect: () => {},
      drawImage: () => {},
      putImageData: () => {},
      createImageData: (w: number, h: number) => ({
        width: w,
        height: h,
        data: new Uint8ClampedArray(w * h * 4),
      }),
    });
    Object.defineProperty(globalThis, "document", {
      configurable: true,
      value: {
        createElement: (tag: string) => {
          if (tag === "canvas") {
            const c = {
              width: 0,
              height: 0,
              getContext: (id: string) => (id === "2d" ? makeCtx2d() : null),
            };
            createdCanvases.push(c);
            return c;
          }
          return {};
        },
      },
    });

    try {
      const canvas = {
        width: 3840,
        height: 2160,
        dataset: { pixelated: "1" },
        style: { width: "3840px", height: "2160px" },
        getBoundingClientRect: () => ({ width: 3840, height: 2160 }),
        getContext: (id: string) => (id === "2d" ? makeCtx2d() : null),
        addEventListener: () => {},
        removeEventListener: () => {},
      } as unknown as HTMLCanvasElement;
      const renderer = new CrispFrameRenderer(canvas, true);
      renderer.setHybridGfxEnabled(true);
      // Verify backing size cap via applyHybridTilePatchBatch with a 3840x2160 frame.
      const bilevel = new Uint8Array(1 + 6 + 512);
      bilevel[0] = 0b00_001_0_0_1;
      const ok = renderer.applyHybridTilePatchBatch({
        sourceId: 0,
        refFrameSeq: 1,
        canvasW: 3840,
        canvasH: 2160,
        moveRects: [],
        patches: [{ gridX: 0, gridY: 0, payload: bilevel }],
      });
      assert.equal(ok, true);
      assert.ok(canvas.width <= 2560, `expected Android width <= 2560, got ${canvas.width}`);
      assert.ok(canvas.height <= 1440, `expected Android height <= 1440, got ${canvas.height}`);
      assert.ok(
        canvas.width * canvas.height <= 2560 * 1440,
        `expected Android area <= ${2560 * 1440}, got ${canvas.width * canvas.height}`
      );
      assert.equal(canvas.width % 2, 0, "capped width must stay even");
      assert.equal(canvas.height % 2, 0, "capped height must stay even");
      // Ensure non-offscreen tile stage canvas was allocated, then zeroed on disable.
      assert.ok(createdCanvases.length >= 2, "expected offscreen + tile stage canvas allocations");
      const stageCanvas = createdCanvases[createdCanvases.length - 1];
      assert.ok(stageCanvas.width > 0 && stageCanvas.height > 0);
      renderer.setHybridGfxEnabled(false);
      assert.equal(stageCanvas.width, 0, "hybrid2dTileStageCanvas width must be zeroed on disable");
      assert.equal(stageCanvas.height, 0, "hybrid2dTileStageCanvas height must be zeroed on disable");
      renderer.dispose();
    } finally {
      if (origNav) {
        Object.defineProperty(globalThis, "navigator", origNav);
      } else {
        delete (globalThis as { navigator?: unknown }).navigator;
      }
      if (origDoc) {
        Object.defineProperty(globalThis, "document", origDoc);
      } else {
        delete (globalThis as { document?: unknown }).document;
      }
    }
  });
});
