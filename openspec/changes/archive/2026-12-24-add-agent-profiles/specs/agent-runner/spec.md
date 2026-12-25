## MODIFIED Requirements

### Requirement: 執行擁有者的訊息
系統 SHALL 在負責該訊息的 agent 的工作目錄中，以它的平台與非互動模式執行，並載入使用者既有的 MCP 設定。訊息內容 MUST 經由 stdin 傳入，MUST NOT 出現在命令列參數或經過 shell。

#### Scenario: 一般訊息
- **WHEN** 擁有者傳送文字訊息
- **THEN** agent 收到完整且未改動的文字，其最終回覆交由 reply-delivery 送出

#### Scenario: 含 shell 特殊字元
- **WHEN** 訊息包含引號、`&`、`$()`、`%PATH%` 或換行
- **THEN** 三個平台上的 agent 都收到相同的原始文字，且沒有任何部分被 shell 執行

### Requirement: 明確指定工作目錄
系統 SHALL 要求擁有者在 console 為每個 agent 明確選擇工作目錄，並 MUST 在確認前說明該目錄中的 hooks 與 MCP 設定會被執行。官方帳號沒有指定 agent 時 MUST NOT 執行任何工作。

#### Scenario: 尚未選擇
- **WHEN** 擁有者已配對但尚未完成 agent 的設定，並傳送訊息
- **THEN** 系統回覆需先在 console 完成設定，不啟動 agent

#### Scenario: 目錄已不存在
- **WHEN** 該 agent 的工作目錄已被移除
- **THEN** 系統回報錯誤，不改用其他目錄或其他 agent

### Requirement: 延續對話
系統 SHALL 讓同一聊天的訊息延續同一個 session，重新啟動後亦同。`/new`、更換 agent 與更換工作目錄 MUST 開始新的對話。不同 agent 的對話 MUST NOT 混用。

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
