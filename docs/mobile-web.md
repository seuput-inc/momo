# Mobile web (beta)

[한국어](mobile-web.ko.md) · [Back to the README](../README.md)

Use a phone or tablet to follow a session, steer a running task, or answer a question. **Mobile web is off by default.** Your computer serves Momo over HTTPS on your [Tailscale](https://tailscale.com) network. Keep the computer awake with Momo running.

**New devices get Full access by default**, including the ability to run commands and manage other devices. Only allow accounts you trust. You can require approval before a new device connects.

## Connect a phone or tablet

1. On the computer, open **Settings › Devices & connections › Mobile web** and turn on **Use Momo from a phone or tablet**.
2. Follow the prompts to install or start Tailscale, sign in, and complete any system or device approvals. If HTTPS certificates are disabled, a tailnet administrator must enable them. The computer's device name will appear in public certificate transparency logs.
3. To review each first connection, turn on **Approve new devices on this computer**. This is off by default. If **Momo sharing** is on, look there for this switch, **Allowed Tailscale users**, and **Blocked**. These settings apply to both phones and computers.
4. On the phone, install Tailscale and sign in with the same account. On the computer, choose **Copy link** and open that HTTPS link on the phone, or scan the QR code next to the link. No pairing code is needed.
5. If approval is on, check the request on the computer, choose an access level, and approve within 60 seconds. Otherwise the computer shows a notice with a **Block** button after the device connects.

On iPhone or iPad, use **Share › Add to Home Screen** in Safari. On other supported browsers, look for **Install app** in Momo's Help menu or installation instructions under **Mobile web**. A Home Screen app with separate browser storage may need its own approval.

## Work in a session

- On a phone screen, even at 390 px wide, tap the menu button or swipe in from the left edge to open the session list. Tap a session to join it or **…** for session actions. The side panel opens full screen.
- Send instructions while a reply is streaming, or stop the task. You can fill in an interactive A2UI form in the chat or skip it. The first answer from any connected view counts. Requests to approve an action have a separate approval card.
- Use **Changes** to review a diff and **Files** to edit a file. **Preview** streams the page from the computer and accepts touch and keyboard input. **Terminal** includes touch keys for Esc, Tab, Ctrl, and arrows. The interface language, theme, and font size can differ from the desktop.
- Open a session on a [paired computer](remote-devices.md) from its section of the sidebar. The connection goes through the computer serving this page. If the other computer is online and offers its own Mobile web link, the button beside its name opens that page directly, subject to its own access settings.

## Attach photos and files

Choose **+ › Attach files** in the composer. The same picker handles photos and documents. Wait for uploads to finish and check the attachments before sending. A document such as a PDF gets a temporary path on the computer. For a session on another paired computer, Momo can forward the file to that computer.

There is **no size limit per file**: large photos and videos upload as they are, as long as the computer has room on its disk. If it runs out, Momo says so and nothing is sent. Momo periodically removes temporary uploads older than 24 hours. If a draft refers to a missing upload, attach the file again. This cleanup applies only to the temporary copies.

## Manage access

Under **Mobile web › Connected devices**, rename a device, pick an access level, or open **Fine-tune permissions**. The **…** menu has **Limits** for daily requests and tokens, and **Block**.

| Access level | What it allows |
| --- | --- |
| Full access | All eight permissions, including account and device management, settings, installs, and updates. |
| No computer control | All permissions except opening files or links on the computer's screen. Device management remains enabled. |
| Chat and view only | Workspace access and the device's own settings. **This includes file changes, Git, and terminal commands** running as the computer user. |
| Custom | A combination you set with the individual permission switches. |

Only grant workspace access to devices you trust to run code. The computer's Tailscale account is allowed by default. Add another login under **Allowed Tailscale users** only if you trust that person with this access.

**Block** disconnects the device and prevents it from pairing again. The block covers its Tailscale node across browsers. If the node identity is unavailable, the confirmation warns that the block covers every device using that account. Choose **Blocked › Unblock** to allow a new connection.

## Connection and security

- If the link drops, Momo reconnects and catches up on missed updates. Text messages sent during the outage wait in the composer and go out in order per session when the connection returns. You can cancel them while they wait. Check **Settings › Devices & connections › Mobile web › Connection** on the phone for recent events.
- If the page refuses access, check that Tailscale is connected on both devices, the phone is signed in as an allowed user, and the device is unblocked. If the account is wrong, the refusal page lists the allowed accounts. Momo also refuses connections without a Tailscale user identity.
- Momo listens on loopback. Tailscale Serve publishes the HTTPS link, trying port `47831` first. Use the exact link shown. If Tailscale Funnel exposes the port to the public internet, Momo stops serving the page. Disable Funnel for that port and retry. Turning off Mobile web removes only a Serve handler that Momo recognizes as its own.
- Momo checks the secret Serve path, the destination and browser origin, and the Tailscale login. When pairing, it rejects a conflicting login from Tailscale's device lookup. For later visits the browser uses a device cookie and, where supported, a device key. WebSocket tickets are single-use and expire after 30 seconds. Pairing expires after 14 days of inactivity or 90 days total.
- Protect the computer account as well as the Tailscale account. A process running as you can read the secret path in the Serve configuration or `web-serve-secret.json`. Keep these details out of shared logs and screenshots.
