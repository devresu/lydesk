export interface RemoteCursorShape {
  visible: boolean;
  shapeId: number;
  dataUrl: string | null;
  hotspotX: number;
  hotspotY: number;
  width: number;
  height: number;
}

export interface RemoteCursorMove {
  xNorm: number;
  yNorm: number;
  visible: boolean;
  hotspotX: number;
  hotspotY: number;
}

interface CursorShapeCacheEntry {
  dataUrl: string;
  hotspotX: number;
  hotspotY: number;
  width: number;
  height: number;
}

/**
 * Zero-JSON binary WebSocket client connecting the React viewer `<canvas>` directly
 * to the authenticated Rust loopback stream server (`127.0.0.1:<port>?token=...`).
 *
 * Splits `onCursorMove` (high-frequency DOM transform, zero React re-render) from
 * `onCursorShape` (fires only when cursor visibility or bitmap actually changes).
 * Coalesces busy tile-JPEG batches with latest-wins drop semantics for flat low latency.
 */
export class StreamClient {
  private ws: WebSocket | null = null;
  private canvas: HTMLCanvasElement;
  private ctx: CanvasRenderingContext2D;
  private onResolution: (w: number, h: number) => void;
  private onCursorShape: (shape: RemoteCursorShape) => void;
  private onCursorMove: (move: RemoteCursorMove) => void;
  private cursorCache = new Map<number, CursorShapeCacheEntry>();
  private currentCursorShape: CursorShapeCacheEntry | null = null;
  private lastShapeKey = "";
  private closed = false;
  private decodingBusy = false;
  private pendingQueue: Array<{ isKey: boolean; tag: number; buf: ArrayBuffer }> = [];
  private frameWidth = 0;
  private frameHeight = 0;
  private static readonly MAX_PENDING_FRAMES = 24;

  // Hardware-accelerated WebCodecs H.264 VideoDecoder state (zero Blob / zero GC churn)
  private h264Decoder: VideoDecoder | null = null;
  private h264Codec = "";
  private h264Width = 0;
  private h264Height = 0;
  private awaitingH264Key = true;
  private h264Retries = 0;
  private h264Failed = false;
  private h264Seq = 0;
  private lastKeyReqAt = 0;
  private h264PendingMeta = new Map<number, { frameId: number; t0: number }>();

  constructor(
    canvas: HTMLCanvasElement,
    onResolution: (w: number, h: number) => void,
    onCursorShape: (shape: RemoteCursorShape) => void,
    onCursorMove: (move: RemoteCursorMove) => void
  ) {
    this.canvas = canvas;
    // Standard hardware-accelerated 2D canvas (avoids Chromium/WebView2 D3D11 desynchronized
    // compositor black-box tearing on Intel integrated GPUs!).
    const ctx = canvas.getContext("2d", {
      alpha: false,
      willReadFrequently: false,
    });
    if (!ctx) {
      throw new Error("Could not acquire 2D canvas context");
    }
    this.ctx = ctx;
    this.ctx.imageSmoothingEnabled = true;
    this.ctx.imageSmoothingQuality = "low";
    this.onResolution = onResolution;
    this.onCursorShape = onCursorShape;
    this.onCursorMove = onCursorMove;
  }

  connect(port: number, token: string, onOpen?: () => void): void {
    this.close();
    this.closed = false;
    const url = `ws://127.0.0.1:${port}/?token=${encodeURIComponent(token)}`;
    const ws = new WebSocket(url);
    ws.binaryType = "arraybuffer";
    ws.onopen = () => {
      onOpen?.();
    };
    ws.onmessage = (ev) => {
      if (ev.data instanceof ArrayBuffer) {
        this.handleBinary(ev.data);
      }
    };
    ws.onerror = () => {
      // Errors are surfaced via Tauri session state events
    };
    this.ws = ws;
  }

  close(): void {
    this.closed = true;
    this.pendingQueue = [];
    this.resetH264Decoder();
    if (this.ws) {
      try {
        this.ws.close();
      } catch {
        // ignore
      }
      this.ws = null;
    }
    this.cursorCache.clear();
  }

  private resetH264Decoder(): void {
    if (this.h264Decoder) {
      try {
        if (this.h264Decoder.state !== "closed") {
          this.h264Decoder.close();
        }
      } catch {
        // ignore
      }
      this.h264Decoder = null;
    }
    this.h264Codec = "";
    this.h264Width = 0;
    this.h264Height = 0;
    this.awaitingH264Key = true;
    this.h264PendingMeta.clear();
  }

  private handleH264Error(): void {
    if (this.closed || this.h264Failed) return;
    this.resetH264Decoder();
    if (this.h264Retries === 0) {
      // First error: retry once with driver-default acceleration before giving up on H.264
      this.h264Retries = 1;
      this.sendRequestKeyframe();
      return;
    }
    this.h264Failed = true;
    this.sendDisableH264();
  }

  private handleH264Packet(buffer: ArrayBuffer): void {
    if (this.closed) return;
    if (this.h264Failed || typeof VideoDecoder === "undefined" || typeof EncodedVideoChunk === "undefined") {
      if (!this.h264Failed) {
        this.h264Failed = true;
        this.sendDisableH264();
      }
      return;
    }
    const view = new DataView(buffer);
    const frameId = view.getUint32(1, true);
    const width = view.getUint16(5, true);
    const height = view.getUint16(7, true);
    const isKey = (view.getUint8(13) & 1) !== 0;
    const payload = new Uint8Array(buffer, 14);
    if (payload.byteLength === 0) return;

    if (this.awaitingH264Key && !isKey) {
      const now = performance.now();
      if (now - this.lastKeyReqAt > 350) {
        this.lastKeyReqAt = now;
        this.sendRequestKeyframe();
      }
      return;
    }

    if (isKey) {
      const codec = extractSpsCodecString(payload) ?? "avc1.64002a";
      const needReconfig =
        !this.h264Decoder ||
        this.h264Decoder.state === "closed" ||
        this.h264Codec !== codec ||
        this.h264Width !== width ||
        this.h264Height !== height;

      if (needReconfig) {
        this.resetH264Decoder();
        const accel: HardwareAcceleration =
          this.h264Retries === 0 ? "prefer-hardware" : "no-preference";
        try {
          const dec = new VideoDecoder({
            output: (frame: VideoFrame) => {
              try {
                if (!this.closed) {
                  const dw = frame.displayWidth || width;
                  const dh = frame.displayHeight || height;
                  this.ensureSize(dw, dh);
                  this.ctx.drawImage(frame, 0, 0, dw, dh);
                }
                const meta = this.h264PendingMeta.get(frame.timestamp);
                if (meta) {
                  this.h264PendingMeta.delete(frame.timestamp);
                  const decUs = Math.max(50, Math.round((performance.now() - meta.t0) * 1000));
                  this.sendFrameAck(meta.frameId, decUs);
                }
              } finally {
                frame.close();
              }
            },
            error: () => {
              this.handleH264Error();
            },
          });
          dec.configure({
            codec,
            codedWidth: width,
            codedHeight: height,
            hardwareAcceleration: accel,
            optimizeForLatency: true,
          });
          this.h264Decoder = dec;
          this.h264Codec = codec;
          this.h264Width = width;
          this.h264Height = height;
        } catch {
          this.handleH264Error();
          return;
        }
      }
      this.awaitingH264Key = false;
    }

    if (!this.h264Decoder || this.h264Decoder.state !== "configured") {
      this.awaitingH264Key = true;
      this.sendRequestKeyframe();
      return;
    }

    // Backpressure guard: if GPU decoder queue backs up deeply, jump cleanly to next IDR keyframe
    if (!isKey && this.h264Decoder.decodeQueueSize > 8) {
      this.awaitingH264Key = true;
      const now = performance.now();
      if (now - this.lastKeyReqAt > 300) {
        this.lastKeyReqAt = now;
        this.sendRequestKeyframe();
      }
      return;
    }

    const ts = ++this.h264Seq * 16_666;
    if (this.h264PendingMeta.size > 64) {
      this.h264PendingMeta.clear();
    }
    this.h264PendingMeta.set(ts, { frameId, t0: performance.now() });

    try {
      const chunk = new EncodedVideoChunk({
        type: isKey ? "key" : "delta",
        timestamp: ts,
        data: payload,
      });
      this.h264Decoder.decode(chunk);
    } catch {
      this.handleH264Error();
    }
  }

  private ensureSize(w: number, h: number): void {
    if (w > 0 && h > 0 && (this.frameWidth !== w || this.frameHeight !== h)) {
      this.frameWidth = w;
      this.frameHeight = h;
      this.canvas.width = w;
      this.canvas.height = h;
      this.onResolution(w, h);
    }
  }

  private handleBinary(buffer: ArrayBuffer): void {
    const view = new DataView(buffer);
    if (buffer.byteLength < 1) return;
    const tag = view.getUint8(0);

    if (tag === 0x04) {
      this.resetH264Decoder();
      this.pendingQueue = [];
      this.ctx.fillStyle = "#09090b";
      this.ctx.fillRect(0, 0, this.canvas.width, this.canvas.height);
      return;
    }

    if (tag === 0x05 && buffer.byteLength > 14) {
      this.handleH264Packet(buffer);
      return;
    }

    if (tag === 0x01 && buffer.byteLength > 13) {
      if (this.decodingBusy) {
        // Full JPEG keyframe safely replaces any older queued frames ahead of it!
        this.pendingQueue = [{ isKey: true, tag: 0x01, buf: buffer }];
        return;
      }
      const frameId = view.getUint32(1, true);
      const width = view.getUint16(5, true);
      const height = view.getUint16(7, true);
      void this.decodeAndDrawFullJpeg(frameId, width, height, new Uint8Array(buffer, 13));
      return;
    }

    if (tag === 0x02 && buffer.byteLength >= 18) {
      const isKey = (view.getUint8(17) & 1) !== 0;
      if (this.decodingBusy) {
        if (isKey) {
          this.pendingQueue = [{ isKey: true, tag: 0x02, buf: buffer }];
        } else if (this.pendingQueue.length >= StreamClient.MAX_PENDING_FRAMES) {
          // Never drop a middle delta silently — flush and request a healing keyframe!
          this.pendingQueue = [];
          this.sendRequestKeyframe();
        } else {
          this.pendingQueue.push({ isKey: false, tag: 0x02, buf: buffer });
        }
        return;
      }
      this.decodeAndDrawTiles(buffer);
      return;
    }

    if (tag === 0x03 && buffer.byteLength >= 11) {
      const xNorm = view.getUint16(1, true);
      const yNorm = view.getUint16(3, true);
      const visible = view.getUint8(5) !== 0;
      const shapeId = view.getUint32(6, true);
      const hasShape = view.getUint8(10) !== 0;

      if (hasShape && buffer.byteLength >= 23) {
        const w = view.getUint16(11, true);
        const h = view.getUint16(13, true);
        const hx = view.getUint16(15, true);
        const hy = view.getUint16(17, true);
        const len = view.getUint32(19, true);
        if (23 + len <= buffer.byteLength && len === w * h * 4 && w > 0 && h > 0) {
          const off = document.createElement("canvas");
          off.width = w;
          off.height = h;
          const octx = off.getContext("2d");
          if (octx) {
            const imgData = new ImageData(new Uint8ClampedArray(buffer, 23, len), w, h);
            octx.putImageData(imgData, 0, 0);
            const entry: CursorShapeCacheEntry = {
              dataUrl: off.toDataURL("image/png"),
              hotspotX: hx,
              hotspotY: hy,
              width: w,
              height: h,
            };
            if (this.cursorCache.size > 48) {
              this.cursorCache.clear();
            }
            this.cursorCache.set(shapeId, entry);
            this.currentCursorShape = entry;
          }
        }
      } else if (shapeId !== 0 && this.cursorCache.has(shapeId)) {
        this.currentCursorShape = this.cursorCache.get(shapeId)!;
      }

      const sh = shapeId !== 0 ? this.currentCursorShape : null;
      const shapeKey = `${visible ? 1 : 0}:${shapeId}:${sh ? 1 : 0}`;
      if (shapeKey !== this.lastShapeKey) {
        this.lastShapeKey = shapeKey;
        this.onCursorShape({
          visible,
          shapeId,
          dataUrl: sh?.dataUrl ?? null,
          hotspotX: sh?.hotspotX ?? 2,
          hotspotY: sh?.hotspotY ?? 2,
          width: sh?.width ?? 20,
          height: sh?.height ?? 22,
        });
      }

      // High-frequency pure DOM transform (zero React re-renders!)
      this.onCursorMove({
        xNorm,
        yNorm,
        visible,
        hotspotX: sh?.hotspotX ?? 2,
        hotspotY: sh?.hotspotY ?? 2,
      });
    }
  }

  private decodeAndDrawTiles(buffer: ArrayBuffer): void {
    const view = new DataView(buffer);
    const frameId = view.getUint32(1, true);
    const width = view.getUint16(5, true);
    const height = view.getUint16(7, true);
    const count = view.getUint32(13, true);
    this.ensureSize(width, height);
    const t0 = performance.now();
    let off = 18; // offset 17 is flags byte (bit 0 = full keyframe)
    const u8 = new Uint8Array(buffer);

    const solids: Array<[number, number, number, number, number, number, number]> = [];
    const raws: Array<[number, number, number, number, number, number]> = [];
    const jpegMeta: Array<{
      x: number;
      y: number;
      w: number;
      h: number;
      promise: Promise<ImageBitmap | null>;
    }> = [];

    for (let i = 0; i < count; i++) {
      if (off + 9 > buffer.byteLength) break;
      const x = view.getUint16(off, true);
      const y = view.getUint16(off + 2, true);
      const w = view.getUint16(off + 4, true);
      const h = view.getUint16(off + 6, true);
      const kind = view.getUint8(off + 8);
      off += 9;

      if (kind === 0) {
        if (off + 3 > buffer.byteLength) break;
        solids.push([x, y, w, h, u8[off], u8[off + 1], u8[off + 2]]);
        off += 3;
      } else if (kind === 1) {
        if (off + 4 > buffer.byteLength) break;
        const len = view.getUint32(off, true);
        off += 4;
        if (off + len > buffer.byteLength) break;
        raws.push([x, y, w, h, off, len]);
        off += len;
      } else if (kind === 2) {
        if (off + 4 > buffer.byteLength) break;
        const len = view.getUint32(off, true);
        off += 4;
        if (off + len > buffer.byteLength) break;
        const copy = u8.slice(off, off + len);
        off += len;
        const blob = new Blob([copy], { type: "image/jpeg" });
        jpegMeta.push({
          x,
          y,
          w,
          h,
          promise: createImageBitmap(blob).catch(() => null),
        });
      }
    }

    // Fast path: pure Solid/LZ4 tile delta (zero async decode, paints in <0.2 ms!)
    if (jpegMeta.length === 0) {
      for (const [x, y, w, h, r, g, b] of solids) {
        this.ctx.fillStyle = `rgb(${r},${g},${b})`;
        this.ctx.fillRect(x, y, w, h);
      }
      for (const [x, y, w, h, dOff, len] of raws) {
        if (len === w * h * 4) {
          this.ctx.putImageData(new ImageData(new Uint8ClampedArray(buffer, dOff, len), w, h), x, y);
        }
      }
      this.sendFrameAck(frameId, Math.round((performance.now() - t0) * 1000));
      return;
    }

    // Parallel multi-core strip/tile JPEG decode, painted atomically (zero tearing!)
    this.decodingBusy = true;
    void Promise.all(jpegMeta.map((j) => j.promise))
      .then((bitmaps) => {
        if (!this.closed) {
          for (const [x, y, w, h, r, g, b] of solids) {
            this.ctx.fillStyle = `rgb(${r},${g},${b})`;
            this.ctx.fillRect(x, y, w, h);
          }
          for (const [x, y, w, h, dOff, len] of raws) {
            if (len === w * h * 4) {
              this.ctx.putImageData(
                new ImageData(new Uint8ClampedArray(buffer, dOff, len), w, h),
                x,
                y
              );
            }
          }
          for (let i = 0; i < jpegMeta.length; i++) {
            const bmp = bitmaps[i];
            if (bmp) {
              const m = jpegMeta[i];
              this.ctx.drawImage(bmp, m.x, m.y, m.w, m.h);
              bmp.close();
            }
          }
        } else {
          for (const bmp of bitmaps) bmp?.close();
        }
        this.sendFrameAck(frameId, Math.round((performance.now() - t0) * 1000));
      })
      .finally(() => {
        this.decodingBusy = false;
        this.flushPending();
      });
  }

  private async decodeAndDrawFullJpeg(
    frameId: number,
    width: number,
    height: number,
    bytes: Uint8Array
  ): Promise<void> {
    this.decodingBusy = true;
    const t0 = performance.now();
    try {
      const safeBytes = new Uint8Array(bytes.byteLength);
      safeBytes.set(bytes);
      const blob = new Blob([safeBytes], { type: "image/jpeg" });
      const bmp = await createImageBitmap(blob);
      if (!this.closed) {
        this.ensureSize(width, height);
        this.ctx.drawImage(bmp, 0, 0, width, height);
      }
      bmp.close();
      this.sendFrameAck(frameId, Math.round((performance.now() - t0) * 1000));
    } catch {
      // ignore corrupted frame
    } finally {
      this.decodingBusy = false;
      this.flushPending();
    }
  }

  private flushPending(): void {
    if (this.closed || this.pendingQueue.length === 0) return;
    const next = this.pendingQueue.shift()!;
    if (next.tag === 0x01) {
      const v = new DataView(next.buf);
      const frameId = v.getUint32(1, true);
      const width = v.getUint16(5, true);
      const height = v.getUint16(7, true);
      void this.decodeAndDrawFullJpeg(frameId, width, height, new Uint8Array(next.buf, 13));
    } else if (next.tag === 0x02) {
      this.decodeAndDrawTiles(next.buf);
    }
  }

  private sendRaw(buf: ArrayBuffer): void {
    if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      this.ws.send(buf);
    }
  }

  sendRequestKeyframe(): void {
    const buf = new ArrayBuffer(1);
    new Uint8Array(buf)[0] = 0x16;
    this.sendRaw(buf);
  }

  sendDisableH264(): void {
    const buf = new ArrayBuffer(1);
    new Uint8Array(buf)[0] = 0x17;
    this.sendRaw(buf);
  }

  sendFrameAck(frameId: number, decodeUs: number): void {
    const buf = new ArrayBuffer(9);
    const v = new DataView(buf);
    v.setUint8(0, 0x15);
    v.setUint32(1, frameId, true);
    v.setUint32(5, decodeUs, true);
    this.sendRaw(buf);
  }

  sendMouseMove(xNorm: number, yNorm: number): void {
    const buf = new ArrayBuffer(5);
    const v = new DataView(buf);
    v.setUint8(0, 0x10);
    v.setUint16(1, xNorm, true);
    v.setUint16(3, yNorm, true);
    this.sendRaw(buf);
  }

  sendMouseButton(button: number, down: boolean, xNorm: number, yNorm: number): void {
    const buf = new ArrayBuffer(7);
    const v = new DataView(buf);
    v.setUint8(0, 0x11);
    v.setUint8(1, button);
    v.setUint8(2, down ? 1 : 0);
    v.setUint16(3, xNorm, true);
    v.setUint16(5, yNorm, true);
    this.sendRaw(buf);
  }

  sendWheel(deltaX: number, deltaY: number): void {
    const buf = new ArrayBuffer(5);
    const v = new DataView(buf);
    v.setUint8(0, 0x12);
    v.setInt16(1, Math.max(-32768, Math.min(32767, Math.round(deltaX))), true);
    v.setInt16(3, Math.max(-32768, Math.min(32767, Math.round(deltaY))), true);
    this.sendRaw(buf);
  }

  sendKey(vk: number, scan: number, extended: boolean, down: boolean): void {
    const buf = new ArrayBuffer(7);
    const v = new DataView(buf);
    v.setUint8(0, 0x13);
    v.setUint16(1, vk, true);
    v.setUint16(3, scan, true);
    v.setUint8(5, extended ? 1 : 0);
    v.setUint8(6, down ? 1 : 0);
    this.sendRaw(buf);
  }

  sendReleaseAll(): void {
    const buf = new ArrayBuffer(1);
    new Uint8Array(buf)[0] = 0x14;
    this.sendRaw(buf);
  }
}

/** Extracts exact WebCodecs `avc1.PPCCLL` codec string from an Annex-B H.264 SPS NAL unit. */
function extractSpsCodecString(data: Uint8Array): string | null {
  const len = data.byteLength;
  for (let i = 0; i + 4 < len; i++) {
    if (data[i] === 0 && data[i + 1] === 0) {
      let body = -1;
      if (data[i + 2] === 1) {
        body = i + 3;
      } else if (data[i + 2] === 0 && data[i + 3] === 1) {
        body = i + 4;
      }
      if (body >= 0 && body + 3 < len) {
        const nalType = data[body] & 0x1f;
        if (nalType === 7) {
          const p = data[body + 1].toString(16).padStart(2, "0");
          const c = data[body + 2].toString(16).padStart(2, "0");
          const l = data[body + 3].toString(16).padStart(2, "0");
          return `avc1.${p}${c}${l}`;
        }
        i = body;
      }
    }
  }
  return null;
}

/** Maps DOM KeyboardEvent.code to Windows Virtual-Key + extended flag. */
export function domKeyToWinVk(e: KeyboardEvent): { vk: number; extended: boolean } | null {
  const code = e.code;
  if (code.startsWith("Key") && code.length === 4) {
    return { vk: code.charCodeAt(3), extended: false };
  }
  if (code.startsWith("Digit") && code.length === 6) {
    return { vk: code.charCodeAt(5), extended: false };
  }
  if (code.startsWith("F")) {
    const num = Number(code.slice(1));
    if (num >= 1 && num <= 24) {
      return { vk: 0x6f + num, extended: false };
    }
  }
  if (code.startsWith("Numpad") && code.length === 7 && code[6] >= "0" && code[6] <= "9") {
    return { vk: 0x60 + Number(code[6]), extended: false };
  }
  const map: Record<string, [number, boolean]> = {
    Backspace: [0x08, false],
    Tab: [0x09, false],
    Enter: [0x0d, false],
    NumpadEnter: [0x0d, true],
    ShiftLeft: [0xa0, false],
    ShiftRight: [0xa1, false],
    ControlLeft: [0xa2, false],
    ControlRight: [0xa3, true],
    AltLeft: [0xa4, false],
    AltRight: [0xa5, true],
    Pause: [0x13, false],
    CapsLock: [0x14, false],
    Escape: [0x1b, false],
    Space: [0x20, false],
    PageUp: [0x21, true],
    PageDown: [0x22, true],
    End: [0x23, true],
    Home: [0x24, true],
    ArrowLeft: [0x25, true],
    ArrowUp: [0x26, true],
    ArrowRight: [0x27, true],
    ArrowDown: [0x28, true],
    PrintScreen: [0x2c, true],
    Insert: [0x2d, true],
    Delete: [0x2e, true],
    MetaLeft: [0x5b, true],
    MetaRight: [0x5c, true],
    ContextMenu: [0x5d, true],
    NumpadMultiply: [0x6a, false],
    NumpadAdd: [0x6b, false],
    NumpadSubtract: [0x6d, false],
    NumpadDecimal: [0x6e, false],
    NumpadDivide: [0x6f, true],
    NumLock: [0x90, true],
    ScrollLock: [0x91, false],
    Semicolon: [0xba, false],
    Equal: [0xbb, false],
    Comma: [0xbc, false],
    Minus: [0xbd, false],
    Period: [0xbe, false],
    Slash: [0xbf, false],
    Backquote: [0xc0, false],
    BracketLeft: [0xdb, false],
    Backslash: [0xdc, false],
    BracketRight: [0xdd, false],
    Quote: [0xde, false],
  };
  const entry = map[code];
  if (entry) {
    return { vk: entry[0], extended: entry[1] };
  }
  if (e.keyCode > 0 && e.keyCode < 256) {
    return { vk: e.keyCode, extended: false };
  }
  return null;
}
