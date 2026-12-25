## Context

工作目錄沒有限制作用，見 `docs/security.md`。Claude Code 的內建沙箱只管 shell 指令，MCP server 與 hooks 在外面執行（[官方說明](https://code.claude.com/docs/en/sandboxing.md)）。Codex 目前以 `read-only` 執行，這個模式可以讀取整個磁碟。

### 已實測

2026-12-25 在 macOS 26.6.2、Claude Code 2.1.357，以 `sandbox-exec` 包住整個 `claude`，用假資料測試：

| 項目 | 結果 |
|---|---|
| 訂閱登入（Keychain） | 可用 |
| 讀取工作目錄與共享資料夾 | 可以 |
| 寫入唯讀的共享資料夾 | 被拒絕 |
| 讀取其他資料夾：直接讀、經由 symlink、建立 hard link | 都被拒絕 |
| 以 Claude 的 Read 工具讀取其他資料夾 | 被拒絕 |
| 經由 `launchctl submit` 在外面執行 | 被拒絕；沒有沙箱時會成功 |
| 看不到其他專案的 `~/.claude/projects`，仍可接續自己的對話 | 可以 |
| 在沙箱內再執行 `sandbox-exec` | 失敗，兩層無法並存 |

測試的規則是「拒絕家目錄與 `/Volumes`」，**不是**下面決定的「只允許列出的路徑」，後者仍要驗證。Linux 與 Codex 都還沒有實測。

### 來自文件與原始碼，尚未實測

Codex 0.180.0：

- 可用 permission profile（Beta）限制讀取；`:root` 設為 `deny` 時，核准後仍不離開 profile。
- MCP server 不受 profile 限制。
- 工作目錄可寫入時，可能把專案標為信任，讓裡面的設定生效。
- Windows 的 `unelevated` 沙箱不支援限制讀取。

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
| `~/.claude`、`~/.claude.json` | 讀寫，但有下列例外 |
| `~/Library/Keychains`（macOS） | 讀取，登入需要 |
| 這個 agent 專用的暫存目錄 | 讀寫 |

**一定拒絕**，優先於以上所有項目，也優先於共享資料夾：

- homepigeon 的資料目錄
- 其他工作目錄的對話紀錄與輸入歷史
- 寫入會在沙箱外生效的設定：`~/.claude` 的 settings、hooks、skills、plugins、agents、commands 與 `CLAUDE.md`；工作目錄與可寫資料夾中的 `.claude` 設定、`.mcp.json`、`.codex`、`.git/hooks`
- 請其他程式代為執行的途徑：`launchctl`、開啟其他 App、Apple Events、Docker 等 container 的 socket；Linux 則不提供 session D-Bus 與 systemd 的 socket

`~/.claude.json` 含有 MCP 設定，也會被 Claude Code 更新。能否改為唯讀而不影響執行，在第一組 task 確認；不行的話列為已知限制。

### Codex：用它自己的 permission profile，先驗證

Codex 已在自己的沙箱中執行指令，外面再包一層會使它失敗。因此每次以不可猜測的名稱建立 profile：`:root` 拒絕、`:minimal` 與共享資料夾可讀、工作目錄可讀。每次使用新名稱，是因為同名的 profile 會與使用者的設定合併。

有兩點可能使它不可行，所以**第一組 task 先驗證，沒通過就標示「沒有沙箱」，並在實作其餘部分前告知擁有者**：

1. 核准後的指令仍受 profile 限制，可能無法寫入工作目錄。直接把工作目錄設為可寫，則修改檔案不再詢問，也可能把專案標為信任，違反現有的規格。
2. MCP server 在 profile 之外。必須能在這個工作中停用它們，否則不能標示為沙箱。

### 共享資料夾屬於 agent

每個 agent 有自己的清單，不是所有 agent 共用一份。這樣新增一個資料夾時，不會不小心讓其他 agent 也看到。新增時列出其他 agent 已使用的資料夾，方便重複選擇。

儲存時解析成真實路徑，執行前再解析一次；資料夾不存在或指向改變時不執行，並說明是哪一個。拒絕檔案系統根目錄、家目錄或它的上層、homepigeon 的資料目錄，以及 agent 的設定目錄。使用沙箱的工作目錄也套用相同的限制。

共享資料夾以 `--add-dir` 告訴 Claude Code，讀取時不需要詢問。唯讀由外層沙箱保證。

### 實際測試後才顯示

在暫存目錄建立允許與不允許的檔案，以真正的規則啟動一個小程式，確認允許的讀得到、不允許的讀不到也寫不了。測試不呼叫模型，不使用額度。啟動時、更新 agent 程式後與擁有者按下重新檢查時執行。

每次工作都以相同的程式碼產生規則。啟動沙箱失敗時工作失敗，並在 LINE 與主控台說明。

### 收回範圍時開始新的對話

開啟沙箱、移除共享資料夾，或把讀寫改為唯讀時，執行中的工作仍有舊的範圍，先前的對話也可能含有現在看不到的內容。因此沿用更換 agent 的流程：有未完成的工作先徵求同意，停止後開始新的對話。回覆多個官方帳號的 agent，對每個帳號都這樣做。

關閉沙箱或增加資料夾是放寬，從下一個工作開始生效，對話延續。關閉沙箱前說明影響並要求確認。

### 資料

`0004` migration：`agents` 加上 `sandbox`，既有資料為關閉；新增 `agent_folders`（agent、路徑、是否可寫），同一個 agent 的路徑不重複。

既有的 agent 不自動開啟，因為它們可能依賴工作目錄以外的檔案，升級後突然失敗會很難理解。狀態頁與 agent 清單會提示可以開啟。

## Risks / Trade-offs

- [需要家目錄工具的工作會失敗，例如 `~/.cargo`、`~/.nvm` 或使用 `npx` 的 MCP server] → 說明是沙箱造成的，並可把該目錄加為唯讀的共享資料夾
- [macOS Keychain 可被沙箱內的指令查詢] → 登入需要它，無法關閉；執行指令仍需核准，並在安全說明中寫明
- [平台的共用設定看得到，可能含有其他專案的路徑或 MCP 的 token] → 寫明同一個平台的 agent 共用登入與設定
- [讀得到的內容可以傳到網路] → 在開啟沙箱的地方直接說明
- [`sandbox-exec` 或 Codex profile 的行為改變] → 每次啟動與更新後重新測試，失敗就不執行
- [兩個 agent 共用一個可寫的資料夾] → 它們可以藉此傳遞內容，開放寫入時說明

## Migration Plan

升級前自動備份的方式不變。升級後既有的 agent 行為相同。要還原時依 `docs/install.md` 使用備份。

## Open Questions

- Codex 的兩項驗證結果；若核准後無法寫入，要維持「沒有沙箱」，還是接受工作目錄內的修改不再詢問，由擁有者決定。
- Linux 的 bwrap 在 Ubuntu 24.04 之後預設的 AppArmor 限制下，是否需要額外設定（推測需要）。
