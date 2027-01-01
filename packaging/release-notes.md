N4TSULINK is in **BETA**: it works, but expect changes and tell us about [problems](https://github.com/YAKITORIHOSHI/N4TSULINK/issues).

**New in 0.2.3**

- **Browse for folders.** Under **Folders**, the folder picker button is now labeled **Browse**.
- **Sliding motion everywhere.** Buttons, switches, tabs, page turns, and scrolling now slide smoothly.

**New in 0.2.2**

- **Online in seconds.** N4TSULINK used to wait up to five minutes for an old "not found" to go away. Now it sees at once that your link works, and Tailscale keeps your address ready for the next start. While you are offline, nothing answers there.
- **It tries again by itself** when the link fails, such as when Tailscale is still starting or the network was away for a while. Select **Cancel** to stop that.
- **Start when you sign in** always opens in the system tray, also when **Stay in the tray** is off.

**New in 0.2.1**

- **Start when you sign in.** Turn it on under **Setup**, and N4TSULINK opens in the system tray without its window. Your link comes back by itself if you were online before. It is off until you turn it on, on each device.
- **Activity has pages.** Each one holds up to 100 entries, and older ones stay until you quit N4TSULINK, up to 100 pages.
- **A switch for each project folder.** Under **Folders**, switch on the ones that apps should use now. Apps see all of them, and none comes first.
- **Work starts in your home folder,** also when you have project folders. The app names the folder that it works in.
- **Apps ask before they look elsewhere.** They are told to ask you in your chat when they need something outside those folders. Nothing is locked, so you can say yes.

**New in 0.2.0**

- **One link reaches all your devices.** An app that has the link of one computer can use your other computers too, as long as they are on the same Tailscale account and N4TSULINK runs on them. The **Devices** page shows which ones are ready.
- **Project folders.** Choose up to 10 folders under **Folders**, and apps know where to work.
- **It stays in the system tray** when you close the window, with your link still online. Quit from the tray icon. You can turn this off under **Setup**.
- **It updates itself.** Version 0.1.0 cannot do that yet, so install the new version by hand on that device, once.

**Before you update from 0.1.0:** each device keeps its own permissions, and they now also hold for apps that come through your other devices. If you chose **Allow** somewhere, look at **Permissions** there, or turn the bridge off under **Devices**. If a connected app does not know about your devices yet, disconnect it and connect it again with the same link.

Pick the file for your computer:

| Your computer | Download |
| --- | --- |
| Ubuntu 22.04 or newer, Linux Mint 21 or newer | `N4TSULINK-linux-x64.deb` |
| Another Linux | `N4TSULINK-linux-x64` |
| Windows 10 or 11 | `N4TSULINK-windows-x64.exe` |

You also need [Tailscale](https://tailscale.com/download). N4TSULINK shows the setup steps when you open it, and the [README](https://github.com/YAKITORIHOSHI/N4TSULINK#set-it-up) has them too.

Windows may warn that the publisher is unknown, because the file is not signed. Select **More info**, then **Run anyway**.

N4TSULINK asks you before an app reads, changes or runs anything. You can change that under **Permissions**.
