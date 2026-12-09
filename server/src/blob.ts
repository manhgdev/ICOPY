import { AuthContext, Env, json } from "./types";

const KV_MAX_BYTES = 24 * 1024 * 1024; // 24 MiB safe margin under Workers KV 25 MiB limit
const R2_MAX_BYTES = 100 * 1024 * 1024; // 100 MiB when optional R2 bucket is bound
const BLOB_TTL_SECONDS = 300; // 5-minute safety TTL (also deleted immediately on receiver ACK)

function isValidBlobId(id: string): boolean {
  return /^[0-9a-fA-F-]{16,64}$/.test(id);
}

function scopedKey(auth: AuthContext, blobId: string): string {
  return `blob:${auth.userId}:${blobId}`;
}

export function handleBlobCapabilities(env: Env): Response {
  if (env.MEDIA_BUCKET) {
    return json({ enabled: true, backend: "r2", max_bytes: R2_MAX_BYTES, ttl_seconds: BLOB_TTL_SECONDS });
  }
  if (env.MEDIA_KV) {
    return json({ enabled: true, backend: "kv", max_bytes: KV_MAX_BYTES, ttl_seconds: BLOB_TTL_SECONDS });
  }
  return json({ enabled: false, backend: "none", max_bytes: 0, ttl_seconds: 0 });
}

export async function handlePutBlob(req: Request, auth: AuthContext, env: Env): Promise<Response> {
  if (!env.MEDIA_BUCKET && !env.MEDIA_KV) {
    return json({ error: "ephemeral blob storage not configured" }, 501);
  }
  const maxBytes = env.MEDIA_BUCKET ? R2_MAX_BYTES : KV_MAX_BYTES;
  const contentLen = Number(req.headers.get("Content-Length") ?? "0");
  if (contentLen > maxBytes) {
    return json({ error: `blob exceeds ${Math.floor(maxBytes / (1024 * 1024))} MiB limit` }, 413);
  }
  const buf = await req.arrayBuffer();
  if (buf.byteLength === 0) {
    return json({ error: "empty blob" }, 400);
  }
  if (buf.byteLength > maxBytes) {
    return json({ error: `blob exceeds ${Math.floor(maxBytes / (1024 * 1024))} MiB limit` }, 413);
  }

  const blobId = crypto.randomUUID();
  const key = scopedKey(auth, blobId);
  if (env.MEDIA_BUCKET) {
    await env.MEDIA_BUCKET.put(key, buf, {
      httpMetadata: { contentType: "application/octet-stream" },
      customMetadata: { expires_at: String(Math.floor(Date.now() / 1000) + BLOB_TTL_SECONDS) },
    });
    return json({ blob_id: blobId, backend: "r2", bytes: buf.byteLength, expires_in: BLOB_TTL_SECONDS });
  }

  await env.MEDIA_KV!.put(key, buf, { expirationTtl: BLOB_TTL_SECONDS });
  return json({ blob_id: blobId, backend: "kv", bytes: buf.byteLength, expires_in: BLOB_TTL_SECONDS });
}

export async function handleGetBlob(blobId: string, auth: AuthContext, env: Env): Promise<Response> {
  if (!isValidBlobId(blobId)) {
    return json({ error: "invalid blob id" }, 400);
  }
  const key = scopedKey(auth, blobId);
  if (env.MEDIA_BUCKET) {
    const obj = await env.MEDIA_BUCKET.get(key);
    if (!obj) return json({ error: "blob not found or expired" }, 404);
    return new Response(obj.body, {
      status: 200,
      headers: {
        "Content-Type": "application/octet-stream",
        "Cache-Control": "no-store",
        "Content-Length": String(obj.size),
      },
    });
  }
  if (env.MEDIA_KV) {
    const data = await env.MEDIA_KV.get(key, "arrayBuffer");
    if (!data) return json({ error: "blob not found or expired" }, 404);
    return new Response(data, {
      status: 200,
      headers: {
        "Content-Type": "application/octet-stream",
        "Cache-Control": "no-store",
        "Content-Length": String(data.byteLength),
      },
    });
  }
  return json({ error: "ephemeral blob storage not configured" }, 501);
}

export async function handleDeleteBlob(blobId: string, auth: AuthContext, env: Env): Promise<Response> {
  if (!isValidBlobId(blobId)) {
    return json({ error: "invalid blob id" }, 400);
  }
  const key = scopedKey(auth, blobId);
  if (env.MEDIA_BUCKET) {
    await env.MEDIA_BUCKET.delete(key);
  } else if (env.MEDIA_KV) {
    await env.MEDIA_KV.delete(key);
  }
  return json({ ok: true });
}
