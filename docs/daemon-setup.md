# Headless `ti-daemon` Setup Guide

`ti-daemon` runs the Texas Inference 24/7 Plan-Maximizer Loop Engine headlessly on a Mac Mini, Linux server, or Windows workstation with zero GUI or Tauri dependency.

## Security Model

- **Local transport only:** Binds to a `0600` Unix domain socket by default on macOS/Linux, or literal `127.0.0.1:<port>` / `[::1]:<port>` loopback TCP. Non-loopback bind addresses (`0.0.0.0`, `::`, LAN IPs) are refused.
- **Anti-CSRF / Anti-DNS-rebinding:** Rejects any request carrying an `Origin` header (`403 Forbidden`), emits zero CORS headers, enforces a strict `Host` header allowlist, requires `Content-Type: application/json`, and caps request bodies at 256 KiB.
- **Pairing & authentication:** Issues 5-minute single-use pairing codes with brute-force lockout (5 failed attempts per 15-minute window). Bearer tokens are verified in constant time and stored only as SHA-256 hashes under `store::integrity` HMAC-SHA256 envelopes.
- **Human-in-the-loop invariant:** Headless/remote RPC calls can never promote probation rules (`probation_decide("promote")` returns `interactive_confirm_required`).

## CLI Commands

```bash
# Run on a 0600 Unix domain socket (default on macOS/Linux)
ti-daemon run --data-dir ~/.local/share/ti-daemon --socket ~/.local/share/ti-daemon/ti-daemon.sock

# Run on loopback TCP
ti-daemon run --data-dir ~/.local/share/ti-daemon --tcp 127.0.0.1:47891

# Create a 5-minute single-use pairing code and approve a client
ti-daemon pairing create --client mac-mini-cli --data-dir ~/.local/share/ti-daemon
ti-daemon pairing approve mac-mini-cli --code <CODE> --data-dir ~/.local/share/ti-daemon

# Queue and control work items
ti-daemon enqueue --project my-repo --title "Audit loop" --prompt "Audit lock ordering" --stage Audit
ti-daemon pause --project my-repo
ti-daemon resume --project my-repo
ti-daemon status --project my-repo
```

## macOS `launchd` Service (Mac Mini)

Save as `~/Library/LaunchAgents/ai.texasinference.daemon.plist`:

```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>ai.texasinference.daemon</string>
  <key>ProgramArguments</key>
  <array>
    <string>/usr/local/bin/ti-daemon</string>
    <string>run</string>
    <string>--data-dir</string>
    <string>/Users/YOUR_USER/Library/Application Support/ai.texasinference.desktop/daemon</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>StandardOutPath</key>
  <string>/Users/YOUR_USER/Library/Logs/ai.texasinference.desktop/ti-daemon.out.log</string>
  <key>StandardErrorPath</key>
  <string>/Users/YOUR_USER/Library/Logs/ai.texasinference.desktop/ti-daemon.err.log</string>
</dict>
</plist>
```

Load with `launchctl load -w ~/Library/LaunchAgents/ai.texasinference.daemon.plist`.

## Linux `systemd` User Service

Save as `~/.config/systemd/user/ti-daemon.service`:

```ini
[Unit]
Description=Texas Inference 24/7 Loop Daemon
After=network.target

[Service]
Type=simple
ExecStart=/usr/local/bin/ti-daemon run --data-dir %h/.local/share/ai.texasinference.desktop/daemon
Restart=on-failure
RestartSec=5
KillSignal=SIGTERM
TimeoutStopSec=15

[Install]
WantedBy=default.target
```

Enable with `systemctl --user enable --now ti-daemon.service`.

## Windows Task Scheduler / Background Service

```powershell
$action = New-ScheduledTaskAction -Execute "C:\Program Files\Texas Inference\ti-daemon.exe" `
  -Argument "run --tcp 127.0.0.1:47891 --data-dir `"$env:APPDATA\ai.texasinference.desktop\daemon`""
$trigger = New-ScheduledTaskTrigger -AtLogOn
Register-ScheduledTask -TaskName "TexasInferenceDaemon" -Action $action -Trigger $trigger
```

## Optional Fail-Closed Notification Adapters

Telegram and Slack Socket Mode adapters are disabled by default. When enabled in configuration, every inbound command sender ID is checked in constant time against `pairedSenderIds`; any unpaired sender is refused closed.
