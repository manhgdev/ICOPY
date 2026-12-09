#!/usr/bin/env node
import http from "node:http";
import fs from "node:fs";
import path from "node:path";
import crypto from "node:crypto";
import { spawn } from "node:child_process";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const ROOT_DIR = path.resolve(__dirname, "..");
const SERVER_DIR = path.join(ROOT_DIR, "server");
const WRANGLER_TOML = path.join(SERVER_DIR, "wrangler.toml");
const ROOT_ENV = path.join(ROOT_DIR, ".env");
const PORT = Number(process.env.ICOPY_SETUP_PORT || 43730);
const NO_OPEN = process.argv.includes("--no-open");

let activeJob = {
  running: false,
  phase: "idle",
  steps: [],
  error: null,
  workerUrl: null,
  log: "",
};

function backupFile(filePath) {
  if (!fs.existsSync(filePath)) return;
  try { fs.rmSync(`${filePath}.bk1`, { force: true }); } catch {}
  if (fs.existsSync(`${filePath}.bk2`)) fs.renameSync(`${filePath}.bk2`, `${filePath}.bk1`);
  if (fs.existsSync(`${filePath}.bk3`)) fs.renameSync(`${filePath}.bk3`, `${filePath}.bk2`);
  fs.copyFileSync(filePath, `${filePath}.bk3`);
}

function readTomlVar(key) {
  if (!fs.existsSync(WRANGLER_TOML)) return "";
  const text = fs.readFileSync(WRANGLER_TOML, "utf8");
  const m = text.match(new RegExp(`^${key}\\s*=\\s*"([^"]*)"`, "m"));
  return m ? m[1] : "";
}

function setTomlVar(key, value) {
  backupFile(WRANGLER_TOML);
  let text = fs.readFileSync(WRANGLER_TOML, "utf8");
  const escaped = value.replace(/\\/g, "\\\\").replace(/"/g, '\\"');
  const re = new RegExp(`^(${key}\\s*=\\s*)"[^"]*"`, "m");
  if (re.test(text)) {
    text = text.replace(re, `$1"${escaped}"`);
  } else {
    text += `\n${key} = "${escaped}"\n`;
  }
  fs.writeFileSync(WRANGLER_TOML, text, "utf8");
}

function readDotenv(key) {
  if (!fs.existsSync(ROOT_ENV)) return "";
  const text = fs.readFileSync(ROOT_ENV, "utf8");
  for (const line of text.split(/\r?\n/)) {
    const t = line.trim();
    if (!t || t.startsWith("#")) continue;
    const eq = t.indexOf("=");
    if (eq === -1) continue;
    if (t.slice(0, eq).trim() === key) {
      return t.slice(eq + 1).trim().replace(/^["']|["']$/g, "");
    }
  }
  return "";
}

function setDotenv(key, value) {
  if (fs.existsSync(ROOT_ENV)) backupFile(ROOT_ENV);
  let text = fs.existsSync(ROOT_ENV) ? fs.readFileSync(ROOT_ENV, "utf8") : "";
  const re = new RegExp(`^\\s*(?:export\\s+)?${key}\\s*=.*$`, "m");
  if (!value) {
    text = text.replace(re, "").replace(/\n{3,}/g, "\n\n").trim();
    fs.writeFileSync(ROOT_ENV, text ? text + "\n" : "", "utf8");
    return;
  }
  const line = `${key}=${value}`;
  if (re.test(text)) {
    text = text.replace(re, line);
  } else {
    if (text && !text.endsWith("\n")) text += "\n";
    text += line + "\n";
  }
  fs.writeFileSync(ROOT_ENV, text, "utf8");
}

function stripAnsi(str) {
  return String(str || "").replace(/\x1b\[[0-9;]*m/g, "");
}

function runCmd(cmd, args, { cwd = SERVER_DIR, stdinText = null, timeoutMs = 180000 } = {}) {
  return new Promise((resolve) => {
    const child = spawn(cmd, args, {
      cwd,
      env: { ...process.env, CI: "0" },
      stdio: ["pipe", "pipe", "pipe"],
    });
    let out = "";
    const timer = setTimeout(() => {
      child.kill("SIGTERM");
      out += "\n[Quá thời gian chờ]";
    }, timeoutMs);
    child.stdout.on("data", (d) => (out += d.toString()));
    child.stderr.on("data", (d) => (out += d.toString()));
    if (stdinText !== null) {
      child.stdin.write(stdinText);
    }
    child.stdin.end();
    child.on("close", (code) => {
      clearTimeout(timer);
      resolve({ code: code ?? 1, out });
    });
  });
}

async function checkCloudflareAuth() {
  const res = await runCmd("npx", ["wrangler", "whoami"], { timeoutMs: 20000 });
  const notAuth = /not authenticated|please run.*wrangler login/i.test(res.out);
  const emailMatch = res.out.match(/email\s+([^\s.]+@[^\s]+?)(?:\.|\s|$)/i);
  const authenticated = !notAuth && /associated with the email|Account ID|Account Name/i.test(res.out);
  return { authenticated, email: emailMatch ? emailMatch[1] : null };
}

function setStep(id, state, note = "") {
  const s = activeJob.steps.find((x) => x.id === id);
  if (s) {
    s.state = state;
    if (note) s.note = note;
  }
}

async function runAutoSetup() {
  activeJob = {
    running: true,
    phase: "running",
    error: null,
    workerUrl: null,
    log: "",
    steps: [
      { id: "auth", label: "Đăng nhập tài khoản Cloudflare", state: "running", note: "" },
      { id: "db", label: "Tạo cơ sở dữ liệu miễn phí", state: "pending", note: "" },
      { id: "deploy", label: "Khởi chạy máy chủ đồng bộ của bạn", state: "pending", note: "" },
      { id: "secret", label: "Tạo khóa bảo mật & bật trong ICOPY", state: "pending", note: "" },
    ],
  };

  try {
    // 1. Auth
    let auth = await checkCloudflareAuth();
    if (!auth.authenticated) {
      setStep("auth", "running", "Đang mở trình duyệt — hãy bấm Allow trên Cloudflare...");
      const loginRes = await runCmd("npx", ["wrangler", "login"], { timeoutMs: 180000 });
      activeJob.log += loginRes.out + "\n";
      auth = await checkCloudflareAuth();
      if (!auth.authenticated) {
        throw new Error("Chưa hoàn tất đăng nhập Cloudflare. Hãy bấm Allow trên trình duyệt rồi thử lại.");
      }
    }
    setStep("auth", "done", auth.email || "Đã kết nối");

    // 2. D1 database + migrate
    setStep("db", "running", "Đang kiểm tra / khởi tạo...");
    let dbId = "";
    const listRes = await runCmd("npx", ["wrangler", "d1", "list", "--json"]);
    try {
      const items = JSON.parse(listRes.out);
      const found = items.find((i) => i.name === "icopy-sync");
      if (found?.uuid) dbId = found.uuid;
    } catch {}
    if (!dbId) {
      const createRes = await runCmd("npx", ["wrangler", "d1", "create", "icopy-sync"]);
      activeJob.log += createRes.out + "\n";
      const m = createRes.out.match(/database_id\s*=\s*"([^"]+)"/);
      if (!m) throw new Error("Không tạo được cơ sở dữ liệu D1 trên Cloudflare.");
      dbId = m[1];
    }
    setTomlVar("database_id", dbId);

    const migRes = await runCmd("npx", ["wrangler", "d1", "migrations", "apply", "icopy-sync", "--remote"], {
      stdinText: "y\n",
    });
    activeJob.log += migRes.out + "\n";
    if (migRes.code !== 0) throw new Error("Không khởi tạo được bảng dữ liệu D1.");
    setStep("db", "done", "Sẵn sàng");

    // 3. Deploy Worker
    setStep("deploy", "running", "Đang tải máy chủ lên Cloudflare...");
    const depRes = await runCmd("npx", ["wrangler", "deploy"]);
    activeJob.log += depRes.out + "\n";
    if (depRes.code !== 0) {
      if (/verify your email|10034/i.test(depRes.out)) {
        throw new Error("Tài khoản Cloudflare chưa xác minh email (lỗi 10034). Hãy mở hộp thư bấm link xác nhận từ Cloudflare (hoặc vào dash.cloudflare.com gửi lại email xác minh) rồi bấm lại Bước 1!");
      }
      if (/workers\.dev subdomain|10063/i.test(depRes.out)) {
        throw new Error("Bạn chưa tạo subdomain *.workers.dev miễn phí. Mở dash.cloudflare.com → Workers & Pages để đặt tên subdomain rồi bấm lại Bước 1!");
      }
      const errLine = stripAnsi(depRes.out).split(/\r?\n/).find((l) => /\[ERROR\]|failed|code:/i.test(l)) || "";
      throw new Error("Không deploy được lên Cloudflare. " + errLine.trim());
    }
    const urlMatch = depRes.out.match(/https:\/\/[a-zA-Z0-9._-]+\.workers\.dev/);
    if (!urlMatch) throw new Error("Deploy xong nhưng không đọc được đường dẫn *.workers.dev.");
    const workerUrl = urlMatch[0];
    setTomlVar("PUBLIC_BASE_URL", workerUrl);
    activeJob.workerUrl = workerUrl;
    setStep("deploy", "done", workerUrl);

    // 4. JWT_SECRET + redeploy with PUBLIC_BASE_URL + write .env
    setStep("secret", "running", "Đang tạo khóa bảo mật & lưu cấu hình...");
    const jwtSecret = crypto.randomBytes(48).toString("base64");
    const jwtRes = await runCmd("npx", ["wrangler", "secret", "put", "JWT_SECRET"], { stdinText: jwtSecret });
    activeJob.log += jwtRes.out + "\n";
    const dep2 = await runCmd("npx", ["wrangler", "deploy"]);
    activeJob.log += dep2.out + "\n";
    setDotenv("ICOPY_SYNC_SERVER", workerUrl);
    setStep("secret", "done", "Đã kích hoạt trong .env");

    activeJob.phase = "done";
  } catch (err) {
    activeJob.phase = "error";
    activeJob.error = err?.message || String(err);
    for (const s of activeJob.steps) {
      if (s.state === "running") s.state = "error";
    }
  } finally {
    activeJob.running = false;
  }
}

async function readBody(req) {
  const chunks = [];
  for await (const chunk of req) chunks.push(chunk);
  if (!chunks.length) return {};
  return JSON.parse(Buffer.concat(chunks).toString("utf8"));
}

function sendJson(res, data, status = 200) {
  res.writeHead(status, {
    "Content-Type": "application/json; charset=utf-8",
    "Cache-Control": "no-store",
  });
  res.end(JSON.stringify(data));
}

const HTML = `<!doctype html>
<html lang="vi">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width,initial-scale=1" />
<title>ICOPY — Bật đồng bộ Cloud miễn phí</title>
<style>
  :root {
    --bg: #f8fafc; --card: rgba(255,255,255,0.95); --surface: #f1f5f9;
    --border: rgba(15,23,42,0.08); --text: #0f172a; --muted: #64748b;
    --blue: #2563eb; --mint: #10b981; --danger: #ef4444;
  }
  * { box-sizing: border-box; }
  body {
    margin: 0; min-height: 100vh; padding: 32px 16px 48px;
    font-family: -apple-system, BlinkMacSystemFont, "SF Pro Display", "Segoe UI", Roboto, sans-serif;
    color: var(--text);
    background:
      radial-gradient(520px 320px at 10% 0%, rgba(37,99,235,0.09), transparent 68%),
      radial-gradient(520px 320px at 90% 0%, rgba(16,185,129,0.09), transparent 68%),
      var(--bg);
  }
  .wrap { max-width: 560px; margin: 0 auto; }
  .hero { text-align: center; margin-bottom: 22px; }
  .emblem {
    width: 56px; height: 56px; border-radius: 18px; margin: 0 auto 14px;
    background: linear-gradient(135deg, var(--blue), var(--mint)); color: #fff;
    display: grid; place-items: center; box-shadow: 0 12px 26px rgba(37,99,235,0.24);
  }
  .hero h1 { margin: 0 0 6px; font-size: 24px; font-weight: 800; letter-spacing: -0.02em; }
  .hero p { margin: 0; font-size: 14px; color: var(--muted); line-height: 1.5; }
  .card {
    background: var(--card); border: 1px solid var(--border); border-radius: 24px;
    padding: 22px 24px; margin-bottom: 14px;
    box-shadow: 0 14px 36px rgba(15,23,42,0.06);
  }
  .card.dim { opacity: 0.55; pointer-events: none; }
  .step-tag {
    display: inline-flex; align-items: center; gap: 6px; font-size: 11.5px; font-weight: 800;
    text-transform: uppercase; letter-spacing: .5px; color: var(--blue);
    background: #eff6ff; padding: 4px 10px; border-radius: 999px; margin-bottom: 8px;
  }
  .step-tag.done { background: #ecfdf5; color: #047857; }
  h2 { margin: 0 0 6px; font-size: 17px; font-weight: 700; }
  p.sub { margin: 0 0 16px; font-size: 13.5px; color: var(--muted); line-height: 1.5; }
  .big-btn {
    width: 100%; height: 48px; border: 0; border-radius: 14px; font: inherit;
    font-size: 14.5px; font-weight: 700; cursor: pointer; color: #fff;
    background: linear-gradient(135deg, var(--blue), var(--mint));
    box-shadow: 0 8px 20px rgba(37,99,235,0.22);
    display: flex; align-items: center; justify-content: center; gap: 8px;
    transition: transform .12s, opacity .15s;
  }
  .big-btn:hover { transform: translateY(-1px); }
  .big-btn:disabled { opacity: .6; cursor: not-allowed; transform: none; }
  .checklist { list-style: none; padding: 0; margin: 16px 0 0; display: flex; flex-direction: column; gap: 9px; }
  .checklist li {
    display: flex; align-items: center; justify-content: space-between; gap: 10px;
    padding: 10px 12px; border-radius: 13px; background: var(--surface); font-size: 13px;
  }
  .st-left { display: flex; align-items: center; gap: 9px; font-weight: 600; }
  .st-note { font-size: 11.5px; color: var(--muted); max-width: 220px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .dot { width: 18px; height: 18px; border-radius: 50%; display: grid; place-items: center; font-size: 11px; flex-shrink: 0; }
  .dot.pending { background: #e2e8f0; color: #94a3b8; }
  .dot.running { background: #dbeafe; color: var(--blue); animation: pulse 1s infinite; }
  .dot.done { background: #d1fae5; color: #059669; }
  .dot.error { background: #fee2e2; color: var(--danger); }
  @keyframes pulse { 0%,100%{opacity:1} 50%{opacity:.4} }
  .err-box {
    margin-top: 12px; padding: 11px 13px; border-radius: 12px; background: #fef2f2;
    color: #b91c1c; font-size: 13px; font-weight: 500; display: none;
  }
  .tabs { display: grid; grid-template-columns: 1fr 1fr; gap: 6px; background: var(--surface); padding: 4px; border-radius: 13px; margin-bottom: 14px; }
  .tab { border: 0; background: transparent; padding: 8px; border-radius: 10px; font: inherit; font-size: 13px; font-weight: 600; color: var(--muted); cursor: pointer; }
  .tab.active { background: #fff; color: var(--blue); box-shadow: 0 1px 4px rgba(15,23,42,0.08); }
  .mini-steps { background: #f8fafc; border: 1px solid var(--border); border-radius: 14px; padding: 12px 14px; margin-bottom: 12px; }
  .copy-line { display: flex; align-items: center; justify-content: space-between; gap: 8px; margin: 7px 0; font-size: 12.5px; }
  .copy-line code { background: #fff; border: 1px solid var(--border); padding: 4px 8px; border-radius: 8px; flex: 1; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: 11.5px; }
  .btn-xs { border: 1px solid var(--border); background: #fff; color: var(--blue); border-radius: 8px; padding: 5px 10px; font: inherit; font-size: 11.5px; font-weight: 700; cursor: pointer; white-space: nowrap; text-decoration: none; }
  .btn-xs:hover { background: #eff6ff; }
  input {
    width: 100%; padding: 11px 13px; border-radius: 12px; border: 1px solid var(--border);
    background: var(--surface); font: inherit; font-size: 13.5px; margin-bottom: 10px; outline: none;
  }
  input:focus { border-color: var(--blue); background: #fff; }
  .foot { display: flex; justify-content: space-between; align-items: center; font-size: 12px; color: var(--muted); padding: 4px 6px; }
  .foot a, .foot button { border: 0; background: none; color: var(--muted); font: inherit; cursor: pointer; text-decoration: none; }
  .foot a:hover, .foot button:hover { color: var(--blue); }
  pre.log { display: none; margin-top: 12px; padding: 12px; border-radius: 14px; background: #0f172a; color: #cbd5e1; font-size: 11.5px; max-height: 200px; overflow: auto; white-space: pre-wrap; }
  pre.log.open { display: block; }
  .toast {
    position: fixed; bottom: 20px; left: 50%; transform: translateX(-50%);
    background: #0f172a; color: #fff; padding: 9px 16px; border-radius: 999px;
    font-size: 13px; font-weight: 600; display: none;
  }
</style>
</head>
<body>
<div class="wrap">
  <div class="hero">
    <div class="emblem">
      <svg width="26" height="26" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round"><path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71"/><path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71"/></svg>
    </div>
    <h1>Bật đồng bộ Cloud miễn phí</h1>
    <p>Chỉ 2 bước đơn giản · Miễn phí 100% trên Cloudflare · Không cần thẻ tín dụng</p>
  </div>

  <!-- STEP 1: 1-CLICK AUTO SETUP -->
  <div class="card">
    <span class="step-tag" id="step1Tag">Bước 1 / 2</span>
    <h2>Tự động tạo máy chủ riêng trên Cloudflare</h2>
    <p class="sub" id="step1Sub">Bấm 1 nút bên dưới — trình duyệt sẽ mở Cloudflare để bạn bấm <b>Allow</b>, mọi bước còn lại sẽ tự chạy hết.</p>
    <button class="big-btn" id="autoBtn" onclick="startAutoSetup()">⚡ Bắt đầu tự động cài đặt</button>
    <ul class="checklist" id="stepList" style="display:none"></ul>
    <div class="err-box" id="err1"></div>
  </div>

  <!-- STEP 2: OAUTH (OPTIONAL — EMAIL/PASSWORD ALREADY WORKS AFTER STEP 1) -->
  <div class="card dim" id="step2Card">
    <span class="step-tag" id="step2Tag">Bước 2 (Tùy chọn)</span>
    <h2>Thêm đăng nhập bằng GitHub / Google</h2>
    <p class="sub"><b>Email + Mật khẩu đã dùng được ngay sau Bước 1!</b> Chỉ cần làm bước này nếu bạn muốn bấm thêm nút đăng nhập nhanh bằng GitHub hoặc Google.</p>

    <div class="tabs">
      <button class="tab active" id="tabGh" onclick="switchTab('gh')">GitHub (Nhanh nhất)</button>
      <button class="tab" id="tabGg" onclick="switchTab('gg')">Google</button>
    </div>

    <div id="panelGh">
      <div class="mini-steps">
        <div class="copy-line">
          <span><b>1.</b> Mở trang tạo app:</span>
          <a class="btn-xs" href="https://github.com/settings/applications/new" target="_blank">Mở GitHub ↗</a>
        </div>
        <div class="copy-line">
          <span><b>2.</b> Homepage:</span>
          <code id="ghHome">...</code>
          <button class="btn-xs" onclick="copyEl('ghHome')">Chép</button>
        </div>
        <div class="copy-line">
          <span><b>3.</b> Callback:</span>
          <code id="ghCb">...</code>
          <button class="btn-xs" onclick="copyEl('ghCb')">Chép</button>
        </div>
      </div>
      <input id="ghId" placeholder="Dán GitHub Client ID vào đây" />
      <input id="ghSecret" type="password" placeholder="Dán GitHub Client Secret vào đây" />
    </div>

    <div id="panelGg" style="display:none">
      <div class="mini-steps">
        <div class="copy-line">
          <span><b>1.</b> Mở Google Cloud:</span>
          <a class="btn-xs" href="https://console.cloud.google.com/apis/credentials" target="_blank">Mở Google ↗</a>
        </div>
        <div class="copy-line">
          <span><b>2.</b> Redirect URI:</span>
          <code id="ggCb">...</code>
          <button class="btn-xs" onclick="copyEl('ggCb')">Chép</button>
        </div>
      </div>
      <input id="ggId" placeholder="Dán Google Client ID vào đây" />
      <input id="ggSecret" type="password" placeholder="Dán Google Client Secret vào đây" />
    </div>

    <button class="big-btn" id="oauthBtn" onclick="saveOAuth()">✓ Hoàn tất & Mở ICOPY</button>
    <div class="err-box" id="err2"></div>
  </div>

  <div class="foot">
    <button onclick="document.getElementById('techLog').classList.toggle('open')">Xem log kỹ thuật</button>
    <div>
      <button onclick="logoutCloudflare()">Đổi tài khoản Cloudflare</button>
      &nbsp;·&nbsp;
      <a href="http://127.0.0.1:43728/" target="_blank">Mở ICOPY ↗</a>
      &nbsp;·&nbsp;
      <button onclick="disableCloud()">Tắt Cloud</button>
    </div>
  </div>
  <pre class="log" id="techLog"></pre>
</div>
<div class="toast" id="toast"></div>

<script>
let pollTimer = null;

function showToast(msg) {
  const t = document.getElementById('toast');
  t.textContent = msg;
  t.style.display = 'block';
  setTimeout(() => (t.style.display = 'none'), 2400);
}
function copyEl(id) {
  const val = document.getElementById(id).textContent;
  navigator.clipboard?.writeText(val);
  showToast('Đã sao chép!');
}
function switchTab(which) {
  document.getElementById('tabGh').classList.toggle('active', which === 'gh');
  document.getElementById('tabGg').classList.toggle('active', which === 'gg');
  document.getElementById('panelGh').style.display = which === 'gh' ? '' : 'none';
  document.getElementById('panelGg').style.display = which === 'gg' ? '' : 'none';
}

function renderJob(job) {
  if (!job || !job.steps || !job.steps.length) return;
  const ul = document.getElementById('stepList');
  ul.style.display = '';
  ul.innerHTML = job.steps.map(s => {
    const icon = s.state === 'done' ? '✓' : (s.state === 'error' ? '!' : (s.state === 'running' ? '●' : '·'));
    return \`<li><span class="st-left"><span class="dot \${s.state}">\${icon}</span>\${s.label}</span><span class="st-note">\${s.note || ''}</span></li>\`;
  }).join('');
  if (job.log) document.getElementById('techLog').textContent = job.log;
  const errBox = document.getElementById('err1');
  if (job.error) {
    errBox.textContent = job.error;
    errBox.style.display = 'block';
  } else {
    errBox.style.display = 'none';
  }
}

async function refresh() {
  const res = await fetch('/api/status');
  const st = await res.json();
  const ready = st.public_base_url && st.public_base_url.startsWith('https://') && st.database_id && !st.database_id.includes('REPLACE_WITH');

  if (ready) {
    const t = document.getElementById('step1Tag');
    t.textContent = '✓ Bước 1 xong';
    t.classList.add('done');
    document.getElementById('step1Sub').innerHTML = 'Máy chủ của bạn đã chạy tại <b>' + st.public_base_url + '</b>.';
    document.getElementById('autoBtn').textContent = '↻ Chạy lại tự động cài đặt';
    document.getElementById('step2Card').classList.remove('dim');
    document.getElementById('ghHome').textContent = st.public_base_url;
    document.getElementById('ghCb').textContent = st.public_base_url + '/auth/callback/github';
    document.getElementById('ggCb').textContent = st.public_base_url + '/auth/callback/google';
  }
  if (st.github_client_id && !document.getElementById('ghId').value) document.getElementById('ghId').value = st.github_client_id;
  if (st.google_client_id && !document.getElementById('ggId').value) document.getElementById('ggId').value = st.google_client_id;
  if (st.github_client_id || st.google_client_id) {
    const t2 = document.getElementById('step2Tag');
    t2.textContent = '✓ Bước 2 xong';
    t2.classList.add('done');
  }
  if (st.job && st.job.steps?.length) {
    renderJob(st.job);
    document.getElementById('autoBtn').disabled = !!st.job.running;
    if (!st.job.running && pollTimer) {
      clearInterval(pollTimer);
      pollTimer = null;
    }
  }
}

async function startAutoSetup() {
  document.getElementById('autoBtn').disabled = true;
  document.getElementById('err1').style.display = 'none';
  await fetch('/api/auto-setup', { method: 'POST' });
  pollTimer = setInterval(refresh, 1000);
  refresh();
}

async function saveOAuth() {
  const btn = document.getElementById('oauthBtn');
  const errBox = document.getElementById('err2');
  errBox.style.display = 'none';
  const payload = {
    github_client_id: document.getElementById('ghId').value.trim(),
    github_client_secret: document.getElementById('ghSecret').value.trim(),
    google_client_id: document.getElementById('ggId').value.trim(),
    google_client_secret: document.getElementById('ggSecret').value.trim(),
  };
  if (!payload.github_client_id && !payload.google_client_id) {
    errBox.textContent = 'Vui lòng dán ít nhất GitHub Client ID hoặc Google Client ID.';
    errBox.style.display = 'block';
    return;
  }
  btn.disabled = true;
  btn.textContent = 'Đang lưu & cập nhật máy chủ...';
  try {
    const res = await fetch('/api/oauth-deploy', {
      method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(payload)
    });
    const data = await res.json();
    if (!res.ok) throw new Error(data.error || 'Lỗi cập nhật');
    document.getElementById('techLog').textContent = data.log || '';
    showToast('Hoàn tất! Tải lại ICOPY để đăng nhập ngay.');
    await refresh();
  } catch (e) {
    errBox.textContent = e.message;
    errBox.style.display = 'block';
  }
  btn.disabled = false;
  btn.textContent = '✓ Hoàn tất & Mở ICOPY';
}

async function disableCloud() {
  await fetch('/api/save-env', {
    method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ url: '' })
  });
  showToast('Đã tắt Cloud — ICOPY quay về chế độ thuần LAN.');
  refresh();
}
async function logoutCloudflare() {
  await fetch('/api/cf-logout', { method: 'POST' });
  showToast('Đã đăng xuất Cloudflare — bấm Bước 1 để đăng nhập tài khoản khác.');
  refresh();
}

refresh();
</script>
</body>
</html>`;

const server = http.createServer(async (req, res) => {
  const url = new URL(req.url || "/", `http://127.0.0.1:${PORT}`);
  try {
    if (req.method === "GET" && url.pathname === "/") {
      res.writeHead(200, { "Content-Type": "text/html; charset=utf-8", "Cache-Control": "no-store" });
      res.end(HTML);
      return;
    }
    if (req.method === "GET" && url.pathname === "/api/status") {
      return sendJson(res, {
        database_id: readTomlVar("database_id"),
        public_base_url: readTomlVar("PUBLIC_BASE_URL"),
        github_client_id: readTomlVar("GITHUB_CLIENT_ID"),
        google_client_id: readTomlVar("GOOGLE_CLIENT_ID"),
        env_sync_server: readDotenv("ICOPY_SYNC_SERVER"),
        job: activeJob,
      });
    }
    if (req.method === "POST" && url.pathname === "/api/auto-setup") {
      if (!activeJob.running) {
        runAutoSetup();
      }
      return sendJson(res, { started: true });
    }
    if (req.method === "POST" && url.pathname === "/api/oauth-deploy") {
      const cf = await checkCloudflareAuth();
      if (!cf.authenticated) {
        return sendJson(res, { error: "Chưa đăng nhập Cloudflare. Hãy chạy Bước 1 trước." }, 400);
      }
      const body = await readBody(req);
      let log = "";
      if (body.github_client_id) {
        setTomlVar("GITHUB_CLIENT_ID", body.github_client_id);
        log += "✓ GITHUB_CLIENT_ID saved\n";
      }
      if (body.github_client_secret) {
        const r = await runCmd("npx", ["wrangler", "secret", "put", "GITHUB_CLIENT_SECRET"], { stdinText: body.github_client_secret });
        log += "✓ GITHUB_CLIENT_SECRET: " + (r.code === 0 ? "OK" : r.out) + "\n";
      }
      if (body.google_client_id) {
        setTomlVar("GOOGLE_CLIENT_ID", body.google_client_id);
        log += "✓ GOOGLE_CLIENT_ID saved\n";
      }
      if (body.google_client_secret) {
        const r = await runCmd("npx", ["wrangler", "secret", "put", "GOOGLE_CLIENT_SECRET"], { stdinText: body.google_client_secret });
        log += "✓ GOOGLE_CLIENT_SECRET: " + (r.code === 0 ? "OK" : r.out) + "\n";
      }
      const depRes = await runCmd("npx", ["wrangler", "deploy"]);
      log += "\n" + depRes.out;
      if (depRes.code !== 0) return sendJson(res, { error: "Deploy thất bại.\n" + log }, 500);
      const pubUrl = readTomlVar("PUBLIC_BASE_URL");
      if (pubUrl && pubUrl.startsWith("https://")) {
        setDotenv("ICOPY_SYNC_SERVER", pubUrl);
      }
      return sendJson(res, { ok: true, log });
    }
    if (req.method === "POST" && url.pathname === "/api/cf-logout") {
      const r = await runCmd("npx", ["wrangler", "logout"]);
      activeJob = { running: false, phase: "idle", steps: [], error: null, workerUrl: null, log: r.out };
      return sendJson(res, { ok: true });
    }
    if (req.method === "POST" && url.pathname === "/api/save-env") {
      const body = await readBody(req);
      const val = String(body.url || "").trim().replace(/\/$/, "");
      setDotenv("ICOPY_SYNC_SERVER", val);
      return sendJson(res, { ok: true, url: val });
    }
    sendJson(res, { error: "Not found" }, 404);
  } catch (err) {
    sendJson(res, { error: err?.message || String(err) }, 500);
  }
});

server.listen(PORT, "127.0.0.1", () => {
  const url = `http://127.0.0.1:${PORT}`;
  console.log(`ICOPY Cloudflare Setup UI: ${url}`);
  if (!NO_OPEN) {
    const opener = process.platform === "darwin" ? "open" : process.platform === "win32" ? "start" : "xdg-open";
    spawn(opener, [url], { stdio: "ignore", detached: true }).unref();
  }
});
