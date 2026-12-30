# 安裝、升級與移除

## 需要什麼

- Windows 10 以上（x64）或 Windows 11（Arm，由系統模擬執行）、macOS 13 以上（Apple Silicon 或 Intel），或 Linux（x64 或 arm64）
- [Claude Code](https://code.claude.com/docs/en/setup) 或 [Codex](https://learn.chatgpt.com/docs/codex/cli)，以及可以登入的帳號。還沒安裝也沒關係，設定時會帶你完成
- LINE 官方帳號，設定方式見 [line.md](line.md)

不需要安裝 Rust、Node.js 或資料庫。

## 下載與驗證

從 Releases 下載適合的檔案：

| 電腦 | 檔名結尾 |
|---|---|
| Windows | `windows-setup.exe` |
| Mac，Apple Silicon | `mac-apple-silicon.dmg` |
| Mac，Intel | 0.3.0 是最後一個提供 `mac-intel.dmg` 的版本，之後請自行編譯 |
| Linux x64 | `linux-x64.tar.gz` |
| Linux arm64 | `linux-arm64.tar.gz` |

macOS 版從 0.3.0 之後的版本開始有 Developer ID 簽章，並經過 Apple 公證。**Windows 版，以及 0.3.0（含）以前的 macOS 版沒有程式碼簽章**，第一次開啟時系統會警告。放行之前，請先計算下載檔的 SHA-256，並與同一個 release 的 `SHA256SUMS` 比對：

```sh
shasum -a 256 homepigeon-*.dmg           # macOS
sha256sum homepigeon-*.tar.gz            # Linux
Get-FileHash homepigeon-*.exe            # Windows PowerShell
```

## 安裝

### macOS

1. 開啟 `.dmg`，把 homepigeon 拖到「應用程式」。不要直接在映像檔裡開啟。
2. 從「應用程式」開啟 homepigeon，系統詢問時選擇「打開」。0.3.0 沒有簽章，會被系統擋下，請到「系統設定 → 隱私權與安全性」選擇「強制打開」。
3. 選單列右側會出現鴿子圖示。選單列放不下時 macOS 會把圖示藏起來，這時再開啟一次 homepigeon，就會打開主控台。

### Windows

1. 執行安裝程式。SmartScreen 警告時，選擇「其他資訊 → 仍要執行」。不需要系統管理員權限。
2. 完成後開啟 homepigeon，圖示在工作列右側的通知區域，可能收在「^」裡。

### Linux

Linux 沒有圖示，以命令列使用。解壓縮後把 `homepigeon` 放到固定的位置，例如 `~/.local/bin`，再執行：

```sh
homepigeon run     # 保持執行
homepigeon open    # 在另一個終端機開啟主控台
```

沒有桌面環境的主機會印出連結與 SSH 轉發的指令。

#### Linux 的沙箱

要限制 agent 看得到的檔案，需要 [bubblewrap](https://github.com/containers/bubblewrap)。沒有安裝時仍可使用 homepigeon，但 agent 會標示「沒有沙箱」。

```sh
sudo apt install bubblewrap     # Debian、Ubuntu；其他發行版請用自己的套件管理程式
```

Ubuntu 24.04 預設不允許它建立沙箱，主控台會顯示「系統不允許 bubblewrap 運作」。請啟用系統提供的 AppArmor 規則：

```sh
sudo apt install apparmor-profiles
sudo cp /usr/share/apparmor/extra-profiles/bwrap-userns-restrict /etc/apparmor.d/
sudo apparmor_parser -r /etc/apparmor.d/bwrap-userns-restrict
```

完成後，在「設定 → 平台」按「重新檢查」，再到 agent 的頁面開啟沙箱。

## 第一次使用

第一次開啟時，瀏覽器會打開主控台：

1. 選擇 agent：Claude Code 或 Codex。
2. 逐項檢查這台電腦。還沒安裝 agent 時會顯示官方的安裝指令，還沒登入時按一下按鈕就會開啟它的登入流程，完成後自動繼續。登入由 agent 自己處理，homepigeon 不會看到帳號或密碼。
3. 依畫面完成工作目錄、LINE、公開網址與配對。

之後可以在「設定 → 平台」加入另一個平台，在「設定 → Agents」新增 agent，或在「設定 → LINE」更換回覆的 agent，見[多個 agent](#多個-agent)。

主控台只能在執行 homepigeon 的電腦上開啟。

macOS 可能詢問是否允許 `homepigeon` 存取鑰匙圈，請選擇「永遠允許」。**回應之前，homepigeon 讀不到 LINE 憑證，不會回覆訊息。**

## 多個 agent

一個 agent 包含名稱、平台（Claude Code 或 Codex）與工作目錄。第一次設定時會建立一個，以平台命名。

1. 要使用另一個平台時，在「設定 → 平台」加入它，並依畫面安裝與登入。原本的平台不受影響。同一個平台只有一份登入，由使用它的 agent 共用。
2. 在「設定 → Agent」新增 agent。可以有多個使用同一個平台的 agent。平台在建立後不能更改，名稱與工作目錄可以修改。
3. 在「設定 → LINE → 回覆的 agent」選擇由哪一個回覆。有多個官方帳號時，先選擇帳號。

一個官方帳號由一個 agent 回覆。想同時使用多個 agent，請[新增官方帳號](line.md#多個官方帳號)。更換時會**停止原本 agent 執行中與排隊中的工作**，等待中的權限請求也會失效；有未完成的工作時會先詢問你。之後一律開始新的對話，換回來也不會接續。已經完成的結果會保留。

### 沙箱與共享資料夾

使用沙箱的 agent 只看得到自己的工作目錄與你指定的共享資料夾。macOS 與裝有 bubblewrap 的 Linux 上，新的 agent 預設開啟；Windows 與升級前就有的 agent **沒有沙箱**，可能讀得到這台電腦上的其他檔案。

1. 在「設定 → Agents」按 agent 旁的「修改」。
2. 用「沙箱」的開關開啟或關閉。
3. 在「共享資料夾」新增路徑或瀏覽選擇。新增時是唯讀，需要時再按「開放寫入」。

沙箱不能防止的事見[安全與隱私](security.md#沙箱)。

## 圖示的選單

| 項目 | 作用 |
|---|---|
| 第一行 | 目前狀態。圖示有圓點時，表示需要你處理 |
| 開啟主控台 | 設定、狀態與紀錄 |
| 重新啟動 | 中斷執行中的工作並重新啟動 |
| 開啟 log 資料夾 | 查看問題的原因 |
| 結束 homepigeon | 結束後就收不到訊息 |

## 自動啟動

在主控台的「設定 → 一般 → 自動啟動」開啟或關閉。

- 在你**登入電腦**時啟動，不是開機時，因為需要 agent 的登入狀態與金鑰儲存區。
- 以你的身分在背景執行，不需要系統管理員權限，也不會自己打開瀏覽器。
- 意外結束時不會自動重新啟動，請從圖示的選單重新啟動。

| 系統 | 使用的機制 |
|---|---|
| macOS | `~/Library/LaunchAgents/io.github.mosluce.homepigeon.plist` |
| Windows | 登錄檔 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 的 `homepigeon` |
| Linux | systemd user unit `homepigeon.service` |

在 macOS，homepigeon 每次啟動時會執行一次你的登入 shell，取得和終端機相同的 `PATH`，讓 agent 找得到工具。安裝新工具後重新啟動 homepigeon 即可。Linux 的自動啟動則保存開啟當下的 `PATH`，改變時請關閉再重新開啟。

**其他環境變數不會帶入**，因為其中可能有 API key。如果你的 agent 依賴環境變數，請改寫在它自己的設定檔。

Linux 主機若要在登出後繼續執行，請另外執行 `loginctl enable-linger`。

電腦休眠或關機時收不到訊息，期間傳送的訊息可能遺失，見[離線時的訊息](line.md#離線時的訊息)。

## 升級

- **macOS**：從選單結束 homepigeon，把新版拖到「應用程式」取代舊版，再開啟。
- **Windows**：直接執行新版的安裝程式，會先結束執行中的 homepigeon。
- **Linux**：執行 `homepigeon stop`，取代檔案後再啟動。

設定、配對與待領結果會保留，升級資料格式前會自動備份。**macOS 可能再次詢問鑰匙圈**，因為程式已經不同；更新後請留在電腦前，選擇「永遠允許」後才會開始回覆訊息。從 `0.1.0` 升級並開啟過自動啟動時，請到「設定 → 一般 → 自動啟動」按「改用這一份」。舊版無法開啟新版的資料，會直接拒絕啟動，不會更動資料。

### 複製資料目錄

**請不要用複製的資料目錄測試或搬到另一份安裝。** LINE 憑證與 tunnel token 不在資料目錄裡，而在系統的金鑰儲存區；同一台電腦上，複製出來的資料與原本的共用同一份。在其中一份移除官方帳號或更換 tunnel token，另一份也會受影響。

要在同一台電腦試用，請用 `--data-dir` 指定一個空的目錄，重新設定。憑證已經不見時，主控台會指出是哪一個官方帳號，重新輸入即可，配對會保留。

### 還原到舊版

升級資料格式之前的備份在[資料目錄](#移除)，檔名是 `homepigeon-before-upgrade-<時間>-format<格式>.db`，保留最近三份。**還原會失去升級之後的訊息、結果與設定。**

1. 結束 homepigeon。
2. 把 `homepigeon.db`、`homepigeon.db-wal` 與 `homepigeon.db-shm` 移到其他地方。後兩個檔案可能不存在。
3. 複製最新的備份，命名為 `homepigeon.db`。
4. 安裝並開啟舊版。

新增過的官方帳號不會出現在舊版，但它們的憑證會留在金鑰儲存區。請在鑰匙圈存取、Windows 認證管理員或 Linux 的金鑰管理程式中，刪除 `homepigeon` 底下帳號名稱含有 `line-channel-secret-` 或 `line-access-token-` 的項目。

## 移除

1. 在主控台關閉自動啟動，並解除每個官方帳號的配對；啟用過圖文選單時，也先關閉
2. 從選單結束 homepigeon（Linux 執行 `homepigeon stop`）
3. macOS 把 homepigeon 從「應用程式」丟到垃圾桶；Windows 在「設定 → 應用程式」移除；Linux 刪除執行檔
4. 刪除資料目錄：
   - macOS：`~/Library/Application Support/homepigeon`
   - Windows：`%LOCALAPPDATA%\homepigeon`
   - Linux：`~/.local/share/homepigeon`
5. 在鑰匙圈存取、Windows 認證管理員或 Linux 的金鑰管理程式中，刪除名稱為 `homepigeon` 的項目
6. 到 LINE Developers Console 撤銷 Channel access token，並移除 webhook URL；用過自己的 Cloudflare Tunnel 時，也刪除那條 tunnel

Claude Code 或 Codex 自己保存的對話不會被刪除。

## 進階：命令列

圖示與命令列控制的是同一個 homepigeon。程式在 macOS 的 `/Applications/homepigeon.app/Contents/MacOS/homepigeon`，或 Windows 的 `%LOCALAPPDATA%\Programs\homepigeon\homepigeon.exe`。可用的指令有 `run`、`open`、`stop`、`service install` 與 `service uninstall`。
