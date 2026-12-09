import { Env, html } from "./types";

const BASE_CSS = `
  body { font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif; max-width: 720px; margin: 40px auto; padding: 0 20px; line-height: 1.6; color: #1e293b; }
  h1 { font-size: 1.8rem; margin-bottom: 0.5rem; }
  h2 { font-size: 1.2rem; margin-top: 1.8rem; }
  .card { background: #f8fafc; border: 1px solid #e2e8f0; border-radius: 12px; padding: 20px; margin: 20px 0; }
  button { background: #dc2626; color: white; border: none; padding: 10px 18px; border-radius: 8px; font-weight: 600; cursor: pointer; }
  input { width: 100%; padding: 10px; border: 1px solid #cbd5e1; border-radius: 8px; margin: 8px 0 16px; box-sizing: border-box; }
`;

export function handlePrivacyPolicy(): Response {
  return html(`<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>ICOPY Privacy Policy</title><style>${BASE_CSS}</style></head>
<body>
  <h1>ICOPY Privacy Policy</h1>
  <p>Last updated: 2026-12-09</p>
  <div class="card">
    <strong>Zero-Knowledge End-to-End Encryption (E2EE)</strong>:
    Clipboard text, URLs, and images relayed through ICOPY Cloud Sync are encrypted on your device using AES-256-GCM before transmission. The relay server forwards encrypted packets in memory only and <strong>never stores clipboard history on disk</strong>.
  </div>
  <h2>1. Data We Collect (Only When You Sign In)</h2>
  <ul>
    <li><strong>Account Identifier</strong>: OAuth provider ID and email address (Google, GitHub, or Sign in with Apple).</li>
    <li><strong>Device Metadata</strong>: Device display name, platform, public TLS certificate, and client-signed HMAC tag for automatic peer pairing.</li>
    <li><strong>E2EE Key Metadata</strong>: Key verification hash and optional passphrase-wrapped key blob (cannot be decrypted by ICOPY).</li>
  </ul>
  <h2>2. Local LAN Mode (No Account Required)</h2>
  <p>When using ICOPY in Local LAN mode without signing in, zero data is sent to any external server.</p>
  <h2>3. Account Deletion</h2>
  <p>You can permanently delete your account and all associated metadata at any time inside the ICOPY app (Settings &rarr; Delete Account) or via our web portal at <a href="/account/delete">/account/delete</a>.</p>
</body>
</html>`);
}

export function handleTermsOfService(): Response {
  return html(`<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>ICOPY Terms of Service</title><style>${BASE_CSS}</style></head>
<body>
  <h1>ICOPY Terms of Service</h1>
  <p>ICOPY is provided as-is to synchronize clipboard items and web links between your own devices. You are responsible for safeguarding your E2EE Recovery Key; because ICOPY is zero-knowledge, lost Recovery Keys cannot be recovered by the server.</p>
</body>
</html>`);
}

export function handleAccountDeletePage(): Response {
  return html(`<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Delete ICOPY Account</title><style>${BASE_CSS}</style></head>
<body>
  <h1>Delete Your ICOPY Account</h1>
  <div class="card">
    <p>Deleting your ICOPY account permanently removes your user record, OAuth links, registered devices, E2EE vault metadata, and active sessions immediately.</p>
    <p><strong>Recommended</strong>: Open the ICOPY app &rarr; Settings &rarr; Account &rarr; <em>Delete Account</em>.</p>
    <p>If you have uninstalled the app, paste your active Access Token or sign in via the ICOPY app to trigger deletion:</p>
    <form method="POST" action="/account/delete">
      <label for="token">Access Token (Bearer)</label>
      <input id="token" name="token" type="password" required placeholder="Paste access token..." />
      <button type="submit">Permanently Delete Account</button>
    </form>
  </div>
</body>
</html>`);
}

export async function handleAccountDeleteWebPost(req: Request, env: Env): Promise<Response> {
  const form = await req.formData();
  const token = String(form.get("token") ?? "").trim();
  if (!token) {
    return html("<h1>Missing token</h1>", 400);
  }
  const { verifyJwt } = await import("./auth");
  const { handleDeleteAccount } = await import("./devices");
  const auth = await verifyJwt(token, env.JWT_SECRET);
  if (!auth) {
    return html("<h1>Invalid or expired token</h1><p>Please sign in via the ICOPY app to delete your account.</p>", 401);
  }
  await handleDeleteAccount(auth, env);
  return html("<h1>Account Deleted</h1><p>Your ICOPY account and all associated device records have been permanently deleted.</p>");
}
