import { createHmac, randomUUID, timingSafeEqual } from 'node:crypto';
import net from 'node:net';

export const PROTOCOL_VERSION_V2 = 2;
export const MAX_REQUEST_BYTES = 64 * 1024;
export const MAX_RESPONSE_BYTES = 512 * 1024;

export type UdsRole = 'runtime' | 'stop';

export type UdsV2Response = {
  ok: boolean;
  requestId?: string;
  code?: string;
  error?: string;
  fields?: Record<string, string>;
  data?: unknown;
  createdId?: string;
  matches?: string[];
  seq?: number;
  dirty?: boolean;
  [key: string]: unknown;
};

export function encodeFrame(payload: Buffer): Buffer {
  if (payload.length === 0 || payload.length > MAX_REQUEST_BYTES) {
    throw new Error(`Frame length ${payload.length} outside 1..=${MAX_REQUEST_BYTES}`);
  }
  const header = Buffer.allocUnsafe(4);
  header.writeUInt32BE(payload.length, 0);
  return Buffer.concat([header, payload]);
}

export function handshakeMac(
  secret: Buffer,
  tag: 'S' | 'C',
  clientNonce: string,
  serverNonce: string,
  bootId: string,
  protocolVersion: number,
  role: UdsRole
): string {
  const msg = `${tag}:${clientNonce}|${serverNonce}|${bootId}|${protocolVersion}|${role}`;
  return createHmac('sha256', secret).update(msg).digest('hex');
}

export function constantTimeEqualHex(a: string, b: string): boolean {
  if (a.length !== b.length) return false;
  return timingSafeEqual(Buffer.from(a, 'utf8'), Buffer.from(b, 'utf8'));
}

class FrameReader {
  private buf: Buffer<ArrayBufferLike> = Buffer.alloc(0);
  private waiters: Array<{
    resolve: (frame: Buffer) => void;
    reject: (err: Error) => void;
    maxBytes: number;
  }> = [];
  private closedErr: Error | null = null;

  constructor(private readonly socket: net.Socket) {
    socket.on('data', (chunk: Buffer) => {
      this.buf = this.buf.length === 0 ? chunk : Buffer.concat([this.buf, chunk]);
      this.drain();
    });
    socket.on('error', (err) => this.fail(err));
    socket.on('close', () => this.fail(new Error('UDS socket closed')));
  }

  readFrame(maxBytes: number): Promise<Buffer> {
    if (this.closedErr) return Promise.reject(this.closedErr);
    return new Promise((resolve, reject) => {
      this.waiters.push({ resolve, reject, maxBytes });
      this.drain();
    });
  }

  private drain(): void {
    while (this.waiters.length > 0 && this.buf.length >= 4) {
      const len = this.buf.readUInt32BE(0);
      const top = this.waiters[0];
      if (len === 0 || len > top.maxBytes) {
        this.fail(new Error(`Invalid UDS frame length ${len} (max ${top.maxBytes})`));
        return;
      }
      if (this.buf.length < 4 + len) return;
      const frame = this.buf.subarray(4, 4 + len);
      this.buf = this.buf.subarray(4 + len);
      this.waiters.shift();
      top.resolve(frame);
    }
  }

  private fail(err: Error): void {
    if (!this.closedErr) this.closedErr = err;
    while (this.waiters.length > 0) {
      const waiter = this.waiters.shift()!;
      waiter.reject(err);
    }
  }
}

export async function callUdsV2(params: {
  socketPath: string;
  secret: Buffer;
  role: UdsRole;
  op: string;
  body: Record<string, unknown>;
  intentId?: string;
  timeoutMs?: number;
  attachmentData?: Uint8Array;
}): Promise<UdsV2Response> {
  const { socketPath, secret, role, op, body, intentId, timeoutMs = 15_000 } = params;
  if (secret.length !== 32) {
    throw new Error('UDS v2 secret must be 32 bytes');
  }

  return new Promise<UdsV2Response>((resolve, reject) => {
    const socket = net.createConnection({ path: socketPath });
    const reader = new FrameReader(socket);
    let settled = false;
    const finish = (err: Error | null, res?: UdsV2Response) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      socket.destroy();
      if (err) reject(err);
      else resolve(res!);
    };
    const timer = setTimeout(() => finish(new Error('UDS v2 request timed out')), timeoutMs);

    socket.once('error', (err) => finish(err));
    socket.once('connect', () => {
      void (async () => {
        try {
          const clientNonce = randomUUID();
          const hello = Buffer.from(JSON.stringify({ nonce: clientNonce, role }), 'utf8');
          socket.write(encodeFrame(hello));

          const challengeRaw = await reader.readFrame(MAX_RESPONSE_BYTES);
          const challenge = JSON.parse(challengeRaw.toString('utf8')) as {
            ok?: boolean;
            nonce?: string;
            bootId?: string;
            protocolVersion?: number;
            mac?: string;
            error?: string;
          };
          if (
            challenge.ok !== true ||
            !challenge.nonce ||
            !challenge.bootId ||
            challenge.protocolVersion !== PROTOCOL_VERSION_V2 ||
            !challenge.mac
          ) {
            throw new Error(challenge.error || 'UDS v2 handshake rejected');
          }
          const expectedServerMac = handshakeMac(
            secret,
            'S',
            clientNonce,
            challenge.nonce,
            challenge.bootId,
            PROTOCOL_VERSION_V2,
            role
          );
          if (!constantTimeEqualHex(challenge.mac, expectedServerMac)) {
            throw new Error('UDS v2 server HMAC mismatch');
          }

          const clientMac = handshakeMac(
            secret,
            'C',
            clientNonce,
            challenge.nonce,
            challenge.bootId,
            PROTOCOL_VERSION_V2,
            role
          );
          socket.write(encodeFrame(Buffer.from(JSON.stringify({ mac: clientMac }), 'utf8')));

          const requestId = randomUUID();
          const envelope: Record<string, unknown> = {
            v: PROTOCOL_VERSION_V2,
            requestId,
            op,
            body,
          };
          if (intentId) envelope.intentId = intentId;
          const data = params.attachmentData;
          if (data) envelope.body = { ...body, attachmentBytes: data.byteLength };
          socket.write(encodeFrame(Buffer.from(JSON.stringify(envelope), 'utf8')));
          if (data) {
            for (let offset = 0; offset < data.byteLength; offset += MAX_REQUEST_BYTES) {
              socket.write(encodeFrame(Buffer.from(data.subarray(offset, offset + MAX_REQUEST_BYTES))));
            }
          }

          const respRaw = await reader.readFrame(MAX_RESPONSE_BYTES);
          let parsed: unknown = JSON.parse(respRaw.toString('utf8'));
          if (parsed && typeof parsed === 'object' && 'workbenchReplyBytes' in parsed) {
            const size = parsed.workbenchReplyBytes;
            if (
              (body.pagedGroups !== true && !(op === 'ReadHistory' && body.view === 'workbench')) ||
              !('requestId' in parsed) || parsed.requestId !== requestId ||
              typeof size !== 'number' || !Number.isSafeInteger(size) || size <= 0 || size > 64 * 1024 * 1024
            ) throw new Error('Invalid workbench response header');
            const limit = op === 'WorkbenchSnapshot' || op === 'ReadHistory' ? 31 * 1024 : MAX_RESPONSE_BYTES;
            const response = Buffer.alloc(size);
            for (let offset = 0; offset < size; offset += limit) {
              const expected = Math.min(limit, size - offset);
              const part = await reader.readFrame(expected);
              if (part.length !== expected) throw new Error('Invalid workbench response segment');
              part.copy(response, offset);
            }
            parsed = JSON.parse(response.toString('utf8'));
          }
          if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
            throw new Error('UDS v2 response must be a JSON object');
          }
          const resp = parsed as UdsV2Response;
          if (
            typeof resp.requestId === 'string' &&
            resp.requestId !== requestId &&
            resp.requestId !== 'none' &&
            resp.requestId !== 'invalid'
          ) {
            throw new Error('UDS v2 response requestId mismatch');
          }
          finish(null, resp);
        } catch (err) {
          finish(err instanceof Error ? err : new Error(String(err)));
        }
      })();
    });
  });
}
