import { AuthContext, Env, json, nowSec } from "./types";

export async function handleGetVault(auth: AuthContext, env: Env): Promise<Response> {
  const vault = await env.DB.prepare(
    "SELECT version, key_check_hash, wrapped_amk, kdf_salt, kdf_iterations FROM e2ee_vaults WHERE user_id = ?",
  )
    .bind(auth.userId)
    .first();
  if (!vault) return json({ error: "vault not initialized" }, 404);
  return json(vault);
}

export async function handlePutVault(req: Request, auth: AuthContext, env: Env): Promise<Response> {
  const body = (await req.json()) as {
    version?: number;
    key_check_hash?: string;
    wrapped_amk?: string | null;
    kdf_salt?: string | null;
    kdf_iterations?: number | null;
  };
  if (!body.key_check_hash || body.key_check_hash.length !== 64) {
    return json({ error: "invalid key_check_hash" }, 400);
  }
  await env.DB.prepare(
    `INSERT INTO e2ee_vaults (user_id, version, key_check_hash, wrapped_amk, kdf_salt, kdf_iterations, updated_at)
     VALUES (?, ?, ?, ?, ?, ?, ?)
     ON CONFLICT(user_id) DO UPDATE SET
       version = excluded.version,
       key_check_hash = excluded.key_check_hash,
       wrapped_amk = excluded.wrapped_amk,
       kdf_salt = excluded.kdf_salt,
       kdf_iterations = excluded.kdf_iterations,
       updated_at = excluded.updated_at`,
  )
    .bind(
      auth.userId,
      body.version ?? 1,
      body.key_check_hash,
      body.wrapped_amk ?? null,
      body.kdf_salt ?? null,
      body.kdf_iterations ?? null,
      nowSec(),
    )
    .run();
  return json({ ok: true });
}

export async function handleRegisterDevice(
  req: Request,
  auth: AuthContext,
  env: Env,
): Promise<Response> {
  const body = (await req.json()) as {
    device_id?: string;
    name?: string;
    platform?: string;
    cert_der?: string;
    cert_mac?: string;
  };
  if (
    !body.device_id ||
    !/^[0-9a-f]{64}$/.test(body.device_id) ||
    !body.name ||
    !body.platform ||
    !body.cert_der ||
    !body.cert_mac
  ) {
    return json({ error: "invalid device registration payload" }, 400);
  }

  await env.DB.prepare(
    `INSERT INTO devices (device_id, user_id, name, platform, cert_der, cert_mac, last_seen_at, revoked_at)
     VALUES (?, ?, ?, ?, ?, ?, ?, NULL)
     ON CONFLICT(user_id, device_id) DO UPDATE SET
       name = excluded.name,
       platform = excluded.platform,
       cert_der = excluded.cert_der,
       cert_mac = excluded.cert_mac,
       last_seen_at = excluded.last_seen_at,
       revoked_at = NULL`,
  )
    .bind(
      body.device_id,
      auth.userId,
      body.name.slice(0, 64),
      body.platform.slice(0, 32),
      body.cert_der,
      body.cert_mac,
      nowSec(),
    )
    .run();

  return handleListDevices(auth, env);
}

export async function handleListDevices(auth: AuthContext, env: Env): Promise<Response> {
  const { results } = await env.DB.prepare(
    "SELECT device_id, name, platform, cert_der, cert_mac, last_seen_at, revoked_at FROM devices WHERE user_id = ?",
  )
    .bind(auth.userId)
    .all();
  return json({ devices: results ?? [] });
}

export async function handleRevokeDevice(
  deviceId: string,
  auth: AuthContext,
  env: Env,
): Promise<Response> {
  if (!/^[0-9a-f]{64}$/.test(deviceId)) {
    return json({ error: "invalid device_id" }, 400);
  }
  await env.DB.batch([
    env.DB.prepare("UPDATE devices SET revoked_at = ? WHERE user_id = ? AND device_id = ?").bind(
      nowSec(),
      auth.userId,
      deviceId,
    ),
    env.DB.prepare(
      "UPDATE refresh_tokens SET revoked_at = ? WHERE user_id = ? AND device_id = ?",
    ).bind(nowSec(), auth.userId, deviceId),
  ]);

  // Notify live AccountHub Durable Object so other online devices revoke immediately.
  const stub = env.ACCOUNT_HUB.get(env.ACCOUNT_HUB.idFromName(auth.userId));
  await stub.fetch("https://hub.internal/revoke-device", {
    method: "POST",
    body: JSON.stringify({ device_id: deviceId }),
  });
  return json({ ok: true });
}

/**
 * Permanently deletes a user account and all associated metadata.
 * Required by Apple App Store Guideline 5.1.1(v) and Google Play Account Deletion policy.
 */
export async function handleDeleteAccount(auth: AuthContext, env: Env): Promise<Response> {
  await env.DB.batch([
    env.DB.prepare("DELETE FROM refresh_tokens WHERE user_id = ?").bind(auth.userId),
    env.DB.prepare("DELETE FROM devices WHERE user_id = ?").bind(auth.userId),
    env.DB.prepare("DELETE FROM e2ee_vaults WHERE user_id = ?").bind(auth.userId),
    env.DB.prepare("DELETE FROM password_identities WHERE user_id = ?").bind(auth.userId),
    env.DB.prepare("DELETE FROM oauth_identities WHERE user_id = ?").bind(auth.userId),
    env.DB.prepare("DELETE FROM auth_codes WHERE user_id = ?").bind(auth.userId),
    env.DB.prepare("DELETE FROM users WHERE id = ?").bind(auth.userId),
  ]);

  const stub = env.ACCOUNT_HUB.get(env.ACCOUNT_HUB.idFromName(auth.userId));
  await stub.fetch("https://hub.internal/terminate", { method: "POST" });
  return json({ deleted: true });
}
