export interface RemoteCursorState {
  xNorm: number;
  yNorm: number;
  visible: boolean;
  shapeId: number;
  dataUrl: string | null;
  hotspotX: number;
  hotspotY: number;
  width: number;
  height: number;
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
 */
export class StreamClient {
  private ws: WebSocket | null = null;
  private canvas: HTMLCanvasElement;
  private ctx: CanvasRenderingContext2D;
  private onResolution: (w: number, h: number) => void;
  private onCursor: (cursor: RemoteCursorState) => void;
  private cursorCache = new Map<number, CursorShapeCacheEntry>();
  private currentCursorShape: CursorShapeCacheEntry | null = null;
  private closed = false;
  private decodingBusy = false;
  private pendingFullJpeg: {
    frameId: number;
    width: number;
    height: number;
    bytes: Uint8Array;
  } | null = null;
  private frameWidth = 0;
  private frameHeight = 0;

  constructor(
    canvas: HTMLCanvasElement,
    onResolution: (w: number, h: number) => void,
    onCursor: (cursor: RemoteCursorState) => void
  ) {
    this.canvas = canvas;
    const ctx = canvas.getContext("2d", {
      alpha: false,
      desynchronized: true,
      willReadFrequently: false,
    });
    if (!ctx) {
      throw new Error("Could not acquire 2D canvas context");
    }
    this.ctx = ctx;
    this.ctx.imageSmoothingEnabled = true;
    this.ctx.imageSmoothingQuality = "high";
    this.onResolution = onResolution;
    this.onCursor = onCursor;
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
      // Errors are surfaced via the Tauri session state events
    };
    this.ws = ws;
  }

  close(): void {
    this.closed = true;
    this.pendingFullJpeg = null;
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
      this.ctx.fillStyle = "#09090b";
      this.ctx.fillRect(0, 0, this.canvas.width, this.canvas.height);
      return;
    }

    if (tag === 0x01 && buffer.byteLength > 13) {
      const frameId = view.getUint32(1, true);
      const width = view.getUint16(5, true);
      const height = view.getUint16(7, true);
      const jpegBytes = new Uint8Array(buffer, 13);
      if (this.decodingBusy) {
        // Keep only newest frame if decoder is busy (zero lag buildup!)
        this.pendingFullJpeg = { frameId, width, height, bytes: jpegBytes.slice() };
        return;
      }
      void this.decodeAndDrawFullJpeg(frameId, width, height, jpegBytes);
      return;
    }

    if (tag === 0x02 && buffer.byteLength >= 17) {
      const frameId = view.getUint32(1, true);
      const width = view.getUint16(5, true);
      const height = view.getUint16(7, true);
      const count = view.getUint32(13, true);
      this.ensureSize(width, height);
      const t0 = performance.now();
      let off = 17;
      const u8 = new Uint8Array(buffer);
      const jpegJobs: Promise<void>[] = [];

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
          const r = u8[off];
          const g = u8[off + 1];
          const b = u8[off + 2];
          off += 3;
          this.ctx.fillStyle = `rgb(${r},${g},${b})`;
          this.ctx.fillRect(x, y, w, h);
        } else if (kind === 1) {
          if (off + 4 > buffer.byteLength) break;
          const len = view.getUint32(off, true);
          off += 4;
          if (off + len > buffer.byteLength) break;
          const expected = w * h * 4;
          if (len === expected) {
            const slice = new Uint8ClampedArray(buffer, off, len);
            const imgData = new ImageData(slice, w, h);
            this.ctx.putImageData(imgData, x, y);
          }
          off += len;
        } else if (kind === 2) {
          if (off + 4 > buffer.byteLength) break;
          const len = view.getUint32(off, true);
          off += 4;
          if (off + len > buffer.byteLength) break;
          const copy = u8.slice(off, off + len);
          off += len;
          const blob = new Blob([copy], { type: "image/jpeg" });
          const tx = x;
          const ty = y;
          const tw = w;
          const th = h;
          jpegJobs.push(
            createImageBitmap(blob).then((bmp) => {
              if (!this.closed) {
                this.ctx.drawImage(bmp, tx, ty, tw, th);
              }
              bmp.close();
            }).catch(() => {
              // ignore malformed tile
            })
          );
        }
      }

      if (jpegJobs.length > 0) {
        void Promise.all(jpegJobs).then(() => {
          const decodeUs = Math.round((performance.now() - t0) * 1000);
          this.sendFrameAck(frameId, decodeUs);
        });
      } else {
        const decodeUs = Math.round((performance.now() - t0) * 1000);
        this.sendFrameAck(frameId, decodeUs);
      }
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
      this.onCursor({
        xNorm,
        yNorm,
        visible,
        shapeId,
        dataUrl: sh?.dataUrl ?? null,
        hotspotX: sh?.hotspotX ?? 0,
        hotspotY: sh?.hotspotY ?? 0,
        width: sh?.width ?? 0,
        height: sh?.height ?? 0,
      });
    }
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
      const decodeUs = Math.round((performance.now() - t0) * 1000);
      this.sendFrameAck(frameId, decodeUs);
    } catch {
      // ignore corrupted frame
    } finally {
      this.decodingBusy = false;
      const next = this.pendingFullJpeg;
      if (next && !this.closed) {
        this.pendingFullJpeg = null;
        void this.decodeAndDrawFullJpeg(next.frameId, next.width, next.height, next.bytes);
      }
    }
  }

  private sendRaw(buf: ArrayBuffer): void {
    if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      this.ws.send(buf);
    }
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
