import type { ClientMsg, ServerMsg, SurfaceType } from '../protocol/types';

const CHUNK_TILES = 32;
const CHUNK_VERTICES = CHUNK_TILES + 1;
const CHUNK_VERTEX_COUNT = CHUNK_VERTICES * CHUNK_VERTICES;
const CHUNK_TILE_COUNT = CHUNK_TILES * CHUNK_TILES;
const WORLD_CHUNKS = 8;

/** Fixed uncompressed binary chunk payload size in bytes (`2 + 1089*2 + 1089*2 + 1024`). */
export const UNCOMPRESSED_CHUNK_BYTES =
  2 + CHUNK_VERTEX_COUNT * 2 + CHUNK_VERTEX_COUNT * 2 + CHUNK_TILE_COUNT;

/** Decoded height and surface arrays for one 32x32 tile chunk. */
export interface DecodedChunk {
  cx: number;
  cz: number;
  soil: Int16Array;
  rock: Int16Array;
  surfaces: SurfaceType[];
}

export type ServerMessageHandler = (msg: ServerMsg) => void;

function decodeSurfaceByte(value: number): SurfaceType {
  switch (value) {
    case 0:
      return 'Grass';
    case 1:
      return 'Dirt';
    case 2:
      return 'Rock';
    default:
      throw new Error(`Invalid chunk surface byte: ${value}`);
  }
}

/**
 * Decompresses and decodes a gzip-compressed little-endian chunk binary payload
 * using browser-native `DecompressionStream('gzip')`.
 */
export async function decodeChunkGzip(
  gzipBytes: number[] | Uint8Array,
): Promise<DecodedChunk> {
  const bytes =
    gzipBytes instanceof Uint8Array
      ? new Uint8Array(gzipBytes)
      : Uint8Array.from(gzipBytes);

  const decompressedStream = new Blob([bytes])
    .stream()
    .pipeThrough(new DecompressionStream('gzip'));
  const buffer = await new Response(decompressedStream).arrayBuffer();

  if (buffer.byteLength !== UNCOMPRESSED_CHUNK_BYTES) {
    throw new Error(
      `Invalid chunk payload length: expected ${UNCOMPRESSED_CHUNK_BYTES} bytes, got ${buffer.byteLength}`,
    );
  }

  const raw = new Uint8Array(buffer);
  const view = new DataView(buffer);

  const cx = raw[0];
  const cz = raw[1];
  if (cx >= WORLD_CHUNKS || cz >= WORLD_CHUNKS) {
    throw new Error(`Invalid chunk coordinate (${cx}, ${cz})`);
  }

  const soil = new Int16Array(CHUNK_VERTEX_COUNT);
  const rock = new Int16Array(CHUNK_VERTEX_COUNT);
  const surfaces = new Array<SurfaceType>(CHUNK_TILE_COUNT);

  let offset = 2;
  for (let i = 0; i < CHUNK_VERTEX_COUNT; i += 1) {
    soil[i] = view.getInt16(offset, true);
    offset += 2;
  }
  for (let i = 0; i < CHUNK_VERTEX_COUNT; i += 1) {
    rock[i] = view.getInt16(offset, true);
    offset += 2;
  }
  for (let i = 0; i < CHUNK_TILE_COUNT; i += 1) {
    surfaces[i] = decodeSurfaceByte(raw[offset]);
    offset += 1;
  }

  return { cx, cz, soil, rock, surfaces };
}

/** Thin WebSocket protocol client for the Birdu server. */
export class GameWsClient {
  private socket: WebSocket | null = null;
  private readonly handlers = new Set<ServerMessageHandler>();
  private readonly closeHandlers = new Set<(event: CloseEvent) => void>();
  private readonly errorHandlers = new Set<(event: Event) => void>();

  /** Connects to `url` and sends the initial `Join` message upon socket open. */
  connect(url: string, nickname: string): void {
    this.disconnect();

    const ws = new WebSocket(url);
    this.socket = ws;

    ws.addEventListener('open', () => {
      if (this.socket !== ws) {
        return;
      }
      this.send({ type: 'Join', nickname });
    });

    ws.addEventListener('message', (event: MessageEvent) => {
      if (typeof event.data !== 'string') {
        return;
      }
      const parsed = JSON.parse(event.data) as ServerMsg;
      for (const handler of this.handlers) {
        handler(parsed);
      }
    });

    ws.addEventListener('close', (event: CloseEvent) => {
      if (this.socket === ws) {
        this.socket = null;
      }
      for (const handler of this.closeHandlers) {
        handler(event);
      }
    });

    ws.addEventListener('error', (event: Event) => {
      for (const handler of this.errorHandlers) {
        handler(event);
      }
    });
  }

  /** Serializes and transmits a `ClientMsg` if the WebSocket is open. */
  send(msg: ClientMsg): boolean {
    if (!this.socket || this.socket.readyState !== WebSocket.OPEN) {
      return false;
    }
    this.socket.send(JSON.stringify(msg));
    return true;
  }

  /** Registers a listener for parsed `ServerMsg` frames and returns an unsubscribe function. */
  onMessage(handler: ServerMessageHandler): () => void {
    this.handlers.add(handler);
    return () => {
      this.handlers.delete(handler);
    };
  }

  /** Registers a listener for WebSocket close events and returns an unsubscribe function. */
  onClose(handler: (event: CloseEvent) => void): () => void {
    this.closeHandlers.add(handler);
    return () => {
      this.closeHandlers.delete(handler);
    };
  }

  /** Registers a listener for WebSocket error events and returns an unsubscribe function. */
  onError(handler: (event: Event) => void): () => void {
    this.errorHandlers.add(handler);
    return () => {
      this.errorHandlers.delete(handler);
    };
  }

  /** Returns `true` when the underlying WebSocket is open. */
  isConnected(): boolean {
    return this.socket !== null && this.socket.readyState === WebSocket.OPEN;
  }

  /** Closes any active WebSocket connection. */
  disconnect(): void {
    if (this.socket) {
      const ws = this.socket;
      this.socket = null;
      ws.close();
    }
  }
}
