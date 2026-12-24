## MODIFIED Requirements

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
