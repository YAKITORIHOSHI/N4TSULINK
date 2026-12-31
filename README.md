# N4TSULINK

N4TSULINK is a self-hosted MCP URL connector made by N4TSUKI. It lets any MCP-compatible client, such as AI assistants, code editors, agents or your own scripts, run commands and work with files on your computers through a permanent Tailscale Funnel link. You start it when you need it and stop it when you're done. It is designed for testing cross-platform projects on Ubuntu, Windows and Linux Mint, with authentication to keep the public link private.

![The N4TSULINK window, online, with instructions for connecting Claude](docs/window.png)

## Download

Get the file for your computer from the [latest release](https://github.com/YAKITORIHOSHI/N4TSULINK/releases/latest).

| Your computer | File | How to open it |
| --- | --- | --- |
| Ubuntu 22.04 or newer, Linux Mint 21 or newer | `N4TSULINK-linux-x64.deb` | Run `sudo apt install ./N4TSULINK-linux-x64.deb` in your downloads folder, then open N4TSULINK from the app menu. |
| Another Linux | `N4TSULINK-linux-x64` | Run `chmod +x N4TSULINK-linux-x64`, then `./N4TSULINK-linux-x64`. |
| Windows 10 or 11 | `N4TSULINK-windows-x64.exe` | Double-click it. If Windows warns about an unknown publisher, select **More info**, then **Run anyway**. The file is not signed. |

## Set it up

N4TSULINK needs [Tailscale](https://tailscale.com), which gives your computer its permanent address. You do this once on each computer. The **Setup** page in the app shows the same steps and checks them off as you go.

### Ubuntu and Linux Mint

1. Install Tailscale.
   ```bash
   sudo apt install -y curl && curl -fsSL https://tailscale.com/install.sh | sh
   ```
2. Sign in. The command shows a page to open in your browser.
   ```bash
   sudo tailscale up
   ```
3. Let N4TSULINK use Tailscale without `sudo`.
   ```bash
   sudo tailscale set --operator=$USER
   ```
4. Open N4TSULINK and select **Go online**. The first time, select **Open Tailscale page** and allow Funnel. This is what lets the internet reach your link.

### Windows

1. Install Tailscale from [tailscale.com/download](https://tailscale.com/download).
2. Open Tailscale from the Start menu and sign in.
3. Open N4TSULINK and select **Go online**. The first time, select **Open Tailscale page** and allow Funnel. This is what lets the internet reach your link.

The first time you go online can take a few minutes, because your new address has to spread across the internet. N4TSULINK waits until it can reach your link from outside before it says **Online**.

## Connect an app

Select **Connect an app**, pick your app, and copy what it shows. There are instructions for Claude, ChatGPT, Claude Code, Codex, Gemini CLI, VS Code, Cursor, Zed, Devin, LM Studio and your own scripts.

### What is MCP?

MCP is a standard way for an app to use tools that live somewhere else. N4TSULINK is an MCP *server*: it offers tools such as "run this command" and "read this file". Any app that is an MCP *client* can use them. So if an app is not in the list, look for "MCP" in its settings. It will ask for one of these:

| The app asks for | Give it |
| --- | --- |
| Only a URL | Your link, `https://<computer>.ts.net/<secret>/mcp`, with no sign-in |
| A URL and a header or token | `https://<computer>.ts.net/mcp` and the header `Authorization: Bearer <secret>` |
| A command to run (also called *stdio* or *local*) | The path to N4TSULINK, with the argument `stdio` |

The last one is for apps on the same computer. It works without the internet and without Tailscale.

Use the header when an app supports it, because URLs end up in logs and browser histories more easily.

### What an app can do

| Tool | What it does |
| --- | --- |
| `computer_info` | Tells the app which system and shell this is |
| `run_command` | Runs a command, and keeps long ones going |
| `read_output`, `send_input`, `stop_command`, `list_commands` | Follow and control commands that are still running |
| `read_file`, `write_file`, `edit_file`, `list_folder` | Work with files |

To use several computers, run N4TSULINK on each one and add each link to your app under its own name.

## Stay safe

- **Your link is a password.** Anyone who has it can run commands as you and read or change your files while you are online. Do not share it or show it in screenshots. The window hides the secret part.
- **An AI can be tricked.** A web page or file can contain instructions that a model follows. Keep your app's approval prompts on, and go offline when you are done.
- **There are no folder limits.** An app can reach everything that your account can reach.
- If your link leaks, select **Replace**. The old one stops working at once.
- **Activity** lists every command and file that apps used since you opened the window.
- Going offline or closing the window ends the tunnel and the commands that apps left running.

The secret is stored on your computer in `~/.config/n4tsulink` on Linux and `%APPDATA%\n4tsulink\config` on Windows. To check that your link works from outside, N4TSULINK looks up your computer's public name with Cloudflare's DNS service at 1.1.1.1. It sends nothing else to anyone but Tailscale and the apps you connect.

## Without a window

```bash
n4tsulink serve   # go online and show the link, until you press Ctrl+C
n4tsulink stdio   # for an app on this computer, which starts it by itself
```

On Windows, add `| Out-Host` in PowerShell to see the output: `.\N4TSULINK-windows-x64.exe serve | Out-Host`.

## If something goes wrong

| You see | Do this |
| --- | --- |
| "Another tunnel is already open on this computer" | Close the other N4TSULINK. If there is none, run `tailscale funnel status` to see what uses it. |
| "Waiting for the internet to find it" for more than 10 minutes | Check in the [Tailscale admin console](https://console.tailscale.com/admin/dns) that MagicDNS and HTTPS certificates are on. |
| The app cannot connect | Check that N4TSULINK says **Online**, and copy the link again. |

## Build it yourself

Install [Rust](https://rustup.rs), then:

```bash
cargo run            # open the window
cargo test           # run the tests
cargo build --release
```

To publish a version, set it in `Cargo.toml`, commit, and push a tag with the same number, such as `v0.1.0`. GitHub builds, tests and publishes the files.

## License

[MIT](LICENSE). The Montserrat font is under the [SIL Open Font License](assets/fonts/Montserrat-OFL.txt).
