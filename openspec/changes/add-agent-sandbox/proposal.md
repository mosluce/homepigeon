## Why

工作目錄目前只決定 agent 從哪裡開始工作，不會限制它能讀取的檔案。不同的 agent 看得到彼此的資料，也看得到擁有者的其他檔案。擁有者需要讓每個 agent 只看得到自己的工作目錄，以及特別指定的共享資料夾。

## What Changes

- 每個 agent 可以使用沙箱。使用時只能讀寫自己的工作目錄，以及擁有者指定的共享資料夾；此外只看得到執行所需的系統檔案、程式與 agent 自己的設定。
- 每個 agent 各自選擇共享資料夾，預設**只能讀取**，可以逐一開放寫入。同一個資料夾可以給多個 agent。
- 沙箱限制整個 agent，包含它的檔案工具、指令、hooks 與 MCP server。**在 LINE 按下允許，不會放寬沙箱。**
- Agent 看不到其他工作目錄的對話紀錄，也看不到 homepigeon 的資料。
- 沙箱無法建立時不執行工作，並說明原因，不會改為沒有沙箱執行。
- 主控台顯示的是在這台電腦上**實際測試**的結果。沒有可靠沙箱的平台標示「沒有沙箱」，仍可使用。
- 新建立的 agent 在支援的平台預設使用沙箱。**既有的 agent 維持原狀**並標示「沒有沙箱」，由擁有者開啟。
- 開啟沙箱或收回資料夾時，停止該 agent 未完成的工作並開始新的對話，因為先前的對話可能已含有看不到的內容。

### 各平台的範圍

| | Claude Code | Codex |
|---|---|---|
| macOS | 沙箱（可行性已實測） | 先驗證，通過才開放 |
| Linux | 沙箱，需要安裝 bubblewrap；Ubuntu 24.04 另需啟用 AppArmor 設定 | 先驗證，通過才開放 |
| Windows | 沒有沙箱 | 沒有沙箱 |

### 不在範圍內

- **限制網路。** Agent 仍可把看得到的內容傳到網路上，主控台會說明
- Windows 的沙箱，等 MVP 後的 Windows 實機測試再評估
- Container、VM，以及限制 CPU、記憶體或磁碟用量
- 為每個 agent 分開登入或分開平台的設定；同一個平台的 agent 仍共用登入
- 讓其他人使用 agent
- 「這次工作全部允許」的按鈕，以及減少權限請求；使用沙箱後，原本會詢問的操作仍會詢問
- 從 LINE 更改沙箱或共享資料夾

## Capabilities

### New Capabilities

- `agent-sandbox`: 沙箱的範圍、共享資料夾、實際測試、無法建立時的處理，以及更改時對工作與對話的影響

### Modified Capabilities

- `agent-profiles`: 建立 agent 時說明的內容，改為依是否有沙箱而定
- `agent-runner`: 使用沙箱時，MCP server 也受限制；收回可見範圍時開始新的對話
- `codex-agent`: 使用沙箱時的讀取範圍，以及核准後仍不離開沙箱

## Impact

- `core`: `RunRequest` 加上可以讀寫的範圍；`Agent` 加上測試沙箱的方法
- 新的 crate `sandbox`: 把範圍轉成 macOS 的 `sandbox-exec` 規則與 Linux 的 `bwrap` 參數
- `agent-claude`、`agent-codex`: 以沙箱啟動。登入與檢查版本不在沙箱中執行
- `store`: 新的資料庫格式，保存沙箱的開關與共享資料夾。升級後舊版無法開啟
- `broker`、`engine`: 更改範圍時停止工作並開始新的對話，沿用更換 agent 的流程
- `console`: agent 頁面的沙箱與共享資料夾，狀態頁標示沒有沙箱
- 文件：`docs/security.md`、`docs/install.md`、變更紀錄
- Linux 使用沙箱需要使用者自行安裝 `bubblewrap`；homepigeon 不附帶，也不代為安裝
- PR #4 若先合併，migration 的編號需要調整
