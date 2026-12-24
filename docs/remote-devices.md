# Remote devices

[한국어](remote-devices.ko.md) · [Back to the README](../README.md)

Use **Momo sharing** to work in another computer’s projects and sessions. That computer (the host) runs the work with its files, Git, terminal, models and accounts. For a phone browser, see [Mobile web](mobile-web.md). For an SSH server or a local Windows project in WSL, see the separate setup steps below.

![Momo sharing, SSH hosts and Mobile web in Settings](media/devices.webp)

## Connect two computers

1. Run Momo on both computers and sign in to the same [Tailscale](https://tailscale.com) network. **Settings › Devices & connections** offers to install or open Tailscale if needed.
2. On the host, go to **Settings › Devices & connections › Momo sharing › This computer**. Turn on **Let other devices use this computer** (off by default). Check **Allowed Tailscale users**. By default only the host’s Tailscale account has access.
3. On the other computer, find **Computers on your tailnet** on the same settings page. Choose **Connect** beside the host marked **Shares Momo**. No pairing code is needed.
4. Open a project or session under the host’s name in the sidebar. The device badge on a remote tab shows where it runs. You can change the device color from its sidebar header.

Momo listens only on the host’s Tailscale addresses. It checks the connecting device’s Tailscale identity, encrypts the link and remembers each computer’s key on first connection. Only allow devices you trust with the host’s files and terminal.

## Control access on the host

- **Approve new devices on this computer** is off by default. Turn it on to review new connections. Computers and Mobile web share this switch, the allowed users and the block list. You can share Momo with computers while Mobile web is off.
- Under **Devices using this computer**, open the device’s **…** menu. **Limits** sets daily model requests and tokens, resetting at midnight on the host. **Remove** forgets the device, which can connect again if allowed. **Block** also denies its Tailscale device access to Mobile web until unblocked.
- If a computer’s key changes, verify the change before removing the old entry on the side reporting the mismatch and reconnecting. For a protocol mismatch, check the versions on the device rows and [update both computers](updates.md).
- If the host has no **Tailnet addresses**, check that Tailscale is running and signed in. Momo tries TCP ports 47821–47825 by default, then 41821, 38821, 35821, 32821 and 29821. If all are unavailable, Settings lists the ports and Momo retries automatically.

## Work in the same session

- **Open a session.** The host updates the session list and activity indicators on connected devices. Opening a live session joins it. Everyone can type, and the first answer to a question wins. Closing a shared view leaves the session running. Closing the original tab ends its shared views.
- **Move a saved session.** Open the same project on the destination first. If the project has a Git `origin`, the repository must match. Otherwise the folder path must match. When the local session is idle and its sidebar menu offers **Move to {device}**, choose the destination. Momo moves the transcript, session artifacts and referenced images. The working folder stays put. If the transfer is pending, reconnect the computers so Momo can confirm which one owns the session.
- **Check what stays on each computer.** The host keeps the session history. The viewing computer can cache transcript pages and images. With memory running on both computers, durable pages and redacted excerpts of final answers sync both ways when the link comes up and every five minutes while connected. Raw observations stay on the computer that recorded them. Deleting a memory page on one computer leaves the other copy in place.

## Reconnect after an interruption

Momo retries automatically. When the same session is still running, the tab catches up on messages and pending questions. After a disconnect the host checks every 10 minutes and closes idle tabs left without a viewer. Active work, open questions and other viewers can keep a tab alive longer.

- If the title bar shows **Waiting for {device}**, a step needs that computer to reconnect. Bring the named computer back online with Momo running.
- **Will send when connected** shows messages and question answers waiting to go out in order. You can edit or cancel a message. Answers go only to questions that are still open. Commands, shell input and queue lists stay in the composer until you send them online.
- Under **Settings › General › Window**, **Continue interrupted work after relaunch** is on by default. Quitting or updating the viewing app leaves remote work on the host and Momo reconnects on relaunch. With this option off, quitting closes the remote tabs you started.
- On the host, **Keep this computer awake while it is used** in the same section is on by default. It covers connected devices and running work.

## Transfer files

- When you attach files from this computer to a remote tab, supported images go with the message and text up to 5 MiB goes inline. Momo uploads documents such as PDFs, other binary files and larger text files to the host. There is no size limit per file as long as the host has room on its disk. Uploaded files expire after 24 hours. Attach individual files from a folder.
- On a file card in a remote reply, choose **Save to this computer** for files up to 1 GiB. On Mobile web, **Save to this device** supports up to 100 MiB.

## Find a paired host from the CLI

With Momo running, use `momo device list` to find the host’s name or ID. Replace `Studio` with that value. Use `--on <device>` for the project list and `--device <device>` for the session and worktree lists.

```sh
momo device list
momo repo list --on "Studio"
momo sessions --scope stored --device "Studio"
momo worktree ps --device "Studio"
```

## Connect to an SSH server

SSH uses OpenSSH independently of Momo sharing. The host list follows the focused tab’s computer.

1. Open **Settings › Devices & connections › SSH hosts › Add host**. Enter an alias and host, then the user and identity key path as needed. The default port is 22. Choose project scope (default) or user scope for all projects.
2. Select **Test connection**, then **Save changes**. Check the connection log if the test fails.
3. In a local tab, select a saved host to **Open terminal** or set up **Port forwarding**. A dropped forward retries for up to an hour by default. Verify the server’s key fingerprint before trusting a new or changed key.

## Run a Windows project in WSL 2

1. In Momo on Windows, focus a local, unshared tab. Open the sidebar menu for an existing local project and select **Execution host…**.
2. Under **Run new sessions in**, choose a registered **WSL 2** distribution and save. Windows is the default. Existing WSL sessions still need their original distribution.
3. If a session won’t start, check the distribution’s default Linux user (non-root), access to the project folder, Linux Git, Bun and omp. Momo checks the tools inside that distribution before launch.

Momo uses the existing distribution without changing WSL settings or creating a container. The Linux user may be able to access Windows files and run Windows programs.
