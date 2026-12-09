import {
  handleAuthCallback,
  handleAuthExchange,
  handleAuthLogout,
  handleAuthRefresh,
  handleAuthStart,
  handleForgotPassword,
  handlePasswordLogin,
  handlePasswordRegister,
  handleResetPassword,
  requireAuth,
} from "./auth";
import {
  handleAccountDeletePage,
  handleAccountDeleteWebPost,
  handlePrivacyPolicy,
  handleTermsOfService,
} from "./compliance";
import {
  handleDeleteAccount,
  handleGetVault,
  handleListDevices,
  handlePutVault,
  handleRegisterDevice,
  handleRevokeDevice,
} from "./devices";
import {
  handleBlobCapabilities,
  handleDeleteBlob,
  handleGetBlob,
  handlePutBlob,
} from "./blob";
import { AccountHub } from "./hub";
import { Env, json } from "./types";

export { AccountHub };

export default {
  async fetch(req: Request, env: Env): Promise<Response> {
    const url = new URL(req.url);
    const { pathname } = url;

    // Public health & store compliance pages
    if (req.method === "GET" && pathname === "/health") {
      return json({ ok: true, service: "icopy-sync" });
    }
    if (req.method === "GET" && pathname === "/privacy") {
      return handlePrivacyPolicy();
    }
    if (req.method === "GET" && pathname === "/terms") {
      return handleTermsOfService();
    }
    if (req.method === "GET" && pathname === "/account/delete") {
      return handleAccountDeletePage();
    }
    if (req.method === "POST" && pathname === "/account/delete") {
      return handleAccountDeleteWebPost(req, env);
    }

    // Password & OAuth endpoints
    if (req.method === "POST" && pathname === "/auth/register") {
      return handlePasswordRegister(req, env);
    }
    if (req.method === "POST" && pathname === "/auth/login") {
      return handlePasswordLogin(req, env);
    }
    if (req.method === "POST" && pathname === "/auth/forgot-password") {
      return handleForgotPassword(req, env);
    }
    if (req.method === "POST" && pathname === "/auth/reset-password") {
      return handleResetPassword(req, env);
    }
    if (req.method === "GET" && pathname === "/auth/start") {
      return handleAuthStart(req, env);
    }
    if (pathname.startsWith("/auth/callback/")) {
      const provider = pathname.slice("/auth/callback/".length);
      return handleAuthCallback(req, env, provider);
    }
    if (req.method === "POST" && pathname === "/auth/exchange") {
      return handleAuthExchange(req, env);
    }
    if (req.method === "POST" && pathname === "/auth/refresh") {
      return handleAuthRefresh(req, env);
    }
    if (req.method === "POST" && pathname === "/auth/logout") {
      return handleAuthLogout(req, env);
    }

    // Authenticated API endpoints
    const auth = await requireAuth(req, env);
    if (!auth) {
      return json({ error: "unauthorized" }, 401);
    }

    if (req.method === "GET" && pathname === "/api/vault") {
      return handleGetVault(auth, env);
    }
    if (req.method === "PUT" && pathname === "/api/vault") {
      return handlePutVault(req, auth, env);
    }
    if (req.method === "POST" && pathname === "/api/devices/register") {
      return handleRegisterDevice(req, auth, env);
    }
    if (req.method === "GET" && pathname === "/api/devices") {
      return handleListDevices(auth, env);
    }
    if (req.method === "DELETE" && pathname.startsWith("/api/devices/")) {
      const deviceId = pathname.slice("/api/devices/".length);
      return handleRevokeDevice(deviceId, auth, env);
    }
    if (req.method === "DELETE" && pathname === "/api/account") {
      return handleDeleteAccount(auth, env);
    }
    if (req.method === "GET" && pathname === "/api/relay/ws") {
      const stub = env.ACCOUNT_HUB.get(env.ACCOUNT_HUB.idFromName(auth.userId));
      return stub.fetch(req);
    }
    if (req.method === "GET" && pathname === "/api/blob/capabilities") {
      return handleBlobCapabilities(env);
    }
    if (req.method === "PUT" && pathname === "/api/blob") {
      return handlePutBlob(req, auth, env);
    }
    if (req.method === "GET" && pathname.startsWith("/api/blob/")) {
      const blobId = pathname.slice("/api/blob/".length);
      return handleGetBlob(blobId, auth, env);
    }
    if (req.method === "DELETE" && pathname.startsWith("/api/blob/")) {
      const blobId = pathname.slice("/api/blob/".length);
      return handleDeleteBlob(blobId, auth, env);
    }

    return json({ error: "not found" }, 404);
  },
};
