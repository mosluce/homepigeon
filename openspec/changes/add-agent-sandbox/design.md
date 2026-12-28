## Context

工作目錄沒有限制作用，見 `docs/security.md`。Claude Code 的內建沙箱只管 shell 指令，MCP server 與 hooks 在外面執行（[官方說明](https://code.claude.com/docs/en/sandboxing.md)）。Codex 目前以 `read-only` 執行，這個模式可以讀取整個磁碟。

### 已實測

2026-12-25，只用假資料。每一條繞出途徑都有「沒有沙箱時會成功」的對照。

**macOS 26.6.2、Claude Code 2.1.357**，`sandbox-exec` 包住整個 `claude`，檔案、系統服務（mach）與 unix socket 都只允許列出的項目：

| 項目 | 結果 |
|---|---|
| 訂閱登入、權限請求、MCP server、接續對話 | 正常 |
| 讀取工作目錄與共享資料夾；寫入工作目錄 | 可以 |
| 讀取其他資料夾：檔案工具、指令、子程序、symlink、hard link | 被拒絕 |
| 寫入唯讀的共享資料夾、`.git/hooks`、`.claude` | 被拒絕 |
| 繞出：`launchctl`、Apple Events、剪貼簿、Spotlight、其他 App 的設定、Docker socket、對其他 process 送訊號 | 被拒絕 |
| `~/.claude.json` 唯讀 | 正常執行 |
| 停止 | 2.3 秒內結束，沒有殘留 |
| 在沙箱內再執行 `sandbox-exec` | 失敗，兩層無法並存 |

實測中發現、實作時必須遵守：

- 規則一律使用 `file-read*` 與 `file-write*`。較具體的 `file-read-data` 會蓋過較籠統的允許，**與先後順序無關**，曾使對話寫得進去卻讀不回來。
- `.git` 必須禁止改名，否則改名後就能修改 hooks 再改回來。
- 登入更新時由 process 自己寫入 Keychain 檔案。要允許寫入 `login.keychain-db`、`login.keychain-db.sb-*` 與 `.fl*`，否則更新失敗，可能使擁有者被登出。不需要開放整個資料夾。
- git 需要讀取 `~/.gitconfig` 與 `~/.config/git`，以及 `xcrun_db*` 暫存檔。暫存檔**只能唯讀**：它記錄 git 與編譯器的位置，若能修改，擁有者之後在沙箱外執行 git 時可能執行到別的程式。唯讀時仍可正常使用。
- `/System` 可讀，但經由 `/System/Volumes/Data` 或 `/.vol` 仍讀不到其他資料夾，因為規則看的是真實路徑。

**Ubuntu 24.04（核心 6.8）、bubblewrap 0.9.0**，沒有執行真正的 Claude Code：

- 預設會失敗（`setting up uid map: Permission denied`）。安裝 `apparmor-profiles` 並啟用其中的 `bwrap-userns-restrict` 後可用，需要系統管理員權限。
- 讀取其他資料夾、寫入唯讀資料夾、hooks、session D-Bus、systemd 與 `sudo` 都被拒絕，DNS 與 HTTPS 正常，停止後沒有殘留。
- 把 `.git` 本身也設為掛載點後就不能改名（2026-12-28 實測）。
- 只有存在的檔案能設為唯讀。工作目錄還沒有 `.claude`、`.codex` 或 `.mcp.json` 時，執行期間會放一個空的，結束後移除。
- 寫入沒有列出的位置時，內容原本會寫到暫存的檔案系統後消失，因此把它設為唯讀，讓寫入明確失敗。
- 與本機共用網路，所以看得到 abstract unix socket。

**macOS、Codex 0.180.0**（官方套件，未安裝到系統），經由 app-server：

- `:root` 為 `deny` 的 profile 可限制讀取；**核准離開沙箱後仍讀不到**。
- 只停用設定檔中的 MCP server 不夠，外掛仍會啟動自己的 server。再關閉 `apps`、`plugins`、`hooks`、`computer_use` 與 `browser_use` 後就沒有任何 server 啟動。
- 使用者的 `config.toml` 沒有改變，也沒有新增信任的專案。工作目錄可寫時，是以 `trust_level: untrusted` 測試的。
- 需要另外允許讀取 `/opt`，否則 Homebrew 的程式無法執行。
- 核准的行為取決於設定：

| | 工作目錄 | 核准政策 | 讀取 | 修改檔案 | 核准後的指令能否寫入 |
|---|---|---|---|---|---|
| A | 唯讀 | `on-request` | 不詢問 | 詢問 | **不能**，建置與 `git commit` 會失敗 |
| B | 可寫 | `untrusted` | **`cat` 也會詢問** | 詢問 | 能 |
| C | 可寫 | `on-request` | 不詢問 | **不詢問** | 能 |

Codex 的請求與 Claude Code 走同一條路，所以「這次工作都允許」也適用。B 的詢問較多，但擁有者可以在第一次詢問時允許整次工作。

**2026-12-28，以實作後的程式**在 macOS 與 Ubuntu 24.04 執行真正的 Codex 0.180.0，在 macOS 執行真正的 Claude Code 2.1.357：

- Claude Code 只需要讀取 `~/.claude` 中的設定項目，並寫入自己工作目錄的對話。其他項目（`shell-snapshots`、`session-env`、`tasks` 等）都看不到，登入、接續對話與權限請求仍正常。
- 對話資料夾的名稱超過 200 個字元時，Claude Code 會以自己的方式縮短，因此工作目錄的路徑太長時不執行。
- Codex 可用 `command/exec` 執行實際測試，不呼叫模型，也不需要登入。
- macOS 的 `:minimal` 包含 `/tmp` 與 `/var/tmp`，會看到其他程式的暫存檔，因此明確拒絕。Linux 不包含；在那裡拒絕反而會蓋掉其中的共享資料夾。
- Codex 預設讓整個 `.git` 唯讀，核准後也不能 commit。因此開放 `.git`，但 hooks 維持唯讀。`.claude` 與 `.mcp.json` 預設可寫，另外設為唯讀。
- 使用者沒有設定過權限時，還要指定 `default_permissions`，否則 Codex 不啟動。
- 開放網路後，指令連得到範圍外的 unix socket，等於能請 Docker 代為執行，因此維持關閉。核准「離開沙箱」的指令也沒有網路。

Windows 的 `unelevated` 沙箱依文件不支援限制讀取。

## Goals / Non-Goals

**Goals:**

- 由作業系統限制整個 process tree，不依賴 agent 遵守規則。
- 顯示「使用沙箱」時，一定是在這台電腦上測試過的。
- 任何一步失敗都是不執行，而不是沒有限制地執行。

**Non-Goals:**

- 防止 agent 把看得到的內容傳出去。
- 防禦作業系統的漏洞。
- 隱藏檔案的存在：為了讓路徑能解析，檔案的名稱與大小等資訊可能仍看得到。

## Decisions

### Claude Code：把整個 process 包起來

`sandbox` crate 接受一份與平台無關的範圍（可讀、可寫、一定拒絕），產生啟動用的 `Command`。Process tree 的終止方式不變。

- **macOS**：`/usr/bin/sandbox-exec`，路徑以參數傳入，不拼接進規則，避免特殊字元改變規則的意思。Apple 已把它標為 deprecated，但仍是系統內建且可用；哪一天失效時，實際測試會失敗並顯示「沒有沙箱」。
- **Linux**：`bwrap`，只掛載列出的路徑。沒有安裝或系統禁止 user namespace 時，標示沒有沙箱並說明處理方式。

考慮過：

- **只用 Claude Code 的設定**：不限制 MCP server 與 hooks。`permissions.blockReadsOutsideWorkingDirectories` 仍會加上，作為第二層，也讓 Claude 得到清楚的拒絕訊息。
- **`srt`**：需要 Node.js，仍是 preview，而底層同樣是 `sandbox-exec` 與 `bwrap`。
- **Container**：對一般使用者太重，也要重新登入。

因為兩層無法並存，使用沙箱時以 `--settings` 關閉 Claude Code 自己的沙箱。這只影響 homepigeon 啟動的工作。

### 只允許列出的路徑

用允許清單，不用拒絕清單：工作目錄可能在家目錄以外，漏列一個拒絕的路徑就會外洩，漏列一個允許的路徑只會讓功能失敗。

| 範圍 | 權限 |
|---|---|
| 工作目錄 | 讀寫 |
| 共享資料夾 | 讀取，或擁有者開放的讀寫 |
| 系統檔案與常見的程式目錄，如 `/usr`、`/opt/homebrew` | 讀取 |
| agent 程式的所在位置、homepigeon 的執行檔 | 讀取 |
| `~/.claude.json` | 讀取 |
| `~/.claude` | 只有執行需要的項目，不是整個目錄 |
| `~/.gitconfig`、`~/.config/git` | 讀取 |
| `~/Library/Keychains`（macOS） | 讀取，並可寫入登入檔 |
| 這個 agent 專用的暫存目錄 | 讀寫 |

**一定拒絕**，優先於以上所有項目，也優先於共享資料夾：

- homepigeon 的資料目錄
- 其他工作目錄的對話紀錄與輸入歷史
- 寫入會在沙箱外生效的設定：`~/.claude` 的 settings、hooks、skills、plugins、agents、commands 與 `CLAUDE.md`；工作目錄與可寫資料夾中的 `.claude` 設定、`.mcp.json`、`.codex`、`.git/hooks`
- 請其他程式代為執行的途徑：`launchctl`、開啟其他 App、Apple Events、Docker 等 container 的 socket；Linux 則不提供 session D-Bus 與 systemd 的 socket

`~/.claude` 除了對話，還有貼上的內容、檔案的舊版本與工作紀錄等，會隨版本增加，因此也用允許清單。`~/.claude.json` 含有 MCP 設定，設為唯讀，避免加入之後在沙箱外執行的 server。

### Codex：用它自己的 permission profile

Codex 已在自己的沙箱中執行指令，外面再包一層會使它失敗。因此每次以不可猜測的名稱建立 profile：`:root` 拒絕，`:minimal`、`/opt` 與共享資料夾可讀。每次使用新名稱，是因為同名的 profile 會與使用者的設定合併。

MCP server、外掛與 hooks 不受 profile 限制，所以使用沙箱時全部關閉。啟動後若仍有 server 回報狀態，就停止工作並說明，因為之後的版本可能增加新的來源。

指令沒有網路，所以 `npm install` 或 `git push` 會失敗，核准也一樣。Codex 目前沒有「開放網路但拒絕 unix socket」的已驗證設定。

每次執行都在同一個 process 中先以相同方式產生的規則測試，沒通過就不送出訊息。

擁有者選擇 B：工作目錄可寫，核准政策為 `untrusted`。修改前仍會詢問，核准後的建置與 `git commit` 也能完成。代價是 `cat` 這類讀取的指令也會詢問，擁有者可以允許整次工作，或為信任的 agent 開啟 yolo 模式。沒有使用沙箱的 Codex 維持原本的方式。

### 共享資料夾屬於 agent

每個 agent 有自己的清單，不是所有 agent 共用一份。這樣新增一個資料夾時，不會不小心讓其他 agent 也看到。新增時列出其他 agent 已使用的資料夾，方便重複選擇。

儲存時解析成真實路徑，執行前再解析一次；資料夾不存在或指向改變時不執行，並說明是哪一個。拒絕檔案系統根目錄、家目錄或它的上層、homepigeon 的資料目錄，以及 agent 的設定目錄。使用沙箱的工作目錄也套用相同的限制。唯讀的資料夾不能位於工作目錄或另一個可寫的資料夾之內，因為經由外層就能修改。

共享資料夾以 `--add-dir` 告訴 Claude Code，讀取時不需要詢問。唯讀由外層沙箱保證。

### 實際測試後才顯示

在暫存目錄建立允許與不允許的檔案，以真正的規則啟動一個小程式，確認允許的讀得到、不允許的讀不到也寫不了。測試不呼叫模型，不使用額度。啟動時、更新 agent 程式後與擁有者按下重新檢查時執行。

建立 agent 時若平台的程式還沒安裝，就無法測試，因此建立為沒有沙箱並說明，安裝後可在 agent 的頁面開啟。

每次工作都以相同的程式碼產生規則。啟動沙箱失敗時工作失敗，並在 LINE 與主控台說明。

### 收回範圍時開始新的對話

開啟沙箱、移除共享資料夾，或把讀寫改為唯讀時，執行中的工作仍有舊的範圍，先前的對話也可能含有現在看不到的內容。因此沿用更換 agent 的流程：有未完成的工作先徵求同意，停止後開始新的對話。回覆多個官方帳號的 agent，對每個帳號都這樣做。

關閉沙箱或增加資料夾是放寬，從下一個工作開始生效，對話延續。關閉沙箱前說明影響並要求確認。

### 自動允許與沙箱互不影響

自動允許只代替擁有者回答請求，不改變啟動 agent 時的規則，所以沙箱在 yolo 模式下仍然有效。沙箱也讓自動允許期間的 agent 無法更改 homepigeon 的資料。

擁有者按下「1 小時內都允許」時，看到的是當時的範圍。因此更改沙箱或共享資料夾時，與更換工作目錄一樣呼叫 `agent_changed` 結束它。yolo 模式是 console 的設定，維持不變，但在它開啟時關閉沙箱，確認的說明要寫出兩者合起來的影響。

### 資料

`0005` migration：`agents` 加上 `sandbox`，既有資料為關閉；新增 `agent_folders`（agent、路徑、是否可寫），同一個 agent 的路徑不重複。

既有的 agent 不自動開啟，因為它們可能依賴工作目錄以外的檔案，升級後突然失敗會很難理解。狀態頁與 agent 清單會提示可以開啟。

## Risks / Trade-offs

- [使用沙箱的 Codex 不能連線網路，例如安裝套件] → 在開啟沙箱的地方說明；需要時由擁有者自行安裝，或改用 Claude Code
- [Linux 上以 symlink 放置的 `~/.claude` 設定不會生效] → 工作仍在沙箱內並照常詢問，在安全說明中寫明
- [Claude Code 把不同路徑轉成相同的對話資料夾名稱，例如 `/a/b-c` 與 `/a/b/c`] → 兩者看得到彼此的對話，在安全說明中寫明
- [工作目錄中的檔案之後可能在沙箱外生效，例如 `.git/config`、建置指令、子資料夾中的 `.claude`，以及 Linux 上執行期間新建的 `.git`] → 完全禁止會使 git 與開發工作無法進行，因此只保護最上層的 hooks 與 agent 設定，並在安全說明中寫明
- [macOS 上完全脫離的背景程式在停止後可能留下，與沒有沙箱時相同] → 它仍在沙箱內。Linux 上會一併結束
- [需要家目錄工具的工作會失敗，例如 `~/.cargo`、`~/.nvm` 或使用 `npx` 的 MCP server] → 說明是沙箱造成的，並可把該目錄加為唯讀的共享資料夾
- [macOS Keychain 可被沙箱內的指令查詢] → 登入需要它，無法關閉；執行指令仍需核准，並在安全說明中寫明
- [平台的共用設定看得到，可能含有其他專案的路徑或 MCP 的 token] → 寫明同一個平台的 agent 共用登入與設定
- [讀得到的內容可以傳到網路] → 在開啟沙箱的地方直接說明
- [`sandbox-exec` 或 Codex profile 的行為改變] → 每次啟動與更新後重新測試，失敗就不執行
- [兩個 agent 共用一個可寫的資料夾] → 它們可以藉此傳遞內容，開放寫入時說明

## Migration Plan

升級前自動備份的方式不變。升級後既有的 agent 行為相同。要還原時依 `docs/install.md` 使用備份。

## Open Questions

- 真正的 Claude Code 在 Linux 沙箱中的登入與更新，需要在 7.3 以真實的電腦確認。
