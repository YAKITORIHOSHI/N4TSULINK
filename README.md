# N4TSULINK

N4TSULINK is a self-hosted MCP URL connector made by N4TSUKI. It lets any MCP-compatible client, such as AI assistants, code editors, agents or your own scripts, run commands and work with files on your computers through a permanent Tailscale Funnel link. You go online when you need it and offline when you're done. It is designed for testing cross-platform projects on Ubuntu, Windows and Linux Mint, with authentication to keep the public link private.

One link is enough: through it, an app also reaches your other computers on the same Tailscale account.

![The N4TSULINK window, online, with instructions for connecting Claude](docs/window.png)

You stay in control: by default, nothing is read, changed or run until you allow it in this window.

![N4TSULINK showing a command that an app wants to run, with the buttons Allow once, Refuse and Always allow commands](docs/permission.png)

## Download

Get the file for your computer from the [latest release](https://github.com/YAKITORIHOSHI/N4TSULINK/releases/latest).

| Your computer | File | How to open it |
| --- | --- | --- |
| Windows 10 or 11 | `N4TSULINK-Setup-windows-x64.exe` | Double-click it and select **Install**. N4TSULINK is then in the Start menu, and you can delete the downloaded file. |
| Ubuntu 22.04 or newer, Linux Mint 21 or newer | `N4TSULINK-linux-x64.deb` | Run `sudo apt install ./N4TSULINK-linux-x64.deb` in your downloads folder, then open N4TSULINK from the app menu. |
| Another Linux | `N4TSULINK-linux-x64` | Run `chmod +x N4TSULINK-linux-x64`, then `./N4TSULINK-linux-x64`. |
| Windows, without installing | `N4TSULINK-windows-x64.exe` | Double-click it. N4TSULINK runs from this file, so keep it. |

The Windows files are not signed, so Windows may say that it protected your PC from an unknown publisher. Select **More info**, then **Run anyway**.

### Installed on Windows

- Setup installs N4TSULINK for your own account, in `%LOCALAPPDATA%\Programs\N4TSULINK`, and does not ask for an administrator.
- **If you used the single file before,** run the setup file once. It closes the N4TSULINK that is open, keeps your link, permissions and folders, and moves **Start when you sign in** to the installed copy. Then you can delete the old file. If an app on this computer starts N4TSULINK with `stdio`, give it the new path, which you find under **Apps**.
- To remove N4TSULINK, open **Installed apps** in the settings of Windows. It asks whether to delete your settings too.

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

The first time you go online can take a few minutes, because your new address has to spread across the internet. N4TSULINK waits until it can reach your link from outside before it says **Online**. After that it takes a few seconds, because Tailscale keeps your address. While you are offline, nothing answers there. To give the address up, run `tailscale serve reset`, which also removes what else you share with `tailscale serve`.

## Connect an app

Select **Apps**, pick your app, and copy what it shows. There are instructions for Claude, ChatGPT, Claude Code, Codex, Gemini CLI, VS Code, Cursor, Zed, Devin, LM Studio and your own scripts.

### What is MCP?

MCP is a standard way for an app to use tools that live somewhere else. N4TSULINK is an MCP *server*: it offers tools such as "run this command" and "read this file". Any app that is an MCP *client* can use them. So if an app is not in the list, look for "MCP" in its settings. It will ask for one of these:

| The app asks for | Give it |
| --- | --- |
| Only a URL | Your link, `https://<computer>.ts.net/<secret>/mcp`, with no sign-in |
| A URL and a header or token | `https://<computer>.ts.net/mcp` and the header `Authorization: Bearer <secret>` |
| A command to run (also called *stdio* or *local*) | The path to N4TSULINK, with the argument `stdio` |

The last one is for apps on the same computer. It works without the internet and without Tailscale. With Tailscale, it reaches your other devices too.

Use the header when an app supports it, because URLs end up in logs and browser histories more easily.

### What an app can do

| Tool | What it does |
| --- | --- |
| `list_devices` | Lists your devices, and which of them can be used now |
| `computer_info` | Tells the app which system and shell a device has |
| `run_command` | Runs a command, and keeps long ones going |
| `read_output`, `send_input`, `stop_command`, `list_commands` | Follow and control commands that are still running |
| `read_file`, `write_file`, `edit_file`, `list_folder` | Work with files |

Every tool except `list_devices` takes a `device`. Without one, it works on the computer that the link belongs to.

## Use all your devices through one link

![The Devices page, with two computers that are ready and one that is offline](docs/devices.png)

1. Install Tailscale on each computer, and sign in with the same account everywhere.
2. Open N4TSULINK on each one, version 0.2.0 or newer, and keep it running, in its window or in the tray. Only the computer whose link you use has to be **Online**.
3. Connect your app with the link of any one of them. Ask it, for example, to "list my devices" or to "run the tests on windows-vm".

**Devices** in the window shows each computer and what to do if it is not ready. The same list is there with `n4tsulink devices`.

- The names are the ones in your [Tailscale admin console](https://console.tailscale.com/admin/machines).
- Each device follows its own permissions, asks you in its own window, and lists what happened under its own **Activity**, with the device it came through.
- The computers talk to each other inside your private Tailscale network, never over the public link.
- If a device goes to sleep in the middle of a call, the app hears about it within a minute. A command that was running there goes on when the device wakes up.
- To keep a computer out of this, turn the **Bridge** off there. Then your other devices cannot use it, and its own link reaches only itself.
- If an app was connected before version 0.2.0 and does not know about your devices, disconnect it and connect it again.

## Choose where apps work

Under **Folders**, list up to 10 project folders, and switch on the ones that apps should use now.

- Apps see all the folders that are on. None of them comes first: the app picks by what you ask.
- Commands and relative paths start in your home folder, such as `/home/you` or `C:\Users\you`, unless the app names a folder. If no folder is on, apps work in your home folder.
- When an app needs something outside these folders, it is told to ask you first in your chat. If you agree, it can go there.
- You can switch folders while an app is connected. It hears about it with its next answer from outside the folders that are on, or when it asks for `computer_info`.
- Each device has its own list, which you set on that device.
- **The list is a guide, not a lock.** What apps may open anywhere on the computer is up to the permissions below. Apps cannot change the list with the file tools.

## Choose what apps may do

Under **Permissions**, you choose Allow, Ask or Block for each of these:

| Permission | Covers |
| --- | --- |
| Read files | `read_file`, `list_folder` |
| Change files | `write_file`, `edit_file` |
| Run commands | `run_command`, `send_input` |

- **Ask** is the default. The window shows the full request and waits. If you refuse, do not answer within 45 seconds, or go offline, nothing happens.
- **Allow** and **Block** apply at once and are remembered. **Always allow** on a request is the same as choosing Allow.
- N4TSULINK checks this itself, so it holds for every app, whatever approval settings the app has.
- The rules of a device hold for every app that uses it, through its own link or through another device of yours.
- An app can always see the names of your devices, their systems and home folders, and can follow or stop the commands that apps started.
- Commands are not limited to reading or changing what you allowed there. If you allow all commands, you allow everything.
- Apps cannot use the file tools to change N4TSULINK's own settings.

Without a window, nobody can answer, so Ask counts as no. Choose in the window first, or use the command line, and then restart `serve` or your app:

```bash
n4tsulink permit             # show what apps may do
n4tsulink permit run allow   # read, change or run, then allow, ask or block
```

## Stay safe

- **Your link is a password.** While you are online, anyone who has it can do what your permissions allow on this computer and on your other devices, and ask you for the rest. Do not share it or show it in screenshots. The window hides the secret part.
- **An AI can be tricked.** A web page or file can contain instructions that a model follows. Read each request before you allow it, and go offline when you are done.
- **Your devices trust each other.** N4TSULINK lets in only computers that Tailscale lists under your own account, and checks with N4TSULINK there that it really sent the request. That keeps out other people, devices that someone shared with you, web pages, and containers or guests behind one of your devices. It cannot tell N4TSULINK from another program that runs on your device and pretends to be it. So choose **Allow** only if you trust what runs on all your devices.
- **There are no folder limits.** What you allow applies to everything that your account can reach.
- If your link leaks, select **Replace**. The old one stops working at once.
- **Activity** lists every command and file that apps used or were refused, since you started N4TSULINK. Each page holds 100 of them, the newest first. After 100 pages, the oldest ones go.
- **Closing the window does not end the link.** N4TSULINK stays in the system tray, where the dot on its icon is green while you are online. A request that needs your answer opens the window again.
- **Start when you sign in** can bring your link back without a click from you. Go offline before you quit if you do not want that.
- Going offline ends the tunnel and the commands that apps left running, also on your other devices. **Quit N4TSULINK** in the tray menu does the same, and also ends the bridge.

The secret is stored on your computer in `~/.config/n4tsulink` on Linux and `%APPDATA%\n4tsulink\config` on Windows. To check that your link works from outside, N4TSULINK looks up your computer's public name with the name servers of Tailscale's domain, which it finds with Cloudflare's DNS service at 1.1.1.1. If your network blocks that, it skips the check. It asks GitHub for new versions, unless you turn that off. It sends nothing else to anyone but Tailscale and the apps you connect.

## The system tray

When you close the window, N4TSULINK keeps running in the system tray with your link, the bridge and running commands. The icon opens the window again, and its menu goes online or offline and quits. Starting N4TSULINK a second time also brings the window back.

To make closing the window quit instead, turn **Stay in the tray** off under **Setup**. Some Linux desktops show no tray icons, such as GNOME without the AppIndicator extension. There, closing the window always quits, so that your link never stays open unseen.

## Start when you sign in

Turn **Start when you sign in** on under **Setup**, and N4TSULINK opens in the system tray each time you sign in to your computer, without its window. It is off by default, and each device has its own switch.

- Your link comes back by itself if you were online when N4TSULINK last ran. If Tailscale or the network is not ready yet, N4TSULINK keeps trying for about ten minutes.
- **Stay in the tray** is only about closing the window, so N4TSULINK also starts in the tray when that is off. If there is no tray, the window opens instead.
- The entry is only for your own account. You also find it in Task Manager under **Startup apps** on Windows, and in the settings for startup applications on Linux. If you turn it off there, the switch in N4TSULINK shows it.
- Updates keep the entry. If you move the file, open N4TSULINK once from its new place.

## Updates

N4TSULINK looks for a new version when it starts and every six hours, and installs it by itself.

| Installed as | What happens |
| --- | --- |
| Installed on Windows, or a single file | The new version replaces the program where it is. It runs after the next start, or after a restart that N4TSULINK does by itself when you are offline and nobody has used it for 10 minutes. While you are online, it waits for you to select **Restart to update**. Your link comes back after a few seconds. |
| `.deb` package | The package belongs to the system, so Linux asks for your password. Select **Update ready**, or run `sudo n4tsulink update`. |

- Your link, permissions and folders stay as they are.
- N4TSULINK takes updates only from this project's releases on GitHub, over an encrypted connection. It compares each file with the checksum that GitHub gives for it, and starts it once as a test before it replaces anything. That protects you from broken or swapped downloads. It does not protect you if someone takes over the GitHub account that publishes the releases.
- To decide yourself, turn **Automatic updates** off under **Setup**.
- Apps have no tool that starts an update.

## Without a window

```bash
n4tsulink start   # open in the system tray, without the window
n4tsulink serve   # go online and show the link, until you press Ctrl+C
n4tsulink stdio   # for an app on this computer, which starts it by itself
n4tsulink folders add ~/my-project   # add a project folder, or remove it, or switch it on or off
n4tsulink update  # install the newest version now
n4tsulink close   # quit the copy that is open
n4tsulink devices # show your devices, and which of them are ready
n4tsulink bridge off   # keep this computer apart from your other devices, or on
```

On Windows, add `| Out-Host` in PowerShell to see the output: `& "$env:LOCALAPPDATA\Programs\N4TSULINK\N4TSULINK.exe" serve | Out-Host`.

## If something goes wrong

| You see | Do this |
| --- | --- |
| "Another tunnel is already open on this computer" | Close the other N4TSULINK. If there is none, run `tailscale funnel status` to see what uses it. |
| "Waiting for the internet to find it" for more than 10 minutes | Check in the [Tailscale admin console](https://console.tailscale.com/admin/dns) that MagicDNS and HTTPS certificates are on. |
| Closing the window ends the link | Your desktop shows no tray icons. On GNOME, install the AppIndicator extension. |
| The app says the user did not answer, or that a call was refused | Open the N4TSULINK window and ask the app to try again, or change **Permissions**. |
| A device is **Not answering** | Wake it up and open N4TSULINK there, version 0.2.0 or newer. Under **Devices** there, the bridge must be on. |
| A device "could not check back with yours" | A firewall on the computer whose link you use blocks your own devices. Allow connections on its Tailscale network. |
| The app cannot connect | Check that N4TSULINK says **Online**, and copy the link again. |

## Build it yourself

Install [Rust](https://rustup.rs), then:

```bash
cargo run            # open the window
cargo test           # run the tests
cargo build --release
```

To publish a version, set it in `Cargo.toml`, commit, and push a tag with the same number, such as `v1.0.0`. GitHub builds, tests and publishes the files. The Windows installer is made with [Inno Setup](https://jrsoftware.org/isinfo.php) from `packaging/windows/setup.iss`.

## License

[MIT](LICENSE). The Montserrat font is under the [SIL Open Font License](assets/fonts/Montserrat-OFL.txt).
