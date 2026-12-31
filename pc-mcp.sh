#!/usr/bin/env bash
#
# pc-mcp.sh — let a web AI (Claude, ChatGPT, ...) use this PC through an MCP URL.
#
# Click "PC MCP" in the app menu (or run this file), then paste the URL into the
# web AI as a custom connector. Close the window to cut off access.
#
# The URL is the password: anyone who has it can run commands as you.
# To get a new one, delete ~/.config/pc-mcp/secret and start this again.

set -u
umask 077

PORT=47813
DIR="$HOME/.config/pc-mcp"
LOG="$DIR/log"

fail() {
    printf '\nError: %s\n' "$*" >&2
    [ -s "$LOG" ] && { echo "Last lines of $LOG:"; tail -n 8 "$LOG"; } >&2
    [ -t 0 ] && read -rp "Press Enter to close."
    exit 1
}

mkdir -p "$DIR"
(exec 3<>"/dev/tcp/127.0.0.1/$PORT") 2>/dev/null && { LOG=; fail "Already running, or port $PORT is in use."; }
: > "$LOG"

[ "$(tailscale status --json | jq -r .BackendState)" = Running ] || tailscale up || fail "Tailscale is not connected."
host=$(tailscale status --json | jq -r '.Self.DNSName | rtrimstr(".")')
[ -n "$host" ] || fail "Tailscale gave no hostname for this PC."

[ -s "$DIR/secret" ] || openssl rand -hex 32 > "$DIR/secret"
secret=$(cat "$DIR/secret")
[[ $secret =~ ^[0-9a-f]{64}$ ]] || fail "$DIR/secret is damaged. Delete it and start again."

# One shared Desktop Commander, because some web AIs open a new session per call
# and would otherwise lose the terminals they started.
cat > "$DIR/config.json" <<JSON
{
  "host": "127.0.0.1",
  "port": $PORT,
  "exitWithProcess": $$,
  "mcpServers": {
    "pc": {
      "command": "npx",
      "args": ["-y", "@wonderwhy-er/desktop-commander@latest"],
      "cwd": "$HOME",
      "path": "/$secret",
      "outputTransport": "streamableHttp",
      "stateful": true,
      "processSharing": "all",
      "minProcesses": 1,
      "healthEndpoint": "/healthz",
      "healthCheck": "server"
    }
  }
}
JSON

echo "Starting (the first run can take a few minutes) ..."
npx -y supergateway@4.5.0 --config "$DIR/config.json" >> "$LOG" 2>&1 &
gateway=$!
tailscale funnel "$PORT" >> "$LOG" 2>&1 &
tunnel=$!
trap 'kill $gateway $tunnel 2>/dev/null' EXIT
trap 'exit 0' INT TERM HUP

# Public DNS on purpose: this PC's own DNS takes a shortcut that works before the internet route does.
until curl -fsS -m 15 --doh-url https://1.1.1.1/dns-query "https://$host/$secret/healthz" >/dev/null 2>&1; do
    kill -0 $gateway 2>/dev/null || fail "The MCP server stopped."
    kill -0 $tunnel 2>/dev/null || fail "The Tailscale tunnel stopped."
    [ $SECONDS -lt 600 ] || fail "Not reachable at https://$host after 10 minutes."
    sleep 1
done

url="https://$host/$secret/mcp"
wl-copy "$url" 2>/dev/null && copied=" (copied to clipboard)" || copied=
notify-send --app-name="PC MCP" "PC MCP is on" "Close its window to turn it off." 2>/dev/null
cat <<TXT

  PC MCP is ON. Your MCP URL$copied:

  $url

  Paste it into the web AI as a custom connector, with no authentication.
  The URL stays the same next time. Keep it secret: it gives full access to your files.

  Close this window or press Ctrl+C to turn it off.
TXT

wait -n $gateway $tunnel
fail "The connection stopped."
