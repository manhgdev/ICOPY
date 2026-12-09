import { DurableObject } from "cloudflare:workers";
import { Env } from "./types";

const MAX_RELAY_FRAME_BYTES = 512 * 1024; // 192 KiB binary chunk + E2EE header (or JSON frame)
const BIN_MAGIC_CHUNK = 0x01;
const BIN_HEADER_LEN = 89; // 1B magic + 32B target + 32B sender + 16B offer_id + 4B idx + 4B total

function bytesToHex(bytes: Uint8Array): string {
  let out = "";
  for (let i = 0; i < bytes.length; i++) {
    out += bytes[i].toString(16).padStart(2, "0");
  }
  return out;
}

interface RelayEnvelope {
  type: string;
  target_device_id?: string;
  sender_device_id?: string;
  [key: string]: unknown;
}

/**
 * Per-account WebSocket Relay Durable Object using Hibernation API.
 * Strictly zero-disk-persistence: clipboard ciphertext is forwarded in RAM only.
 */
export class AccountHub extends DurableObject<Env> {
  async fetch(req: Request): Promise<Response> {
    const url = new URL(req.url);

    if (url.pathname === "/revoke-device" && req.method === "POST") {
      const { device_id } = (await req.json()) as { device_id: string };
      for (const ws of this.ctx.getWebSockets(device_id)) {
        ws.close(4003, "device revoked");
      }
      this.broadcast(JSON.stringify({ type: "device_revoked", device_id }));
      this.broadcastPresence();
      return new Response("ok");
    }

    if (url.pathname === "/terminate" && req.method === "POST") {
      for (const ws of this.ctx.getWebSockets()) {
        ws.close(4004, "account deleted");
      }
      return new Response("ok");
    }

    const upgrade = req.headers.get("Upgrade");
    if (!upgrade || upgrade.toLowerCase() !== "websocket") {
      return new Response("Expected WebSocket upgrade", { status: 426 });
    }

    const deviceId = url.searchParams.get("device_id") ?? "";
    if (!/^[0-9a-f]{64}$/.test(deviceId)) {
      return new Response("Invalid device_id", { status: 400 });
    }

    // Close any stale socket for the same device_id.
    for (const old of this.ctx.getWebSockets(deviceId)) {
      old.close(4001, "replaced by newer connection");
    }

    const pair = new WebSocketPair();
    const [client, server] = Object.values(pair);
    this.ctx.acceptWebSocket(server, [deviceId]);
    this.broadcastPresence();

    return new Response(null, { status: 101, webSocket: client });
  }

  async webSocketMessage(ws: WebSocket, message: string | ArrayBuffer): Promise<void> {
    if (message instanceof ArrayBuffer) {
      if (message.byteLength <= BIN_HEADER_LEN || message.byteLength > MAX_RELAY_FRAME_BYTES) return;
      const view = new Uint8Array(message);
      if (view[0] !== BIN_MAGIC_CHUNK) return;
      const targetId = bytesToHex(view.subarray(1, 33));
      for (const peer of this.ctx.getWebSockets(targetId)) {
        if (peer !== ws) {
          try {
            peer.send(message);
          } catch {
            // ignore closed peer
          }
        }
      }
      return;
    }
    if (typeof message !== "string") return;
    if (message.length > MAX_RELAY_FRAME_BYTES) return;

    let frame: RelayEnvelope;
    try {
      frame = JSON.parse(message) as RelayEnvelope;
    } catch {
      return;
    }

    const senderTags = this.ctx.getTags(ws);
    const senderId = senderTags[0];
    if (!senderId) return;

    if (
      frame.type === "offer_meta" ||
      frame.type === "offer_chunk" ||
      frame.type === "blob_offer" ||
      frame.type === "ack"
    ) {
      const target = frame.target_device_id;
      if (!target) return;
      if (target === "*") {
        for (const peer of this.ctx.getWebSockets()) {
          if (peer !== ws) {
            try {
              peer.send(message);
            } catch {
              // ignore closed peer
            }
          }
        }
      } else {
        for (const peer of this.ctx.getWebSockets(target)) {
          try {
            peer.send(message);
          } catch {
            // ignore closed peer
          }
        }
      }
    }
  }

  async webSocketClose(ws: WebSocket): Promise<void> {
    try {
      ws.close();
    } catch {
      // ignore
    }
    this.broadcastPresence();
  }

  async webSocketError(ws: WebSocket): Promise<void> {
    try {
      ws.close(1011, "socket error");
    } catch {
      // ignore
    }
    this.broadcastPresence();
  }

  private broadcastPresence(): void {
    const online = new Set<string>();
    for (const ws of this.ctx.getWebSockets()) {
      for (const tag of this.ctx.getTags(ws)) {
        online.add(tag);
      }
    }
    this.broadcast(
      JSON.stringify({
        type: "presence",
        online_devices: [...online],
      }),
    );
  }

  private broadcast(payload: string): void {
    for (const ws of this.ctx.getWebSockets()) {
      try {
        ws.send(payload);
      } catch {
        // ignore closed peer
      }
    }
  }
}
