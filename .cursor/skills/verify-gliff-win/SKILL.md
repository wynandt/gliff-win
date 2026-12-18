---
name: verify-gliff-win
description: Check gliff-windows. Loopback evidence stays on this machine; the live round trip is scripts/e2e.ps1 against a Linux host.
---

# Verify gliff-windows

Two different runs. Do not point either of them at a window the user already has open.

## Loopback

`.cursor/skills/verify-gliff-win/scripts/gwin-native.ps1` drives `gliff-windows.exe` against the fake ssh and fake server in a bundle directory. It uses that run's own config and log directories, and cleanup kills only the PIDs that launch recorded. Verbs: `launch`, `doctor`, `shot`, `type`, `resize`, `drop`, `cleanup`. `type` and `shot` operate on the window that launch started.

## Live host

[scripts/e2e.ps1](../../../scripts/e2e.ps1) is the live round trip: this Windows machine, SSH, `gliff-server --headless` on a Hyprland host. What it checks, what it changes, and the command to run are in [docs/e2e.md](../../../docs/e2e.md).

Run it only with a host the operator named. It keeps files under `%LOCALAPPDATA%\gliff-windows\e2e\`, shows its own window without activating it, and does not send input to any other window. `-IncludeTyping` is off unless the operator passes it; that switch focuses a terminal on the Linux host.

## What is still a person at the machine

The [feature map](features) marks journeys that this script does not cover: the real Windows clipboard, the keyboard hook, the tab strip, menus, the failure panel, and the native caption colour. Do not report those as passed because `scripts/e2e.ps1` or a host-only `scripts/check` succeeded.
