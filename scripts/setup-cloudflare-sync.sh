#!/usr/bin/env bash
set -euo pipefail

# Interactive 1-command setup for ICOPY Sync Server on Cloudflare Free Tier
# (Workers + D1 + SQLite Durable Objects — no credit card required).

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
SERVER_DIR="$ROOT_DIR/server"
WRANGLER_TOML="$SERVER_DIR/wrangler.toml"
ROOT_ENV="$ROOT_DIR/.env"

c_bold='\033[1m'
c_blue='\033[34m'
c_green='\033[32m'
c_yellow='\033[33m'
c_red='\033[31m'
c_reset='\033[0m'

info()  { printf "${c_blue}==>${c_reset} ${c_bold}%s${c_reset}\n" "$*"; }
ok()    { printf "${c_green}✓${c_reset} %s\n" "$*"; }
warn()  { printf "${c_yellow}!${c_reset} %s\n" "$*"; }
err()   { printf "${c_red}✗${c_reset} %s\n" "$*" >&2; }

backup_file() {
  local f="$1"
  [[ -f "$f" ]] || return 0
  rm -f "${f}.bk1"
  [[ -f "${f}.bk2" ]] && mv "${f}.bk2" "${f}.bk1"
  [[ -f "${f}.bk3" ]] && mv "${f}.bk3" "${f}.bk2"
  cp -p "$f" "${f}.bk3"
}

set_toml_var() {
  local key="$1" value="$2"
  python3 - "$WRANGLER_TOML" "$key" "$value" <<'PY'
import re, sys, pathlib
p = pathlib.Path(sys.argv[1])
key, val = sys.argv[2], sys.argv[3]
text = p.read_text(encoding="utf-8")
escaped = val.replace("\\", "\\\\").replace('"', '\\"')
pattern = re.compile(rf'^({re.escape(key)}\s*=\s*)"[^"]*"', re.M)
if pattern.search(text):
    text = pattern.sub(rf'\1"{escaped}"', text, count=1)
else:
    text += f'\n{key} = "{escaped}"\n'
p.write_text(text, encoding="utf-8")
PY
}

set_dotenv_var() {
  local file="$1" key="$2" value="$3"
  [[ -f "$file" ]] && backup_file "$file"
  python3 - "$file" "$key" "$value" <<'PY'
import re, sys, pathlib
p = pathlib.Path(sys.argv[1])
key, val = sys.argv[2], sys.argv[3]
text = p.read_text(encoding="utf-8") if p.exists() else ""
line = f"{key}={val}"
pattern = re.compile(rf'^\s*(?:export\s+)?{re.escape(key)}\s*=.*$', re.M)
if pattern.search(text):
    text = pattern.sub(line, text, count=1)
else:
    if text and not text.endswith("\n"):
        text += "\n"
    text += line + "\n"
p.write_text(text, encoding="utf-8")
PY
}

# By default launches the interactive local Web Setup UI (http://127.0.0.1:43730).
# Pass `--cli` to run in terminal-only mode.
if [[ "${1:-}" != "--cli" ]]; then
  exec node "$ROOT_DIR/scripts/cloudflare-setup-ui.mjs" "$@"
fi

echo ""
printf "${c_bold}ICOPY — Quick Cloudflare Sync Server Setup (Free Tier)${c_reset}\n"
echo "─────────────────────────────────────────────────────────"

# 1. Check required tools
for cmd in node npm npx openssl python3 curl; do
  if ! command -v "$cmd" >/dev/null 2>&1; then
    err "Missing required command '$cmd'. Please install it and try again."
    exit 1
  fi
done
ok "Verified required tools (node, npm, npx, openssl, python3, curl)"

# 2. Install server dependencies if needed
cd "$SERVER_DIR"
if [[ ! -d "$SERVER_DIR/node_modules" ]]; then
  info "Installing dependencies in server/..."
  npm install --no-audit --no-fund
fi

# 3. Cloudflare login (wrangler whoami exits 0 even when unauthenticated, so check output text)
info "Checking Cloudflare login..."
WHOAMI_OUT="$(npx wrangler whoami 2>&1 || true)"
if printf '%s' "$WHOAMI_OUT" | grep -qiE "not authenticated|please run.*wrangler login"; then
  warn "Not logged in to Cloudflare. Opening browser..."
  echo "    (If you don't have a Free account yet, sign up at: https://dash.cloudflare.com/sign-up)"
  npx wrangler login
  WHOAMI_OUT="$(npx wrangler whoami 2>&1 || true)"
  if printf '%s' "$WHOAMI_OUT" | grep -qiE "not authenticated|please run.*wrangler login"; then
    err "Cloudflare login did not complete. Please click Allow in the browser and re-run."
    exit 1
  fi
fi
ok "Logged in to Cloudflare"

# 4. Create or reuse D1 database
info "Checking / creating D1 database 'icopy-sync'..."
DB_ID="$(
  npx wrangler d1 list --json 2>/dev/null | python3 -c '
import json, sys
try:
    items = json.load(sys.stdin)
    for it in items:
        if it.get("name") == "icopy-sync" and it.get("uuid"):
            print(it["uuid"])
            break
except Exception:
    pass
' || true
)"

if [[ -z "$DB_ID" ]]; then
  CREATE_OUT="$(npx wrangler d1 create icopy-sync 2>&1)"
  echo "$CREATE_OUT"
  DB_ID="$(printf '%s' "$CREATE_OUT" | sed -n 's/.*database_id[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1)"
fi

if [[ -z "$DB_ID" ]]; then
  read -r -p "Could not auto-detect database_id. Paste database_id here: " DB_ID
fi
[[ -n "$DB_ID" ]] || { err "Missing database_id"; exit 1; }

backup_file "$WRANGLER_TOML"
set_toml_var "database_id" "$DB_ID"
ok "Updated database_id = $DB_ID in server/wrangler.toml"

# 5. Run D1 remote migrations
info "Running D1 remote migrations on Cloudflare..."
npx wrangler d1 migrations apply icopy-sync --remote --yes 2>/dev/null \
  || printf 'y\n' | npx wrangler d1 migrations apply icopy-sync --remote
ok "D1 tables created successfully"

# 6. First deploy to obtain free *.workers.dev URL
info "Deploying initial Worker to obtain free *.workers.dev URL..."
DEPLOY_OUT="$(npx wrangler deploy 2>&1)"
echo "$DEPLOY_OUT"
WORKER_URL="$(printf '%s' "$DEPLOY_OUT" | grep -Eo 'https://[a-zA-Z0-9._-]+\.workers\.dev' | head -n 1 || true)"

if [[ -z "$WORKER_URL" ]]; then
  read -r -p "Enter your Worker URL (e.g. https://icopy-sync.<name>.workers.dev): " WORKER_URL
fi
WORKER_URL="${WORKER_URL%/}"
[[ -n "$WORKER_URL" ]] || { err "Missing Worker URL"; exit 1; }

set_toml_var "PUBLIC_BASE_URL" "$WORKER_URL"
ok "Sync Server URL: $WORKER_URL"

# 7. Interactive OAuth configuration (GitHub / Google / Apple)
echo ""
info "Configure OAuth sign-in (press Enter to skip any provider you don't need yet)"
echo ""
echo "  1) GitHub OAuth (fastest — ~30 seconds):"
echo "     • Create OAuth app:           https://github.com/settings/applications/new"
echo "     • Homepage URL:               $WORKER_URL"
echo "     • Authorization callback URL: $WORKER_URL/auth/callback/github"
echo ""
read -r -p "  GitHub Client ID (Enter to skip): " GH_ID
if [[ -n "$GH_ID" ]]; then
  set_toml_var "GITHUB_CLIENT_ID" "$GH_ID"
  read -r -s -p "  GitHub Client Secret: " GH_SECRET
  echo ""
  if [[ -n "$GH_SECRET" ]]; then
    printf '%s' "$GH_SECRET" | npx wrangler secret put GITHUB_CLIENT_SECRET >/dev/null
    ok "Saved GitHub OAuth"
  fi
fi

echo ""
echo "  2) Google OAuth (free):"
echo "     • Create credentials:         https://console.cloud.google.com/apis/credentials"
echo "     • Authorized redirect URI:    $WORKER_URL/auth/callback/google"
echo ""
read -r -p "  Google Client ID (Enter to skip): " GG_ID
if [[ -n "$GG_ID" ]]; then
  set_toml_var "GOOGLE_CLIENT_ID" "$GG_ID"
  read -r -s -p "  Google Client Secret: " GG_SECRET
  echo ""
  if [[ -n "$GG_SECRET" ]]; then
    printf '%s' "$GG_SECRET" | npx wrangler secret put GOOGLE_CLIENT_SECRET >/dev/null
    ok "Saved Google OAuth"
  fi
fi

echo ""
echo "  3) Sign in with Apple (requires Apple Developer account for App Store):"
echo "     • Callback URL:               $WORKER_URL/auth/callback/apple"
echo ""
read -r -p "  Apple Client ID / Service ID (Enter to skip): " AP_ID
if [[ -n "$AP_ID" ]]; then
  set_toml_var "APPLE_CLIENT_ID" "$AP_ID"
  read -r -s -p "  Apple Client Secret (JWT): " AP_SECRET
  echo ""
  if [[ -n "$AP_SECRET" ]]; then
    printf '%s' "$AP_SECRET" | npx wrangler secret put APPLE_CLIENT_SECRET >/dev/null
    ok "Saved Apple OAuth"
  fi
fi

# 8. JWT_SECRET
echo ""
read -r -p "Generate & upload a random JWT_SECRET to Cloudflare? [Y/n]: " GEN_JWT
if [[ ! "$GEN_JWT" =~ ^[Nn]$ ]]; then
  openssl rand -base64 48 | tr -d '\n' | npx wrangler secret put JWT_SECRET >/dev/null
  ok "Generated and saved JWT_SECRET"
fi

# 9. Final deploy & health check
info "Deploying final Worker to Cloudflare..."
npx wrangler deploy
echo ""
info "Checking $WORKER_URL/health ..."
if curl -fsS --max-time 10 "$WORKER_URL/health"; then
  echo ""
  ok "Server is healthy!"
else
  warn "Could not reach /health yet (*.workers.dev DNS may take a few seconds to propagate)."
fi

# 10. Write ICOPY_SYNC_SERVER into root .env
set_dotenv_var "$ROOT_ENV" "ICOPY_SYNC_SERVER" "$WORKER_URL"
ok "Saved ICOPY_SYNC_SERVER=$WORKER_URL in $ROOT_ENV"

echo ""
printf "${c_green}${c_bold}DONE!${c_reset}\n"
echo "  • Sync Server:    $WORKER_URL"
echo "  • Privacy Policy: $WORKER_URL/privacy"
echo "  • Account Delete: $WORKER_URL/account/delete"
echo "  • Reload http://127.0.0.1:43728/ (Cmd + R) to see the Sign in button."
echo ""
