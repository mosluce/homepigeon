# agent-runner Specification

## Purpose
以擁有者自己安裝並登入的 agent CLI 執行收到的訊息，並管理工作目錄、對話的延續、佇列、停止與執行時限，讓一次失敗或中斷不影響之後的訊息。
## Requirements
### Requirement: 偵測 agent CLI
系統 SHALL 偵測使用者安裝的所選 agent（`claude` 或 `codex`）的執行檔與版本，並允許手動指定絕對路徑。找不到、版本過舊或尚未登入時，console MUST 說明問題與處理方式。

#### Scenario: 找到可用的 CLI
- **WHEN** 系統找到符合最低版本的所選 agent
- **THEN** console 顯示其絕對路徑與版本，之後的執行都使用該路徑

#### Scenario: 找不到 CLI
- **WHEN** 系統找不到所選 agent
- **THEN** console 提供官方安裝說明連結與手動指定路徑的欄位

#### Scenario: 尚未登入
- **WHEN** 執行時 CLI 回報尚未登入
- **THEN** 使用者收到需在電腦上登入的說明，登入只由 agent 自己的流程進行

### Requirement: 不經手登入憑證
系統 MUST NOT 讀取、保存、記錄或轉送 agent 的登入憑證，MUST NOT 修改 agent 執行檔，也 MUST NOT 停用其內建的登入方式。

#### Scenario: 使用訂閱登入
- **WHEN** 使用者已在 `claude` CLI 以自己的訂閱登入
- **THEN** broker 啟動該 CLI，由 CLI 自行使用其登入狀態

### Requirement: 執行擁有者的訊息
系統 SHALL 在負責該訊息的 agent 的工作目錄中，以它的平台與非互動模式執行，並載入使用者既有的 MCP 設定。訊息內容 MUST 經由 stdin 傳入，MUST NOT 出現在命令列參數或經過 shell。

#### Scenario: 一般訊息
- **WHEN** 擁有者傳送文字訊息
- **THEN** agent 收到完整且未改動的文字，其最終回覆交由 reply-delivery 送出

#### Scenario: 含 shell 特殊字元
- **WHEN** 訊息包含引號、`&`、`$()`、`%PATH%` 或換行
- **THEN** 三個平台上的 agent 都收到相同的原始文字，且沒有任何部分被 shell 執行

#### Scenario: 沙箱中的 MCP server
- **WHEN** agent 使用沙箱，而使用者的某個 MCP server 需要範圍以外的檔案
- **THEN** 該 server 無法使用並列在執行紀錄，工作照常執行，不會為它放寬沙箱

### Requirement: 連接器就緒後才開始
系統 SHALL 在 agent 開始第一回合前，等待使用者的 MCP server 與 claude.ai connectors 完成連線，等待上限預設為 15 秒。到達上限仍未連線的項目 MUST 記錄於該次執行紀錄，且 MUST NOT 阻止執行。

#### Scenario: 連接器正常
- **WHEN** 使用者的 CLI 已連結 Gmail 等 claude.ai connector，並從 LINE 要求使用它
- **THEN** agent 在第一回合即可使用該 connector

#### Scenario: 連接器逾時
- **WHEN** 某個 MCP server 在等待上限內沒有完成連線
- **THEN** 執行照常開始，console 的執行紀錄列出該 server 尚未連線

#### Scenario: 連接器需要授權
- **WHEN** 某個 connector 的狀態為需要授權
- **THEN** 執行照常開始，console 顯示該 connector 需由使用者在 Claude 重新授權

### Requirement: 明確指定工作目錄
系統 SHALL 要求擁有者在 console 為每個 agent 明確選擇工作目錄，並 MUST 在確認前說明該目錄中的 hooks 與 MCP 設定會被執行。官方帳號沒有指定 agent 時 MUST NOT 執行任何工作。

#### Scenario: 尚未選擇
- **WHEN** 擁有者已配對但尚未完成 agent 的設定，並傳送訊息
- **THEN** 系統回覆需先在 console 完成設定，不啟動 agent

#### Scenario: 目錄已不存在
- **WHEN** 該 agent 的工作目錄已被移除
- **THEN** 系統回報錯誤，不改用其他目錄或其他 agent

### Requirement: 延續對話
系統 SHALL 讓同一聊天的訊息延續同一個 session，重新啟動後亦同。`/new`、更換 agent、更換工作目錄與縮小 agent 看得到的範圍 MUST 開始新的對話。不同 agent 的對話 MUST NOT 混用。

#### Scenario: 延續上文
- **WHEN** 擁有者傳送與前一則相關的訊息，且 agent 沒有更換
- **THEN** agent 能取得前一則的對話內容

#### Scenario: 開始新對話
- **WHEN** 擁有者傳送 `/new`
- **THEN** 下一則訊息使用新的 session

#### Scenario: 同一平台的兩個 agent
- **WHEN** 擁有者在兩個都使用 Claude Code、工作目錄也相同的 agent 之間更換
- **THEN** 新的 agent 不會接續另一個 agent 的對話

#### Scenario: 更換工作目錄
- **WHEN** 擁有者修改 agent 的工作目錄後傳送訊息
- **THEN** 以新的對話開始，並說明原因

#### Scenario: session 已遺失
- **WHEN** agent 回報要延續的 session 不存在
- **THEN** 系統告知使用者需以 `/new` 開始新對話，不會無聲地捨棄上文

#### Scenario: 縮小看得到的範圍
- **WHEN** 擁有者開啟 agent 的沙箱或收回共享資料夾後，再傳送訊息
- **THEN** 以新的對話開始，並說明原因

### Requirement: 依序執行
系統 SHALL 在每個官方帳號同時最多執行一個工作，該帳號的其餘訊息依收到順序排隊，每個帳號的佇列上限為 10 則。

#### Scenario: 執行中收到新訊息
- **WHEN** 前一則仍在執行時，同一個官方帳號收到新訊息
- **THEN** 新訊息在前一則結束後才執行，且使用者被告知已排隊

#### Scenario: 佇列已滿
- **WHEN** 官方帳號的佇列已有 10 則，又收到新訊息
- **THEN** 系統拒絕新訊息並告知使用者，其他官方帳號仍可接受訊息

### Requirement: 停止、逾時與中斷
系統 SHALL 支援以 `/stop` 停止所在官方帳號目前的工作，並為每次執行設定時限（預設 30 分鐘）。停止或逾時時 MUST 終止整個 process tree。`/stop` 與 `/status` MUST NOT 進入佇列等待，且 MUST 只針對所在的官方帳號。

#### Scenario: 停止執行
- **WHEN** 執行期間擁有者傳送 `/stop`
- **THEN** 該官方帳號的 agent 及其子程序在 10 秒內全部結束，使用者收到已停止的訊息，佇列中的訊息保留

#### Scenario: 查詢狀態
- **WHEN** 執行期間擁有者傳送 `/status`
- **THEN** 系統立即回覆該官方帳號的執行時間、佇列數量與是否正在等待核准

#### Scenario: 執行期間 broker 中止
- **WHEN** broker 在多個官方帳號都有工作執行時異常中止，之後重新啟動
- **THEN** 每個工作都標記為中斷，並在各自的官方帳號告知使用者，不自動重新執行

#### Scenario: agent 執行失敗
- **WHEN** agent 以錯誤結束，例如用量已達上限
- **THEN** 使用者收到可理解的錯誤摘要，其中不含祕密，且下一則訊息可正常執行

