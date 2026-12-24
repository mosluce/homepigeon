# 安裝、升級與移除

## 需要什麼

- Windows 10 以上（x64）、macOS 13 以上（Apple Silicon 或 Intel），或 Linux（x64 或 arm64）
- 已安裝並登入的 [Claude Code](https://code.claude.com/docs/en/setup)
- LINE 官方帳號，設定方式見 [line.md](line.md)

不需要安裝 Rust、Node.js 或資料庫。

## 下載與驗證

從 Releases 下載適合的檔案：

| 電腦 | 檔名結尾 |
|---|---|
| Windows | `x86_64-pc-windows-msvc.zip` |
| Mac，Apple Silicon | `aarch64-apple-darwin.tar.gz` |
| Mac，Intel | `x86_64-apple-darwin.tar.gz` |
| Linux x64 | `x86_64-unknown-linux-musl.tar.gz` |
| Linux arm64 | `aarch64-unknown-linux-musl.tar.gz` |

計算下載檔的 SHA-256，並與同一個 release 的 `SHA256SUMS` 比對：

```sh
shasum -a 256 homepigeon-*.tar.gz        # macOS
sha256sum homepigeon-*.tar.gz            # Linux
Get-FileHash homepigeon-*.zip            # Windows PowerShell
```

## 安裝

解壓縮後，把 `homepigeon` 放到固定的位置，例如 macOS 與 Linux 的 `~/.local/bin`，或 Windows 的 `%LOCALAPPDATA%\Programs\homepigeon`。自動啟動會記住這個位置，之後移動檔案就需要重新開啟自動啟動。

目前的版本**沒有程式碼簽章**，第一次執行時系統會警告。請先完成上面的 SHA-256 比對，再放行：

- **macOS**：執行一次後，到「系統設定 → 隱私權與安全性」選擇「強制打開」。
- **Windows**：在 SmartScreen 選擇「其他資訊 → 仍要執行」。

## 第一次使用

```sh
homepigeon run     # 保持執行
homepigeon open    # 在另一個終端機開啟主控台
```

依主控台的引導完成設定。主控台只能在執行 homepigeon 的電腦上開啟。沒有桌面環境的 Linux 主機會印出連結與 SSH 轉發的指令。

## 自動啟動

在主控台的「設定 → 自動啟動」開啟或關閉。也可以使用指令 `homepigeon service install` 與 `homepigeon service uninstall`。

- 在你**登入電腦**時啟動，不是開機時，因為需要你的 Claude Code 登入狀態與金鑰儲存區。
- 以你的身分在背景執行，不需要系統管理員權限。用 `homepigeon open` 開啟主控台，用 `homepigeon stop` 結束。
- 意外結束時不會自動重新啟動，直到下次登入。

| 系統 | 使用的機制 |
|---|---|
| macOS | `~/Library/LaunchAgents/io.github.mosluce.homepigeon.plist` |
| Windows | 登錄檔 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 的 `homepigeon` |
| Linux | systemd user unit `homepigeon.service` |

macOS 與 Linux 只會保存開啟當下的 `PATH`，讓 agent 找得到工具。**其他環境變數不會保存**，因為其中可能有 API key。如果你的 Claude Code 依賴環境變數，請改寫在 Claude Code 自己的設定檔。安裝新工具而改變 `PATH` 時，請先關閉再重新開啟自動啟動，並從新的終端機執行 homepigeon。

Linux 主機若要在登出後繼續執行，請另外執行 `loginctl enable-linger`。

電腦休眠或關機時收不到訊息。

## 升級

1. `homepigeon stop`
2. 以新的檔案取代原本的檔案
3. `homepigeon run`，或重新登入

設定、配對與待領結果會保留，升級資料格式前會自動備份。macOS 可能再次詢問是否允許存取鑰匙圈，因為程式已經不同。舊版無法開啟新版的資料，會直接拒絕啟動，不會更動資料。

## 移除

1. 在主控台關閉自動啟動，並解除配對
2. `homepigeon stop`
3. 刪除 `homepigeon` 執行檔
4. 刪除資料目錄：
   - macOS：`~/Library/Application Support/homepigeon`
   - Windows：`%LOCALAPPDATA%\homepigeon`
   - Linux：`~/.local/share/homepigeon`
5. 在鑰匙圈存取、Windows 認證管理員或 Linux 的金鑰管理程式中，刪除名稱為 `homepigeon` 的項目
6. 到 LINE Developers Console 撤銷 Channel access token，並移除 webhook URL；用過自己的 Cloudflare Tunnel 時，也刪除那條 tunnel

Claude Code 自己保存的對話不會被刪除。
