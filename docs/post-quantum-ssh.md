# Use a post-quantum SSH key exchange

gliff-win runs your `ssh.exe` and never passes algorithm lists. The key
exchange is whatever that client and the server negotiate.

The OpenSSH client that ships with Windows 11 is OpenSSH_for_Windows_9.5p2,
built with LibreSSL 3.8.2. It does not offer `mlkem768x25519-sha256` or
`sntrup761x25519-sha512`. Against an OpenSSH 10.x Linux host it negotiates
`curve25519-sha256`. That key exchange is not post-quantum.

A 10.x build from the
[Win32-OpenSSH releases](https://github.com/PowerShell/Win32-OpenSSH/releases)
offers those algorithms. The tested build was 10.4p1, built with LibreSSL
4.3.3, at `C:\Program Files\OpenSSH\ssh.exe`. Against an OpenSSH 10.x host
it negotiated `mlkem768x25519-sha256`. Microsoft's guide to upgrading the
OpenSSH that ships with Windows says that version often lags the GitHub
releases.
[PowerShell/Win32-OpenSSH#2433](https://github.com/PowerShell/Win32-OpenSSH/issues/2433)
asks for ML-KEM in the client that ships with Windows and has no committed
date.

## Point gliff-win at a 10.x client

You do not need to replace the OpenSSH client that ships with Windows.
gliff-win starts `%SystemRoot%\System32\OpenSSH\ssh.exe` by full path unless
you set `ssh` or pass `--ssh`. Putting a newer `ssh` on your `PATH` is not
enough.

1. Install a 10.x release from the
   [Win32-OpenSSH releases page](https://github.com/PowerShell/Win32-OpenSSH/releases).
   A 10.x release may be marked as a preview. Run the new `ssh.exe` with `-V`
   and confirm it prints a 10.x version:

   ```powershell
   & 'C:\Program Files\OpenSSH\ssh.exe' -V
   ```

2. Open `%APPDATA%\gliff-windows\config.toml` and set `ssh` in the
   `[settings]` table, not at the top of the file. Use a single-quoted TOML
   string so backslashes stay literal:

   ```toml
   [settings]
   ssh = 'C:\Program Files\OpenSSH\ssh.exe'
   ```

   The `--ssh` flag sets the same path for one run.

3. Quit gliff-win, then start it again. The client reads the `ssh` setting
   once at start, so a tab reconnect in a running client is not enough. See
   [Settings and the config folder](settings.md).

## Check the key exchange

Run these commands in PowerShell against the same `ssh.exe` path you set in
`config.toml`.

List the key-exchange algorithms the client offers:

```powershell
& 'C:\Program Files\OpenSSH\ssh.exe' -Q kex
```

The list includes `mlkem768x25519-sha256` when this build supports ML-KEM.

Connect once with verbose logging:

```powershell
& 'C:\Program Files\OpenSSH\ssh.exe' -v user@host exit
```

Look for this line in the output:

```
debug1: kex: algorithm: mlkem768x25519-sha256
```

Those commands test the 10.x client on its own. To see which `ssh.exe` a
running gliff-win session launched, connect a tab, then in PowerShell:

```powershell
Get-CimInstance Win32_Process -Filter "Name='ssh.exe'" | Select-Object ParentProcessId,ExecutablePath
```

Match `ParentProcessId` to the Id of `gliff-windows.exe`.
`Get-Process gliff-windows` prints that Id. `ExecutablePath` should be the
10.x path you set, not `%SystemRoot%\System32\OpenSSH\ssh.exe`.

## Optional: restrict the server

Set `sshd`'s `KexAlgorithms` on the Linux host to
`mlkem768x25519-sha256,sntrup761x25519-sha512`. After that change, the
server refuses clients that only offer a classical key exchange, including
the OpenSSH client that ships with Windows. Test the new setting from a
second session before you close the first one.
