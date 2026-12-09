import {
  AuthContext,
  Env,
  base64UrlDecode,
  base64UrlEncode,
  json,
  nowSec,
  randomToken,
  sha256Base64Url,
  sha256Hex,
} from "./types";

const ACCESS_TOKEN_TTL = 15 * 60; // 15 minutes
const REFRESH_TOKEN_TTL = 30 * 24 * 3600; // 30 days
const STATE_TTL = 10 * 60;

async function signJwt(payload: Record<string, unknown>, secret: string): Promise<string> {
  const header = base64UrlEncode(new TextEncoder().encode(JSON.stringify({ alg: "HS256", typ: "JWT" })));
  const body = base64UrlEncode(new TextEncoder().encode(JSON.stringify(payload)));
  const key = await crypto.subtle.importKey(
    "raw",
    new TextEncoder().encode(secret),
    { name: "HMAC", hash: "SHA-256" },
    false,
    ["sign"],
  );
  const sig = await crypto.subtle.sign("HMAC", key, new TextEncoder().encode(`${header}.${body}`));
  return `${header}.${body}.${base64UrlEncode(new Uint8Array(sig))}`;
}

export async function verifyJwt(token: string, secret: string): Promise<AuthContext | null> {
  const parts = token.split(".");
  if (parts.length !== 3) return null;
  const [header, body, sig] = parts;
  const key = await crypto.subtle.importKey(
    "raw",
    new TextEncoder().encode(secret),
    { name: "HMAC", hash: "SHA-256" },
    false,
    ["verify"],
  );
  const valid = await crypto.subtle.verify(
    "HMAC",
    key,
    base64UrlDecode(sig),
    new TextEncoder().encode(`${header}.${body}`),
  );
  if (!valid) return null;
  const payload = JSON.parse(new TextDecoder().decode(base64UrlDecode(body))) as {
    sub?: string;
    did?: string;
    exp?: number;
  };
  if (!payload.sub || !payload.exp || payload.exp < nowSec()) return null;
  return { userId: payload.sub, deviceId: payload.did ?? "" };
}

export async function requireAuth(req: Request, env: Env): Promise<AuthContext | null> {
  const header = req.headers.get("Authorization") ?? "";
  if (!header.startsWith("Bearer ")) return null;
  return verifyJwt(header.slice(7).trim(), env.JWT_SECRET);
}

function isAllowedRedirectUri(uri: string): boolean {
  try {
    const parsed = new URL(uri);
    if (parsed.protocol === "icopy:" && parsed.hostname === "auth") return true;
    if (parsed.protocol === "http:" && (parsed.hostname === "127.0.0.1" || parsed.hostname === "localhost")) {
      return true;
    }
    return false;
  } catch {
    return false;
  }
}

export async function handleAuthStart(req: Request, env: Env): Promise<Response> {
  const url = new URL(req.url);
  const provider = url.searchParams.get("provider") ?? "";
  const redirectUri = url.searchParams.get("redirect_uri") ?? "";
  const state = url.searchParams.get("state") ?? "";
  const codeChallenge = url.searchParams.get("code_challenge") ?? "";

  if (!["google", "github", "apple"].includes(provider)) {
    return json({ error: "unsupported provider" }, 400);
  }
  if (!isAllowedRedirectUri(redirectUri)) {
    return json({ error: "invalid redirect_uri" }, 400);
  }
  if (!state || !codeChallenge) {
    return json({ error: "missing state or code_challenge" }, 400);
  }

  await env.DB.prepare(
    "INSERT OR REPLACE INTO oauth_states (state, provider, redirect_uri, code_challenge, expires_at) VALUES (?, ?, ?, ?, ?)",
  )
    .bind(state, provider, redirectUri, codeChallenge, nowSec() + STATE_TTL)
    .run();

  const callbackUrl = `${env.PUBLIC_BASE_URL.replace(/\/$/, "")}/auth/callback/${provider}`;

  if (provider === "google") {
    if (!env.GOOGLE_CLIENT_ID) return json({ error: "Google OAuth not configured" }, 503);
    const target = new URL("https://accounts.google.com/o/oauth2/v2/auth");
    target.searchParams.set("client_id", env.GOOGLE_CLIENT_ID);
    target.searchParams.set("redirect_uri", callbackUrl);
    target.searchParams.set("response_type", "code");
    target.searchParams.set("scope", "openid email profile");
    target.searchParams.set("state", state);
    return Response.redirect(target.toString(), 302);
  }

  if (provider === "github") {
    if (!env.GITHUB_CLIENT_ID) return json({ error: "GitHub OAuth not configured" }, 503);
    const target = new URL("https://github.com/login/oauth/authorize");
    target.searchParams.set("client_id", env.GITHUB_CLIENT_ID);
    target.searchParams.set("redirect_uri", callbackUrl);
    target.searchParams.set("scope", "read:user user:email");
    target.searchParams.set("state", state);
    return Response.redirect(target.toString(), 302);
  }

  if (!env.APPLE_CLIENT_ID) return json({ error: "Sign in with Apple not configured" }, 503);
  const target = new URL("https://appleid.apple.com/auth/authorize");
  target.searchParams.set("client_id", env.APPLE_CLIENT_ID);
  target.searchParams.set("redirect_uri", callbackUrl);
  target.searchParams.set("response_type", "code");
  target.searchParams.set("response_mode", "form_post");
  target.searchParams.set("scope", "name email");
  target.searchParams.set("state", state);
  return Response.redirect(target.toString(), 302);
}

interface ProviderProfile {
  subject: string;
  email: string | null;
  displayName: string | null;
}

async function fetchProviderProfile(
  provider: string,
  code: string,
  callbackUrl: string,
  env: Env,
): Promise<ProviderProfile> {
  if (provider === "google") {
    const tokenRes = await fetch("https://oauth2.googleapis.com/token", {
      method: "POST",
      headers: { "Content-Type": "application/x-www-form-urlencoded" },
      body: new URLSearchParams({
        code,
        client_id: env.GOOGLE_CLIENT_ID ?? "",
        client_secret: env.GOOGLE_CLIENT_SECRET ?? "",
        redirect_uri: callbackUrl,
        grant_type: "authorization_code",
      }),
    });
    const tokenData = (await tokenRes.json()) as { access_token?: string };
    if (!tokenData.access_token) throw new Error("Google token exchange failed");
    const userRes = await fetch("https://www.googleapis.com/oauth2/v3/userinfo", {
      headers: { Authorization: `Bearer ${tokenData.access_token}` },
    });
    const profile = (await userRes.json()) as { sub: string; email?: string; name?: string };
    return {
      subject: profile.sub,
      email: profile.email ?? null,
      displayName: profile.name ?? null,
    };
  }

  if (provider === "github") {
    const tokenRes = await fetch("https://github.com/login/oauth/access_token", {
      method: "POST",
      headers: {
        Accept: "application/json",
        "Content-Type": "application/x-www-form-urlencoded",
      },
      body: new URLSearchParams({
        code,
        client_id: env.GITHUB_CLIENT_ID ?? "",
        client_secret: env.GITHUB_CLIENT_SECRET ?? "",
        redirect_uri: callbackUrl,
      }),
    });
    const tokenData = (await tokenRes.json()) as { access_token?: string };
    if (!tokenData.access_token) throw new Error("GitHub token exchange failed");
    const userRes = await fetch("https://api.github.com/user", {
      headers: {
        Authorization: `Bearer ${tokenData.access_token}`,
        "User-Agent": "icopy-sync-worker",
      },
    });
    const profile = (await userRes.json()) as { id: number; email?: string; name?: string; login?: string };
    return {
      subject: String(profile.id),
      email: profile.email ?? null,
      displayName: profile.name ?? profile.login ?? null,
    };
  }

  // Sign in with Apple
  const tokenRes = await fetch("https://appleid.apple.com/auth/token", {
    method: "POST",
    headers: { "Content-Type": "application/x-www-form-urlencoded" },
    body: new URLSearchParams({
      code,
      client_id: env.APPLE_CLIENT_ID ?? "",
      client_secret: env.APPLE_CLIENT_SECRET ?? "",
      redirect_uri: callbackUrl,
      grant_type: "authorization_code",
    }),
  });
  const tokenData = (await tokenRes.json()) as { id_token?: string };
  if (!tokenData.id_token) throw new Error("Apple token exchange failed");
  const claimsPart = tokenData.id_token.split(".")[1];
  const claims = JSON.parse(new TextDecoder().decode(base64UrlDecode(claimsPart))) as {
    sub: string;
    email?: string;
  };
  return {
    subject: claims.sub,
    email: claims.email ?? null,
    displayName: claims.email ? claims.email.split("@")[0] : "Apple User",
  };
}

export async function handleAuthCallback(req: Request, env: Env, provider: string): Promise<Response> {
  let code = "";
  let state = "";
  if (req.method === "POST") {
    const form = await req.formData();
    code = String(form.get("code") ?? "");
    state = String(form.get("state") ?? "");
  } else {
    const url = new URL(req.url);
    code = url.searchParams.get("code") ?? "";
    state = url.searchParams.get("state") ?? "";
  }
  if (!code || !state) return json({ error: "missing code or state" }, 400);

  const row = await env.DB.prepare(
    "SELECT provider, redirect_uri, code_challenge, expires_at FROM oauth_states WHERE state = ?",
  )
    .bind(state)
    .first<{ provider: string; redirect_uri: string; code_challenge: string; expires_at: number }>();

  await env.DB.prepare("DELETE FROM oauth_states WHERE state = ?").bind(state).run();
  if (!row || row.provider !== provider || row.expires_at < nowSec()) {
    return json({ error: "expired or invalid OAuth state" }, 400);
  }

  const callbackUrl = `${env.PUBLIC_BASE_URL.replace(/\/$/, "")}/auth/callback/${provider}`;
  const profile = await fetchProviderProfile(provider, code, callbackUrl, env);

  const existing = await env.DB.prepare(
    "SELECT user_id FROM oauth_identities WHERE provider = ? AND provider_subject = ?",
  )
    .bind(provider, profile.subject)
    .first<{ user_id: string }>();

  let userId = existing?.user_id;
  if (!userId) {
    userId = crypto.randomUUID();
    await env.DB.batch([
      env.DB.prepare("INSERT INTO users (id, email, display_name, created_at) VALUES (?, ?, ?, ?)")
        .bind(userId, profile.email, profile.displayName, nowSec()),
      env.DB.prepare(
        "INSERT INTO oauth_identities (provider, provider_subject, user_id) VALUES (?, ?, ?)",
      ).bind(provider, profile.subject, userId),
    ]);
  }

  const exchangeCode = randomToken(32);
  await env.DB.prepare(
    "INSERT INTO auth_codes (code, user_id, provider, code_challenge, expires_at) VALUES (?, ?, ?, ?, ?)",
  )
    .bind(exchangeCode, userId, provider, row.code_challenge, nowSec() + 300)
    .run();

  const redirect = new URL(row.redirect_uri);
  redirect.searchParams.set("code", exchangeCode);
  redirect.searchParams.set("state", state);
  redirect.searchParams.set("provider", provider);
  return Response.redirect(redirect.toString(), 302);
}

export async function handleAuthExchange(req: Request, env: Env): Promise<Response> {
  const body = (await req.json()) as { code?: string; code_verifier?: string; device_id?: string };
  if (!body.code || !body.code_verifier || !body.device_id) {
    return json({ error: "missing code, code_verifier, or device_id" }, 400);
  }

  const row = await env.DB.prepare(
    "SELECT user_id, code_challenge, expires_at FROM auth_codes WHERE code = ?",
  )
    .bind(body.code)
    .first<{ user_id: string; code_challenge: string; expires_at: number }>();

  await env.DB.prepare("DELETE FROM auth_codes WHERE code = ?").bind(body.code).run();
  if (!row || row.expires_at < nowSec()) {
    return json({ error: "invalid or expired exchange code" }, 401);
  }

  const computedChallenge = await sha256Base64Url(body.code_verifier);
  if (computedChallenge !== row.code_challenge) {
    return json({ error: "PKCE verification failed" }, 401);
  }

  const user = await env.DB.prepare("SELECT id, email, display_name FROM users WHERE id = ?")
    .bind(row.user_id)
    .first<{ id: string; email: string | null; display_name: string | null }>();
  if (!user) return json({ error: "user not found" }, 404);

  return issueSessionResponse(user.id, body.device_id, env);
}

export async function handleAuthRefresh(req: Request, env: Env): Promise<Response> {
  const body = (await req.json()) as { refresh_token?: string };
  if (!body.refresh_token) return json({ error: "missing refresh_token" }, 400);

  const hash = await sha256Hex(body.refresh_token);
  const row = await env.DB.prepare(
    "SELECT user_id, device_id, expires_at, revoked_at FROM refresh_tokens WHERE token_hash = ?",
  )
    .bind(hash)
    .first<{ user_id: string; device_id: string; expires_at: number; revoked_at: number | null }>();

  if (!row || row.revoked_at !== null || row.expires_at < nowSec()) {
    return json({ error: "invalid or expired refresh token" }, 401);
  }

  const accessToken = await signJwt(
    { sub: row.user_id, did: row.device_id, exp: nowSec() + ACCESS_TOKEN_TTL },
    env.JWT_SECRET,
  );
  return json({ access_token: accessToken });
}

export async function handleAuthLogout(req: Request, env: Env): Promise<Response> {
  const body = (await req.json().catch(() => ({}))) as { refresh_token?: string };
  if (body.refresh_token) {
    const hash = await sha256Hex(body.refresh_token);
    await env.DB.prepare("UPDATE refresh_tokens SET revoked_at = ? WHERE token_hash = ?")
      .bind(nowSec(), hash)
      .run();
  }
  return json({ ok: true });
}

const PASSWORD_PBKDF2_ITERATIONS = 100_000;

async function hashPassword(password: string, salt: Uint8Array): Promise<string> {
  const keyMaterial = await crypto.subtle.importKey(
    "raw",
    new TextEncoder().encode(password),
    "PBKDF2",
    false,
    ["deriveBits"],
  );
  const bits = await crypto.subtle.deriveBits(
    { name: "PBKDF2", salt, iterations: PASSWORD_PBKDF2_ITERATIONS, hash: "SHA-256" },
    keyMaterial,
    256,
  );
  return base64UrlEncode(new Uint8Array(bits));
}

function timingSafeEqualStr(a: string, b: string): boolean {
  if (a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i++) {
    diff |= a.charCodeAt(i) ^ b.charCodeAt(i);
  }
  return diff === 0;
}

async function deriveServerWrapKey(secret: string): Promise<CryptoKey> {
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(`icopy-wrap:${secret}`));
  return crypto.subtle.importKey("raw", digest, { name: "AES-GCM" }, false, ["encrypt", "decrypt"]);
}

async function ensureManagedSyncKey(userId: string, env: Env): Promise<string> {
  const row = await env.DB.prepare("SELECT managed_sync_key FROM users WHERE id = ?")
    .bind(userId)
    .first<{ managed_sync_key: string | null }>();
  const wrapKey = await deriveServerWrapKey(env.JWT_SECRET);

  if (row?.managed_sync_key) {
    try {
      const raw = base64UrlDecode(row.managed_sync_key);
      const iv = raw.slice(0, 12);
      const ct = raw.slice(12);
      const plain = await crypto.subtle.decrypt({ name: "AES-GCM", iv }, wrapKey, ct);
      return base64UrlEncode(new Uint8Array(plain));
    } catch {
      // Re-generate below if wrap key changed
    }
  }

  const amk = new Uint8Array(32);
  crypto.getRandomValues(amk);
  const iv = new Uint8Array(12);
  crypto.getRandomValues(iv);
  const ct = new Uint8Array(await crypto.subtle.encrypt({ name: "AES-GCM", iv }, wrapKey, amk));
  const combined = new Uint8Array(12 + ct.length);
  combined.set(iv, 0);
  combined.set(ct, 12);

  await env.DB.prepare("UPDATE users SET managed_sync_key = ? WHERE id = ?")
    .bind(base64UrlEncode(combined), userId)
    .run();
  return base64UrlEncode(amk);
}

async function issueSessionResponse(
  userId: string,
  deviceId: string,
  env: Env,
): Promise<Response> {
  const user = await env.DB.prepare("SELECT id, email, display_name FROM users WHERE id = ?")
    .bind(userId)
    .first<{ id: string; email: string | null; display_name: string | null }>();
  if (!user) return json({ error: "user not found" }, 404);

  const vault = await env.DB.prepare(
    "SELECT version, key_check_hash, wrapped_amk, kdf_salt, kdf_iterations FROM e2ee_vaults WHERE user_id = ?",
  )
    .bind(userId)
    .first();

  const syncKeyB64 = await ensureManagedSyncKey(userId, env);

  const accessToken = await signJwt(
    { sub: user.id, did: deviceId, exp: nowSec() + ACCESS_TOKEN_TTL },
    env.JWT_SECRET,
  );
  const refreshToken = randomToken(48);
  const refreshHash = await sha256Hex(refreshToken);

  await env.DB.prepare(
    "INSERT INTO refresh_tokens (token_hash, user_id, device_id, expires_at) VALUES (?, ?, ?, ?)",
  )
    .bind(refreshHash, user.id, deviceId, nowSec() + REFRESH_TOKEN_TTL)
    .run();

  return json({
    access_token: accessToken,
    refresh_token: refreshToken,
    sync_key_b64: syncKeyB64,
    user,
    vault: vault ?? null,
  });
}

export async function handlePasswordRegister(req: Request, env: Env): Promise<Response> {
  const body = (await req.json().catch(() => ({}))) as {
    email?: string;
    password?: string;
    display_name?: string;
    device_id?: string;
  };
  const email = (body.email ?? "").trim().toLowerCase();
  const password = body.password ?? "";
  const deviceId = body.device_id ?? "";

  if (!email || !email.includes("@") || email.length > 254) {
    return json({ error: "Please enter a valid email address." }, 400);
  }
  if (password.length < 8 || password.length > 128) {
    return json({ error: "Password must be between 8 and 128 characters." }, 400);
  }
  if (!deviceId) {
    return json({ error: "Missing device identifier." }, 400);
  }

  const existing = await env.DB.prepare("SELECT user_id FROM password_identities WHERE email = ?")
    .bind(email)
    .first<{ user_id: string }>();
  if (existing) {
    return json({ error: "This email is already registered." }, 409);
  }

  const userId = crypto.randomUUID();
  const displayName = (body.display_name ?? "").trim() || email.split("@")[0];
  const salt = new Uint8Array(16);
  crypto.getRandomValues(salt);
  const passwordHash = await hashPassword(password, salt);
  const saltB64 = base64UrlEncode(salt);
  const now = nowSec();

  await env.DB.batch([
    env.DB.prepare("INSERT INTO users (id, email, display_name, created_at) VALUES (?, ?, ?, ?)")
      .bind(userId, email, displayName, now),
    env.DB.prepare(
      "INSERT INTO password_identities (email, user_id, password_hash, password_salt, created_at) VALUES (?, ?, ?, ?, ?)",
    ).bind(email, userId, passwordHash, saltB64, now),
  ]);

  return issueSessionResponse(userId, deviceId, env);
}

export async function handlePasswordLogin(req: Request, env: Env): Promise<Response> {
  const body = (await req.json().catch(() => ({}))) as {
    email?: string;
    password?: string;
    device_id?: string;
  };
  const email = (body.email ?? "").trim().toLowerCase();
  const password = body.password ?? "";
  const deviceId = body.device_id ?? "";

  if (!email || !password || !deviceId) {
    return json({ error: "Please enter your email and password." }, 400);
  }

  const row = await env.DB.prepare(
    "SELECT user_id, password_hash, password_salt FROM password_identities WHERE email = ?",
  )
    .bind(email)
    .first<{ user_id: string; password_hash: string; password_salt: string }>();

  if (!row) {
    return json({ error: "Incorrect email or password." }, 401);
  }

  const computed = await hashPassword(password, base64UrlDecode(row.password_salt));
  if (!timingSafeEqualStr(computed, row.password_hash)) {
    return json({ error: "Incorrect email or password." }, 401);
  }

  return issueSessionResponse(row.user_id, deviceId, env);
}

export async function handleForgotPassword(req: Request, env: Env): Promise<Response> {
  const body = (await req.json().catch(() => ({}))) as { email?: string };
  const email = (body.email ?? "").trim().toLowerCase();
  if (!email || !email.includes("@")) {
    return json({ error: "Please enter a valid email address." }, 400);
  }

  const row = await env.DB.prepare("SELECT user_id FROM password_identities WHERE email = ?")
    .bind(email)
    .first<{ user_id: string }>();
  if (!row) {
    // Always return success-like response to prevent email enumeration
    return json({ ok: true, sent: true });
  }

  const buf = new Uint32Array(1);
  crypto.getRandomValues(buf);
  const code = String(buf[0] % 1_000_000).padStart(6, "0");
  const codeHash = await sha256Hex(`${email}:${code}`);

  await env.DB.prepare(
    "INSERT OR REPLACE INTO password_resets (email, code_hash, expires_at) VALUES (?, ?, ?)",
  )
    .bind(email, codeHash, nowSec() + 15 * 60)
    .run();

  if (!env.RESEND_API_KEY) {
    return json(
      {
        error: "Password reset email is not configured on this server yet.",
      },
      503,
    );
  }

  const from = env.EMAIL_FROM || "ICOPY <onboarding@resend.dev>";
  const mailRes = await fetch("https://api.resend.com/emails", {
    method: "POST",
    headers: {
      Authorization: `Bearer ${env.RESEND_API_KEY}`,
      "Content-Type": "application/json",
    },
    body: JSON.stringify({
      from,
      to: [email],
      subject: `ICOPY password reset code: ${code}`,
      html: `<p>Your ICOPY password reset code is:</p><h2 style="letter-spacing:4px">${code}</h2><p>This code expires in 15 minutes.</p>`,
    }),
  });
  if (!mailRes.ok) {
    return json({ error: "Failed to send password reset email. Please try again." }, 502);
  }
  return json({ ok: true, sent: true });
}

export async function handleResetPassword(req: Request, env: Env): Promise<Response> {
  const body = (await req.json().catch(() => ({}))) as {
    email?: string;
    code?: string;
    new_password?: string;
  };
  const email = (body.email ?? "").trim().toLowerCase();
  const code = (body.code ?? "").trim();
  const newPassword = body.new_password ?? "";

  if (!email || code.length !== 6) {
    return json({ error: "Please enter your email and 6-digit code." }, 400);
  }
  if (newPassword.length < 8 || newPassword.length > 128) {
    return json({ error: "New password must be between 8 and 128 characters." }, 400);
  }

  const resetRow = await env.DB.prepare(
    "SELECT code_hash, expires_at FROM password_resets WHERE email = ?",
  )
    .bind(email)
    .first<{ code_hash: string; expires_at: number }>();

  const expectedHash = await sha256Hex(`${email}:${code}`);
  if (!resetRow || resetRow.expires_at < nowSec() || !timingSafeEqualStr(resetRow.code_hash, expectedHash)) {
    return json({ error: "Invalid or expired verification code." }, 401);
  }

  const identity = await env.DB.prepare("SELECT user_id FROM password_identities WHERE email = ?")
    .bind(email)
    .first<{ user_id: string }>();
  if (!identity) return json({ error: "Account not found." }, 404);

  const salt = new Uint8Array(16);
  crypto.getRandomValues(salt);
  const passwordHash = await hashPassword(newPassword, salt);

  await env.DB.batch([
    env.DB.prepare(
      "UPDATE password_identities SET password_hash = ?, password_salt = ? WHERE email = ?",
    ).bind(passwordHash, base64UrlEncode(salt), email),
    env.DB.prepare("DELETE FROM password_resets WHERE email = ?").bind(email),
    env.DB.prepare("UPDATE refresh_tokens SET revoked_at = ? WHERE user_id = ?").bind(
      nowSec(),
      identity.user_id,
    ),
  ]);

  return json({ ok: true });
}
